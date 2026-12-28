//! The Resources Updater: the project's image resources and whether the files they were imported
//! from changed on disk. Update reads a changed file again, Select new resource points a resource
//! at another file, and a notice offers to update when the app gets the focus back after files
//! changed. Everything runs through `resource.status`, `resource.update` and `resource.relink`.

use std::cell::Cell;
use std::collections::BTreeSet;

use craft::behavior::{ColumnKey, ColumnWidth, keyed};
use craft::host::PickRequest;
use craft::theme::variant::Tone;
use craft::ui::buttons::Button;
use craft::ui::contract::{Bind, ColumnSpec, Entry, Props as _, Show as _, ShowCollection as _, ShowContainer as _};
use craft::ui::dialog::Dialog;
use craft::ui::display::Text;
use craft::ui::layout_components::Row;
use craft::ui::list::{CellStatus, ListRow, ThumbSize};
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::pickers::Select;
use craft::ui::runtime::access::Politeness;
use craft::ui::runtime::frame;
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::table::Table;
use craft::ui::tabs::{Tab, TabKind, TabStrip};
use craft::ui::text::TextField;
use serde_json::json;
use texturecraft_engine::{ResourceState, ResourceStatus};

use crate::TextureCraftApp;
use crate::file_dialogs::Bound;
use crate::i18n::{tr, trf};
use crate::notices::ToastAction;
use crate::shelf_preview::ShelfPreview;
use crate::state::ResourcesUpdater;
use crate::thumbs::AppThumbKey;
use crate::web_files::IMAGE_EXTS;

/// How long the "changed on disk" notice stays, in seconds: long enough to reach its button
const NOTICE_SECONDS: f32 = 12.0;

/// Rows the resource table shows before it scrolls.
const LIST_ROWS: u16 = 12;
/// Time between two checks while the window is open, in seconds (each check looks at every file; an unchanged one is not read)
const RECHECK_SECONDS: f64 = 0.5;

const NUMBER: ColumnKey = ColumnKey::new("number");
const NAME: ColumnKey = ColumnKey::new("name");
const SHELF: ColumnKey = ColumnKey::new("shelf");
const FILE: ColumnKey = ColumnKey::new("file");
const STATUS: ColumnKey = ColumnKey::new("status");

/// What a row's button asked for.
enum RowAction {
    Update(String),
    SelectNew(String),
    ShowFolder(String),
}

/// Opens the window, or closes it when it is open (the shelf button)
pub(crate) fn toggle(app: &mut TextureCraftApp) {
    if app.ui.windows.resources_updater.take().is_none() {
        open(app);
    }
}

/// Opens the window with the resources checked now (an open window is checked again). The next pass
/// stamps its clock without reading the files again.
pub(crate) fn open(app: &mut TextureCraftApp) {
    let window = app.ui.windows.resources_updater.take().unwrap_or_default();
    app.ui.windows.resources_updater =
        Some(ResourcesUpdater { rows: app.session.resource_states(), project: app.session.project_id, checked_at: None, ..window });
}

/// Check once when another project is open (files may have changed while it was closed), and
/// forget what was announced for the last one
pub(crate) fn follow_project(app: &mut TextureCraftApp) {
    if !app.session.project_open || app.resources_project == Some(app.session.project_id) {
        return;
    }

    app.resources_project = Some(app.session.project_id);
    app.resources_notified.clear();
    check_files(app);
}

/// Check the files again (the app has the focus back, or a project opened) and, when other
/// resources than last time are outdated, show a notice whose button updates them
pub(crate) fn check_files(app: &mut TextureCraftApp) {
    if !app.session.project_open {
        return;
    }

    let rows = app.session.resource_states();
    let outdated: BTreeSet<String> = rows.iter().filter(|row| row.status == ResourceStatus::Outdated).map(|row| row.name.clone()).collect();
    if let Some(window) = app.ui.windows.resources_updater.as_mut() {
        window.rows = rows;
        window.checked_at = None;
    }

    if !outdated.is_empty() && outdated != app.resources_notified {
        let text = if outdated.len() == 1 {
            tr("1 resource changed on disk").to_string()
        } else {
            trf("{count} resources changed on disk", &[("count", &outdated.len())])
        };
        // PLAN: assumed `toast_with_action_for(text, error, action, seconds: f32)` in chrome-w5's notices.rs (decision 1: this notice keeps production's 12 s)
        app.toast_with_action_for(text, false, ToastAction::UpdateResources { project: app.session.project_id }, NOTICE_SECONDS);
    }
    app.resources_notified = outdated;
}

/// Read the files of `names` again (every outdated resource when None), one undo step, and say
/// what happened
pub(crate) fn update(app: &mut TextureCraftApp, names: Option<Vec<String>>) {
    let params = match names {
        Some(names) => json!({ "names": names }),
        None => json!({}),
    };
    let Some(result) = app.run("resource.update", params) else { return };

    let updated = result["updated"].as_array().map_or(0, Vec::len);
    let failed: Vec<String> = result["failed"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|failure| format!("{}: {}", failure["name"].as_str().unwrap_or_default(), failure["error"].as_str().unwrap_or_default()))
        .collect();
    if failed.is_empty() {
        app.toast(trf("Updated {count} resources", &[("count", &updated)]), false);
    } else {
        app.toast(trf("Updated {count} resources; could not update {failed}", &[("count", &updated), ("failed", &failed.join("; "))]), true);
    }

    // What was announced is handled; a later change is announced again
    app.resources_notified.clear();
}

/// Ask for another file for resource `name`; the resource takes its pixels and follows it
fn select_new_resource(app: &mut TextureCraftApp, name: String) {
    let request = PickRequest::open("resources").filter(tr("Images"), IMAGE_EXTS);
    app.ask_file(request, Bound::Project, move |app, paths| {
        let Some(path) = paths.first() else { return };
        let Some(path) = path.to_str() else {
            app.toast(trf("Could not use a path that is not UTF-8: {path}", &[("path", &path.display())]), true);
            return;
        };

        if app.run("resource.relink", json!({ "name": name, "path": path })).is_some() {
            app.toast(trf("{name} now reads {path}", &[("name", &name), ("path", &path)]), false);
        }
    });
}

/// Show the folder holding `path` in the system's file manager
fn show_in_folder(app: &mut TextureCraftApp, ctx: &egui::Context, path: &str) {
    let folder = std::path::Path::new(path).parent().map(std::path::Path::to_path_buf).unwrap_or_default();
    if let Err(error) = app.reveal_in_folder(ctx, &folder) {
        app.toast(trf("Could not show {folder}: {error}", &[("folder", &folder.display()), ("error", &error)]), true);
    }
}

/// Whether `row` passes the window's status and name filters
/// The rows the filters show, each with its 1-based place in the shown list
fn visible_rows(window: &ResourcesUpdater) -> Vec<(usize, &ResourceState)> {
    window.rows.iter().filter(|row| shown(window, row)).enumerate().map(|(index, row)| (index + 1, row)).collect()
}

fn shown(window: &ResourcesUpdater, row: &ResourceState) -> bool {
    let name_filter = window.name_filter.trim().to_lowercase();
    window.status_filter.is_none_or(|status| row.status == status) && (name_filter.is_empty() || row.name.to_lowercase().contains(&name_filter))
}

/// "(N resources, M outdated)"
fn summary(rows: &[ResourceState]) -> String {
    let outdated = rows.iter().filter(|row| row.status == ResourceStatus::Outdated).count();
    trf("({count} resources, {outdated} outdated)", &[("count", &rows.len()), ("outdated", &outdated)])
}

/// The columns of the resource table.
fn columns() -> Vec<ColumnSpec> {
    vec![
        ColumnSpec::new(NUMBER, "#", ColumnWidth::Controls(2.0)).numeric(),
        ColumnSpec::new(NAME, tr("Name"), ColumnWidth::Content),
        ColumnSpec::new(SHELF, tr("Shelf"), ColumnWidth::Content),
        ColumnSpec::new(FILE, tr("File"), ColumnWidth::Content),
        ColumnSpec::new(STATUS, tr("Status"), ColumnWidth::Content),
    ]
}

/// Draws the window; its buttons act after the dialog ran.
pub(crate) fn show(app: &mut TextureCraftApp, ui: &mut egui::Ui) {
    let Some(mut window) = app.ui.windows.resources_updater.take() else { return };

    // Drop the window state when its project closes or changes
    if window.project != app.session.project_id || !app.session.project_open {
        return;
    }

    // Files changed on disk and document changes (undo, a removed resource) show while the window stays open
    let at = frame::stepped_clock(ui.ctx(), RECHECK_SECONDS);
    if window.checked_at.is_some_and(|previous| previous != at) {
        window.rows = app.session.resource_states();
    }
    window.checked_at = Some(at);

    let mut window_open = true;
    let mut refresh = false;
    let action: Cell<Option<RowAction>> = Cell::new(None);
    let any_outdated = window.rows.iter().any(|row| row.status == ResourceStatus::Outdated);
    let summary_text = summary(&window.rows);
    let project_name = app.session.doc.project.name.clone();
    let thumbs = &app.thumbs;
    let images = &app.session.images;

    let statuses: Vec<Entry<usize>> = std::iter::once(Entry::new(0, tr("All")))
        .chain(ResourceStatus::ALL.iter().enumerate().map(|(at, status)| Entry::new(at + 1, tr(status.label()))))
        .collect();
    let mut status_at = window.status_filter.map_or(0, |status| 1 + ResourceStatus::ALL.iter().position(|held| *held == status).unwrap_or(0));

    let output = Dialog::new(tr("Resources Updater"))
        .opened(Bind::bound(&mut window_open))
        .modeless()
        .resizable(true)
        .buttons([FooterButton::new(tr("Update All"), DialogRole::Accept)
            .stays_open(true)
            .enabled(any_outdated)
            .disabled_reason(tr("No resource is outdated"))])
        .footer(|ui, _| {
            Row::new().show(ui, |ui, _| {
                // The name starts with the visible label and says what it refreshes (decision 10, L-147a)
                refresh |= Button::new(tr("Refresh resources")).painted(tr("Refresh")).show(ui).clicked();
                Notice::new(Tone::Neutral, summary_text.clone()).layout(NoticeLayout::Inline).announce(Politeness::Polite).show(ui);
            });
        })
        .show(ui, |ui, _| {
            Text::new(format!("{} {}", tr("Project :"), project_name)).show(ui);
            let _ = TabStrip::<u8>::new(tr("Resources")).kind(TabKind::Text).shown(0).natural_height(true).show_items(
                ui,
                &keyed(&[0u8], |key: &u8| *key),
                &mut |_, _| Tab::new(tr("Resources")),
            );

            let name_filter_before = window.name_filter.clone();
            let _ = name_filter_before;
            let mut reveal: Option<String> = None;

            Row::new().show(ui, |ui, _| {
                Select::new(tr("Status:"), Bind::bound(&mut status_at), &statuses).show(ui);
                TextField::search(tr("Name filter:"), Bind::bound(&mut window.name_filter)).show(ui);
                let visible = visible_rows(&window);
                if Button::new(tr("Top")).show(ui).clicked() {
                    reveal = visible.first().map(|(_, row)| row.name.clone());
                }
                if Button::new(tr("Bottom")).show(ui).clicked() {
                    reveal = visible.last().map(|(_, row)| row.name.clone());
                }
            });
            window.status_filter = status_at.checked_sub(1).and_then(|index| ResourceStatus::ALL.get(index).copied());

            let visible = visible_rows(&window);
            let mut table = Table::<String>::new(tr("Resources"), columns()).max_rows(LIST_ROWS).empty(tr("No resources match the filters"));
            if let Some(key) = reveal {
                table = table.reveal(key);
            }
            let source =
                keyed(&visible, |(_, row): &(usize, &ResourceState)| row.name.clone()).with_text(|(_, row)| std::borrow::Cow::Borrowed(row.name.as_str()));
            table.show_items(ui, &source, &mut |key, icx| {
                let Some((number, row)) = visible.iter().find(|(_, row)| row.name == *key) else { return ListRow::new(key.clone()).cells(icx.cells()) };
                let outdated = row.status == ResourceStatus::Outdated;
                let material = row.status == ResourceStatus::Material;
                let image = images.get(&row.name);
                let file = row.path.as_deref().unwrap_or(tr("No source file"));
                let detail = row
                    .error
                    .as_deref()
                    .or_else(|| material.then(|| tr("This MaterialCraft package is stored in the project. Its cooked maps are separate image resources.")));
                let mut status = CellStatus::new(if outdated { Tone::Bad } else { Tone::Neutral }, tr(row.status.label()).to_string());
                if let Some(detail) = detail {
                    status = status.tip(detail.to_string());
                }

                let mut list_row = ListRow::new(row.name.clone())
                    .cells(icx.cells())
                    .thumb(ThumbSize::Medium, move |cx, rect| {
                        if let Some(image) = image {
                            let _ = thumbs.paint(cx, rect, &AppThumbKey::shelf(ShelfPreview::Image(row.name.clone(), image.clone())));
                        }
                    })
                    .cell(NUMBER, number.to_string())
                    .cell(SHELF, tr("project").to_string())
                    .cell(FILE, file.to_string())
                    .cell_tip(FILE, file.to_string())
                    .cell_status(STATUS, status);
                if outdated {
                    // The danger fill and border of production's outdated row (decision 25); the status cell says it too
                    list_row = list_row.status_tone(Tone::Bad);
                }

                let name = row.name.clone();
                let action = &action;
                let update = name.clone();
                list_row = list_row.trailing_field(Button::new(format!("{} {}", tr("Update"), name)).painted(tr("Update")).enabled(outdated), move |out| {
                    if out.clicked() {
                        action.set(Some(RowAction::Update(update.clone())));
                    }
                });
                if !material {
                    let picked = name.clone();
                    list_row = list_row.trailing_field(
                        Button::new(format!("{} {}", tr("Select new resource"), name)).painted(tr("Select new resource")),
                        move |out| {
                            if out.clicked() {
                                action.set(Some(RowAction::SelectNew(picked.clone())));
                            }
                        },
                    );
                }
                if let Some(path) = &row.path {
                    list_row = list_row.trailing_field(Button::new(format!("{} {}", tr("Show in folder"), name)).painted(tr("Show in folder")), |out| {
                        if out.clicked() {
                            action.set(Some(RowAction::ShowFolder(path.clone())));
                        }
                    });
                }
                list_row
            });
        });

    let update_all = output.picked == Some(0);
    if output.closed.is_some() || !window_open {
        return;
    }
    app.ui.windows.resources_updater = Some(window);

    // Its own changes and Refresh show at once
    let action = action.take();
    let check_now = refresh || update_all || matches!(action, Some(RowAction::Update(_)));
    if update_all {
        update(app, None);
    }
    match action {
        Some(RowAction::Update(name)) => update(app, Some(vec![name])),
        Some(RowAction::SelectNew(name)) => select_new_resource(app, name),
        Some(RowAction::ShowFolder(path)) => show_in_folder(app, &ui.ctx().clone(), &path),
        None => {}
    }

    if check_now {
        open(app);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::PoisonError;

    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable as _;
    use texturecraft_engine::Session;

    use super::*;

    fn write_png(path: &std::path::Path, size: u32) {
        image::RgbaImage::from_pixel(size, size, image::Rgba([10, 200, 30, 255])).save(path).unwrap();
    }

    fn announced(app: &TextureCraftApp) -> usize {
        app.notices.shown().iter().filter(|notice| notice.text == "1 resource changed on disk").count()
    }

    #[test]
    fn a_changed_file_is_announced_once_and_the_notice_updates_it() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notice.png");
        write_png(&path, 4);
        let session = Session::new_project("Test", texturecraft_engine::geom::primitives::cube(1.0).unwrap(), "builtin:cube", None, 128).unwrap();
        let mut harness = Harness::builder().with_context_setup(crate::framework::install_headless).build_eframe(|cc| TextureCraftApp::new(cc, session));
        harness.state_mut().ui.prefs.language = "en".into();
        harness.run_steps(2);
        let app = harness.state_mut();
        let name = app.run("resource.import", json!({ "path": path.to_str().unwrap() })).unwrap()["name"].as_str().unwrap().to_string();

        check_files(app);
        assert_eq!(announced(app), 0, "nothing changed yet");

        write_png(&path, 8);
        check_files(app);
        check_files(app);
        assert_eq!(announced(app), 1, "the same change is announced once");

        // A notice about another project does nothing
        ToastAction::UpdateResources { project: app.session.project_id + 1 }.run(app);
        assert_eq!(app.session.images[&name].width, 4);

        harness.run_steps(2);
        let label = ToastAction::UpdateResources { project: 0 }.label();
        // The notice draws its action as a link
        harness.get_by_role_and_label(egui::Role::Link, label).focus();
        harness.run_steps(2);
        harness.key_press(egui::Key::Enter);
        harness.run_steps(2);

        let app = harness.state();
        assert_eq!(app.session.images[&name].width, 8, "the notice's button updated the resource");
        assert_eq!(app.session.history_labels().last().map(String::as_str), Some("Update resources"));
    }
}
