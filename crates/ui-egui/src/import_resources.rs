//! File > Import resources...: a modeless dialog to collect files, set what each is for, and import them
//! together. Images become project resources; materials load as smart materials and MaterialX
//! documents as fill layers.
//!
//! The dialog's keys follow the framework: Escape closes it and Enter imports while the focus is inside
//! it and no field takes the key.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use craft::behavior::{ColumnKey, ColumnWidth, Selection, keyed};
use craft::host::PickRequest;
use craft::theme::variant::Tone;
use craft::ui::buttons::Button;
use craft::ui::contract::{Bind, ColumnSpec, Entry, Props as _, Show as _, ShowCollection as _, ShowContainer as _, TooltipSpec};
use craft::ui::dialog::Dialog;
use craft::ui::display::Text;
use craft::ui::layout_components::Row;
use craft::ui::list::ListRow;
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::pickers::Select;
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::table::Table;
use craft::ui::text::TextField;
use serde_json::json;

use crate::TextureCraftApp;
use crate::file_dialogs::Bound;
use crate::i18n::{tr, trf};
use crate::state::{ImportResources, ImportRow, ResourceUsage};
use crate::web_files::{IMAGE_EXTS, MATERIAL_EXTS};
use crate::windows::MATERIALX_EXT;

const NAME: ColumnKey = ColumnKey::new("name");
const PREFIX: ColumnKey = ColumnKey::new("prefix");
const USAGE: ColumnKey = ColumnKey::new("usage");

/// Rows the list shows before it scrolls.
const LIST_ROWS: u16 = 8;

/// Where the imported resources go; only the open project is available.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Destination {
    OpenProject,
    AssetLibrary,
}

/// An edit a row's field reports, applied after the table has run.
enum RowEdit {
    Prefix(String),
    Usage(ResourceUsage),
}

/// Opens the dialog with an empty list (an open dialog stays as it is) and closes Project Configuration.
pub(crate) fn open(app: &mut TextureCraftApp, ctx: &egui::Context) {
    app.framework_dialogs.cancel::<crate::project_config::ProjectConfigDialog>(ctx);
    dialog_for_project(app);
}

/// The dialog of the open project: one opened for another project is replaced by an empty one.
fn dialog_for_project(app: &mut TextureCraftApp) -> &mut ImportResources {
    static NEXT_OPENING_ID: AtomicU64 = AtomicU64::new(1);

    let project = app.session.project_id;
    let dialog = &mut app.ui.windows.import_resources;
    if dialog.as_ref().is_some_and(|window| window.project != project) {
        *dialog = None;
    }

    dialog.get_or_insert_with(|| ImportResources { project, opening_id: NEXT_OPENING_ID.fetch_add(1, Ordering::Relaxed), ..ImportResources::default() })
}

/// Queue loose desktop images, announcing at most one rejection across the drop's image groups
pub(crate) fn queue_dropped_images(app: &mut TextureCraftApp, paths: Vec<PathBuf>, rejection_announced: &mut bool) {
    if paths.is_empty() {
        return;
    }

    if !app.session.project_open {
        if !*rejection_announced {
            app.toast(tr("No project is open"), true);
            *rejection_announced = true;
        }

        return;
    }

    let window = dialog_for_project(app);
    window.filter = None;
    add_paths(window, paths, ResourceUsage::Texture);
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn announce_drop_additions(app: &mut TextureCraftApp, queue_before_drop: Option<(u64, usize)>) {
    let Some(window) = app.ui.windows.import_resources.as_ref().filter(|window| window.project == app.session.project_id) else { return };

    // A replacement dialog starts with an empty queue for this count
    let previous_row_count = queue_before_drop.filter(|(opening_id, _)| *opening_id == window.opening_id).map_or(0, |(_, row_count)| row_count);
    let message = match window.rows.len().saturating_sub(previous_row_count) {
        0 => return,
        1 => tr("Queued 1 file for import").to_owned(),
        count => trf("Queued {count} files for import", &[("count", &count)]),
    };

    app.toast(message, false);
}

fn add_paths(window: &mut ImportResources, paths: Vec<PathBuf>, usage: ResourceUsage) {
    // For one or two paths, scanning the rows costs less than building an index
    const LINEAR_LOOKUP_LIMIT: usize = 2;
    if paths.len() <= LINEAR_LOOKUP_LIMIT {
        for path in paths {
            if !window.rows.iter().any(|row| row.path == path) {
                push_row(window, path, usage);
            }
        }

        return;
    }

    // The index borrows paths so the new rows can take ownership without cloning them
    let mut seen_paths: HashSet<_> = window.rows.iter().map(|row| row.path.as_path()).collect();
    let new_path_flags: Vec<_> = paths.iter().map(|path| seen_paths.insert(path.as_path())).collect();
    drop(seen_paths);

    let new_paths: Vec<_> = paths.into_iter().zip(new_path_flags).filter_map(|(path, is_new)| is_new.then_some(path)).collect();
    window.rows.reserve(new_paths.len());
    for path in new_paths {
        push_row(window, path, usage);
    }
}

fn push_row(window: &mut ImportResources, path: PathBuf, usage: ResourceUsage) {
    window.rows.push(ImportRow { id: window.next_row, path, prefix: String::new(), usage });
    window.next_row += 1;
}

fn extension_of(row: &ImportRow) -> Option<&str> {
    row.path.extension().and_then(|extension| extension.to_str())
}

fn is_smart_material_extension(extension: &str) -> bool {
    MATERIAL_EXTS.iter().any(|material_extension| extension.eq_ignore_ascii_case(material_extension))
}

/// Whether the file is a material (a smart material or a MaterialX document, so it has no usage or prefix)
fn is_material(row: &ImportRow) -> bool {
    extension_of(row).is_some_and(|extension| extension.eq_ignore_ascii_case(MATERIALX_EXT) || is_smart_material_extension(extension))
}

fn file_name(row: &ImportRow) -> String {
    row.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| row.path.display().to_string())
}

/// The usages a row's dropdown offers; the ones not available yet are listed disabled.
fn usage_entries() -> Vec<Entry<ResourceUsage>> {
    // `disabled_reason` disables the entry it explains, so only the usages not available yet carry it
    ResourceUsage::ALL
        .into_iter()
        .map(|usage| {
            let entry = Entry::new(usage, usage.name());
            if usage.available() { entry } else { entry.disabled_reason(tr("Not available yet")) }
        })
        .collect()
}

/// Sets the usage a row's dropdown chose. On a row of a multi-selection it applies to every selected image,
/// hidden rows included; materials keep none.
fn apply_usage(window: &mut ImportResources, id: u64, usage: ResourceUsage) {
    let selected: HashSet<u64> = window.selection.items.iter().copied().collect();
    if selected.contains(&id) && selected.len() > 1 {
        for row in window.rows.iter_mut().filter(|row| selected.contains(&row.id) && !is_material(row)) {
            row.usage = usage;
        }
    } else if let Some(row) = window.rows.iter_mut().find(|row| row.id == id) {
        row.usage = usage;
    }
}

/// Shows the dialog while it is open and runs what it asked for.
pub(crate) fn show(app: &mut TextureCraftApp, ui: &mut egui::Ui) {
    // Let the active form finish before showing images queued by an external drop
    if app.framework_dialogs.is_open::<crate::pbr_import::PbrImportDialog>() || app.framework_dialogs.is_open::<crate::project_config::ProjectConfigDialog>() {
        return;
    }

    let Some(mut window) = app.ui.windows.import_resources.take() else { return };

    // Files chosen for another project cannot be imported here
    if window.project != app.session.project_id {
        return;
    }

    // A filter whose rows are gone shows everything again
    if window.filter.is_some_and(|usage| !window.rows.iter().any(|row| row.usage == usage)) {
        window.filter = None;
    }

    let project_open = app.session.project_open;
    let can_import = project_open && !window.rows.is_empty();
    let has_selection = !window.selection.items.is_empty();
    let shown_filter = window.filter;
    let visible: Vec<u64> = window.rows.iter().filter(|row| shown_filter.is_none_or(|usage| row.usage == usage)).map(|row| row.id).collect();

    let mut open = true;
    let edits: RefCell<Vec<(u64, RowEdit)>> = RefCell::new(Vec::new());
    let (add, remove) = (Cell::new(false), Cell::new(false));

    let picked = {
        let ImportResources { rows, selection, filter, .. } = &mut window;
        let rows: &[ImportRow] = rows;

        let mut filter_entries = vec![Entry::new(None, trf("All files ({count})", &[("count", &rows.len())]))];
        for usage in ResourceUsage::ALL {
            let count = rows.iter().filter(|row| row.usage == usage).count();
            if count > 0 {
                filter_entries.push(Entry::new(Some(usage), trf("{usage} ({count})", &[("usage", &usage.name()), ("count", &count)])));
            }
        }
        let usages = usage_entries();
        let destinations = [
            Entry::new(Destination::OpenProject, tr("Open project")),
            Entry::new(Destination::AssetLibrary, tr("Asset library")).enabled(false).disabled_reason(tr("Not available yet")),
        ];
        let by_id: HashMap<u64, &ImportRow> = rows.iter().map(|row| (row.id, row)).collect();
        let columns = vec![
            ColumnSpec::new(NAME, tr("Name"), ColumnWidth::fill(1.0)),
            ColumnSpec::new(PREFIX, tr("Prefix"), ColumnWidth::Controls(8.0)),
            ColumnSpec::new(USAGE, tr("Usage"), ColumnWidth::Controls(5.0)),
        ];
        let source = keyed(&visible, |id: &u64| *id);

        let shown = Dialog::new(tr("Import Resources"))
            .opened(Bind::bound(&mut open))
            .modeless()
            .resizable(true)
            .close_on_enter(true)
            .buttons([
                FooterButton::new(tr("Import"), DialogRole::Accept).stays_open(true).enabled(can_import),
                FooterButton::new(tr("Cancel"), DialogRole::Cancel),
            ])
            .show(ui, |ui, _| {
                Row::new().show(ui, |ui, _| {
                    Text::new(tr("Choose files and assign their roles")).show(ui);
                    add.set(Button::new(tr("Add resources")).show(ui).clicked());
                    remove.set(Button::new(tr("Remove selected resources")).enabled(has_selection).show(ui).clicked());
                });
                Select::new(tr("Filter by usage"), Bind::bound(&mut *filter), &filter_entries).show(ui);

                let edits = &edits;
                let usages = &usages;
                let by_id = &by_id;
                let _ = Table::<u64>::new(tr("Resources"), columns.clone())
                    .min_rows(LIST_ROWS)
                    .max_rows(LIST_ROWS)
                    .selection(Bind::bound(&mut *selection))
                    .show_items(ui, &source, &mut |key, icx| {
                        let Some(row) = by_id.get(key) else { return ListRow::new(String::new()).cells(icx.cells()) };
                        let (id, material) = (row.id, is_material(row));

                        let prefix = TextField::new(tr("Prefix"), Bind::given(row.prefix.clone()))
                            .placeholder(tr("Optional prefix/path..."))
                            .enabled(!material)
                            .tooltip(
                                TooltipSpec::new(tr("Put in front of the resource's name. Characters other than letters, digits and _ . - become _"))
                                    .disabled_text(tr("Materials keep their own name")),
                            );
                        let usage = Select::new(tr("Usage"), Bind::given(row.usage), usages).enabled(!material);
                        let usage = if material {
                            usage.tooltip(TooltipSpec::new(tr("Materials need no usage")).disabled_text(tr("Materials need no usage")))
                        } else {
                            usage
                        };

                        ListRow::new(file_name(row))
                            .cells(icx.cells())
                            .tooltip(row.path.display().to_string())
                            .cell_field(PREFIX, prefix, move |out| {
                                if let Some(text) = out.value() {
                                    edits.borrow_mut().push((id, RowEdit::Prefix(text.clone())));
                                }
                            })
                            .cell_field(USAGE, usage, move |out| {
                                if let Some(usage) = out.value().copied() {
                                    edits.borrow_mut().push((id, RowEdit::Usage(usage)));
                                }
                            })
                    });

                if !project_open {
                    Notice::new(Tone::Info, tr("Open a project to import resources. Importing into the asset library is not available yet."))
                        .layout(NoticeLayout::Inline)
                        .show(ui);
                }
                let _ = Select::new(tr("Destination"), Bind::given(Destination::OpenProject), &destinations).show(ui);
            });
        shown.output.picked
    };

    for (id, edit) in edits.into_inner() {
        match edit {
            RowEdit::Prefix(prefix) => {
                if let Some(row) = window.rows.iter_mut().find(|row| row.id == id) {
                    row.prefix = prefix;
                }
            }
            RowEdit::Usage(usage) => apply_usage(&mut window, id, usage),
        }
    }

    if !open {
        return;
    }

    if remove.get() {
        let selected: HashSet<u64> = window.selection.items.iter().copied().collect();
        window.rows.retain(|row| !selected.contains(&row.id));
        window.selection = Selection::default();
    }

    if add.get() {
        let mut extensions: Vec<&str> = IMAGE_EXTS.to_vec();
        extensions.extend_from_slice(MATERIAL_EXTS);
        extensions.push(MATERIALX_EXT);
        let opening_id = window.opening_id;
        app.ask_file(PickRequest::open_many("resources").filter(tr("Resources"), &extensions), Bound::Project, move |app, paths| {
            let Some(stored) = app.ui.windows.import_resources.as_mut().filter(|stored| stored.opening_id == opening_id) else { return };

            add_paths(stored, paths, ResourceUsage::Undefined);
        });
    }

    if picked == Some(0) && can_import {
        window.rows.retain(|row| !import_row(app, row));
        if window.rows.is_empty() {
            app.ui.dock.focus(crate::docking::Panel::Assets);
            return;
        }

        window.selection = Selection::default();
    }

    // File picker answers run between frames after the dialog state is restored
    app.ui.windows.import_resources = Some(window);
}

/// Returns true once the resource has been imported or a linked material cook has been queued.
fn import_row(app: &mut TextureCraftApp, row: &ImportRow) -> bool {
    let Some(path) = row.path.to_str() else {
        app.toast(trf("Could not import a path that is not UTF-8: {path}", &[("path", &row.path.display())]), true);
        return false;
    };

    if let Some(extension) = extension_of(row) {
        if extension.eq_ignore_ascii_case(MATERIALX_EXT) {
            return crate::windows::import_materialx(app, path);
        }

        if is_smart_material_extension(extension) {
            return app.run("material.load", json!({ "path": path })).is_some();
        }
    }

    let Some(result) = app.run("resource.import", json!({ "path": path, "prefix": row.prefix })) else { return false };

    let name = result["name"].as_str().unwrap_or_default();
    app.toast(trf("Imported {name}", &[("name", &name)]), false);

    match row.usage {
        ResourceUsage::Environment => crate::web_files::use_environment(app, name),
        ResourceUsage::Alpha => {
            if app.run("tool.brush", json!({ "alpha": { "image": name } })).is_some() {
                app.toast(trf("Brush alpha: {name}", &[("name", &name)]), false);
            }
        }
        ResourceUsage::Undefined | ResourceUsage::Texture | ResourceUsage::ColorLut | ResourceUsage::PostFx => {}
    }

    true
}
