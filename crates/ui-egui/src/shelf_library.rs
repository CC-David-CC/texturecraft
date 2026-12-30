//! The Assets panel's rows under the grid: the user's saved smart materials and masks, and the saved brush presets

use std::path::Path;
#[cfg(not(target_arch = "wasm32"))]
use std::path::PathBuf;

#[cfg(not(target_arch = "wasm32"))]
use craft::behavior::cursor::IconId;
use craft::behavior::{ColumnWidth, Selection, SelectionChange, keyed};
use craft::i18n::matcher::Matcher;
use craft::ui::buttons::Button;
#[cfg(not(target_arch = "wasm32"))]
use craft::ui::buttons::IconButton;
#[cfg(not(target_arch = "wasm32"))]
use craft::ui::contract::ListDrag;
use craft::ui::contract::request_rename;
use craft::ui::contract::{
    Bind, CollectionEvent, ColumnKey, ColumnSpec, LeadSource, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _,
};
#[cfg(not(target_arch = "wasm32"))]
use craft::ui::display::{Shade, Text};
use craft::ui::list::{List, ListRow};
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::runtime::env::Label;
use craft::ui::sections::Section;
use craft::ui::text::TextField;
use egui::Ui;
use serde_json::json;
#[cfg(not(target_arch = "wasm32"))]
use texturecraft_engine::formats::mcmat::MCMAT_EXT;

use crate::TextureCraftApp;
use crate::i18n::tr;
#[cfg(not(target_arch = "wasm32"))]
use crate::i18n::trf;
use crate::shelf::matches;
#[cfg(not(target_arch = "wasm32"))]
use crate::shelf::{Asset, ShelfDrag, apply};

// PLAN: assumed module paths `craft::ui::{list, menu, buttons, display, text}` and `craft::i18n::matcher::Matcher`; `CollectionResponse::menu: Option<K>` is the row whose context menu is open; `request_rename(ctx, list, &key)` asks the list to rename a row; `CollectionEvent::Rename(edit)` with `edit.value() -> Option<&Rename<K>>`. The brush-name draft lives in egui memory because `TextField` has no kept binding I could read back here.

/// The name of a saved material whose file has no usable stem
const SAVED_MATERIAL_NAME: &str = "material";
/// The one column of the brush list
const NAME: ColumnKey = ColumnKey::new("name");

/// Whether a library file is a saved smart mask (not a smart material)
pub(crate) fn is_saved_mask(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == texturecraft_engine::smart_masks::SMART_MASK_EXT)
}

/// A saved smart material's name: its file name without the extension
pub(crate) fn saved_material_name(path: &Path) -> &str {
    path.file_stem().and_then(|stem| stem.to_str()).unwrap_or(SAVED_MATERIAL_NAME)
}

/// How many of the user's saved smart masks (`masks`) or smart materials match `matcher` (none until the library is read)
pub(crate) fn saved_matching(app: &TextureCraftApp, matcher: Option<&Matcher>, masks: bool) -> usize {
    app.library.iter().flatten().filter(|path| is_saved_mask(path) == masks && matches(matcher, &[saved_material_name(path)])).count()
}

/// Read the user's saved smart materials (desktop library folder and the added library locations) unless they are already listed
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn scan_library(app: &mut TextureCraftApp) {
    if app.library.is_some() {
        return;
    }

    let saved_asset = |path: &PathBuf| {
        path.extension()
            .is_some_and(|extension| extension == "tcmat" || extension == MCMAT_EXT || extension == texturecraft_engine::smart_masks::SMART_MASK_EXT)
    };

    // The library folder, then each location added in Settings > Libraries
    let added = app.ui.prefs.libraries.iter().map(|location| PathBuf::from(location.path.trim()));
    let mut files: Vec<PathBuf> = std::iter::once(crate::library_dir())
        .chain(added.filter(|path| path.is_absolute()))
        .filter_map(|folder| std::fs::read_dir(folder).ok())
        .flatten()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(saved_asset)
        .collect();
    files.sort();
    files.dedup();
    app.library = Some(files);
}

/// The web build has no library folder
#[cfg(target_arch = "wasm32")]
pub(crate) fn scan_library(_: &mut TextureCraftApp) {}

/// The row a click or Enter applies. These lists keep no selection, so a click on a row is a selection change to it
/// (`Picked` only follows a click that leaves a held selection as it was); a key that moves the lead applies nothing.
fn applied<K, E>(event: CollectionEvent<K, E>) -> Option<K> {
    match event {
        CollectionEvent::Selection { change: SelectionChange::Set(keys), by: LeadSource::Pointer, .. } => keys.into_iter().last(),
        CollectionEvent::Picked { key, .. } | CollectionEvent::Activate(key) => Some(key),
        _ => None,
    }
}

/// The asset a library file stands for
#[cfg(not(target_arch = "wasm32"))]
fn asset_of(path: &Path, masks: bool) -> Asset {
    let location = path.display().to_string();
    if masks { Asset::SavedMask(location) } else { Asset::Library(location) }
}

/// The user's saved smart materials (or masks) matching `matcher`, as rows under the grid
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn saved(app: &mut TextureCraftApp, ui: &mut Ui, matcher: Option<&Matcher>, masks: bool) {
    let order: Vec<PathBuf> =
        app.library.iter().flatten().filter(|path| is_saved_mask(path) == masks && matches(matcher, &[saved_material_name(path)])).cloned().collect();
    if matcher.is_some() && order.is_empty() {
        return;
    }

    let title = if masks { tr("My smart masks") } else { tr("My smart materials") };
    let mut rescan = false;
    let mut clicked: Option<PathBuf> = None;
    Section::new(title)
        .controls(|ui, _| {
            rescan = IconButton::new(IconId::new("rotate_cw")).label(tr("Rescan the library folder")).show(ui).clicked();
        })
        .show(ui, |ui, _| {
            if order.is_empty() {
                let hint = if masks { tr("Right-click a layer > Create smart mask") } else { tr("Right-click a layer > Create smart material") };
                Text::new(hint).shade(Shade::Muted).show(ui);
                return;
            }
            // Only a primary click applies a row, as in production: a right or middle press picks nothing
            let out = List::new(title)
                .select(SelectMode::Single)
                .allow_empty(true)
                .primary_picks(true)
                .selection(Bind::given(Selection::new(Vec::new(), None, None)))
                .drag_payload(move |drag: &ListDrag<PathBuf>| {
                    Some(ShelfDrag { asset: asset_of(&drag.grabbed, masks), label: saved_material_name(&drag.grabbed).to_owned() })
                })
                .show_items(ui, &keyed(&order, |path: &PathBuf| path.clone()), &mut |key, item| {
                    let hover = if masks {
                        "{file}: replace the selected layer's mask (or drag it onto a layer in the stack)"
                    } else {
                        "{file}: add above the selected layer (or drag it into the layer stack or onto the viewport)"
                    };
                    let icon = if masks {
                        "contrast"
                    } else if key.extension().is_some_and(|extension| extension == MCMAT_EXT) {
                        "graph"
                    } else {
                        "sphere"
                    };
                    let name = saved_material_name(key).to_owned();
                    ListRow::new(name.clone())
                        .trailing_icon(IconId::new(icon), name)
                        .tooltip(Label::from(trf(hover, &[("file", &key.display())])))
                        .cells(item.cells())
                        .state(item.row.clone())
                });
            for event in out.events {
                if let Some(key) = applied(event) {
                    clicked = Some(key);
                }
            }
        });

    if rescan {
        app.library = None;
    }
    if let Some(path) = clicked {
        apply(app, &asset_of(&path, masks));
    }
}

/// The web build has no library folder
#[cfg(target_arch = "wasm32")]
pub(crate) fn saved(_: &mut TextureCraftApp, _: &mut Ui, _: Option<&Matcher>, _: bool) {}

/// What the user did in the brush list this pass
enum BrushAction {
    Apply(String),
    Replace(String),
    Delete(String),
    Rename(String, String),
}

/// Manage the user brush library through engine commands
pub(crate) fn my_brushes(app: &mut TextureCraftApp, ui: &mut Ui, matcher: Option<&Matcher>) {
    let names: Vec<String> = app.session.brush_presets.list.iter().map(|preset| preset.name.clone()).filter(|name| matches(matcher, &[name])).collect();
    if matcher.is_some() && names.is_empty() {
        return;
    }

    let ctx = ui.ctx().clone();
    let list_id = ui.make_persistent_id("my_brushes_list");
    let draft_id = ui.make_persistent_id("brush_preset_name");
    let mut draft: String = ui.data(|data| data.get_temp(draft_id)).unwrap_or_default();
    let mut action: Option<BrushAction> = None;
    let mut save = false;

    Section::new(tr("My brushes")).show(ui, |ui, _| {
        // Only a primary click loads a brush: a right-click opens the row's menu and leaves the current brush
        let out = List::new(tr("My brushes"))
            .id(list_id)
            .select(SelectMode::Single)
            .allow_empty(true)
            .primary_picks(true)
            .rename(true)
            .rename_column(NAME)
            .columns(vec![ColumnSpec::new(NAME, Label::Empty, ColumnWidth::fill(1.0))])
            .can_rename(|_| true)
            .selection(Bind::given(Selection::new(Vec::new(), None, None)))
            .show_items(ui, &keyed(&names, |name: &String| name.clone()), &mut |key, item| {
                ListRow::new(key.clone()).tooltip(Label::from(tr("Use this brush (with its size)"))).cells(item.cells()).state(item.row.clone())
            });
        for event in out.events {
            match event {
                CollectionEvent::Rename(edit) => {
                    if let Some(rename) = edit.value() {
                        action = Some(BrushAction::Rename(rename.key.clone(), rename.name.clone()));
                    }
                }
                event => {
                    if let Some(key) = applied(event) {
                        action = Some(BrushAction::Apply(key));
                    }
                }
            }
        }
        if let Some(name) = out.menu.clone().map(|request| request.key) {
            let shown = Menu::context(tr("Brush"), &out.response).show(ui, |ui, _| {
                if MenuItem::new(tr("Rename this brush")).show(ui).ran {
                    request_rename(&ctx, list_id, &name);
                }
                if MenuItem::new(tr("Replace with the current brush")).show(ui).ran {
                    return Some(BrushAction::Replace(name.clone()));
                }
                if MenuItem::new(tr("Delete this brush")).show(ui).ran {
                    return Some(BrushAction::Delete(name.clone()));
                }
                None
            });
            if let Some(Some(chosen)) = shown.inner {
                action = Some(chosen);
            }
        }

        TextField::new(tr("Brush name"), Bind::bound(&mut draft)).placeholder(tr("Brush name")).show(ui);
        save = Button::new(tr("Save current brush")).enabled(!draft.trim().is_empty()).show(ui).clicked();
    });

    match action {
        Some(BrushAction::Apply(name)) => {
            app.run("brush.preset.apply", json!({"preset": name}));
        }
        Some(BrushAction::Replace(name)) => {
            app.run("brush.preset.store", json!({"name": name, "overwrite": true}));
        }
        Some(BrushAction::Delete(name)) => {
            app.run("brush.preset.delete", json!({"name": name}));
        }
        // A failed rename is reported by the command; the row goes back to its name either way
        Some(BrushAction::Rename(old, new)) => {
            app.run("brush.preset.rename", json!({"name": old, "to": new}));
        }
        None => {}
    }
    if save && app.run("brush.preset.store", json!({"name": draft})).is_some() {
        draft.clear();
    }
    ui.data_mut(|data| data.insert_temp(draft_id, draft));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Saved smart materials in a location added in Settings > Libraries are listed with the library folder's
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_shelf_lists_saved_materials_of_added_library_locations() {
        let dir = std::env::temp_dir().join(format!("tc-shelf-added-library-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let saved = dir.join("Rusty Plate.tcmat");
        std::fs::write(&saved, b"").unwrap();
        std::fs::write(dir.join("notes.txt"), b"").unwrap();
        let session = texturecraft_engine::Session::closed().unwrap();
        let context = egui::Context::default();
        let mut app = TextureCraftApp::new(&eframe::CreationContext::_new_kittest(context.clone()), session);
        scan_library(&mut app);

        let prefs = serde_json::json!({"prefs": {"libraries": [{"name": "plates", "path": dir}]}});
        assert_eq!(crate::control::handle(&mut app, &context, "ui.set", &prefs)["ok"], true);
        scan_library(&mut app);

        let listed = app.library.as_ref().unwrap();
        assert!(listed.contains(&saved), "{listed:?}");
        assert!(!listed.iter().any(|path| path.extension().is_some_and(|extension| extension == "txt")), "only saved assets are listed");

        let prefs = serde_json::json!({"prefs": {"libraries": []}});
        assert_eq!(crate::control::handle(&mut app, &context, "ui.set", &prefs)["ok"], true);
        scan_library(&mut app);

        assert!(!app.library.as_ref().unwrap().contains(&saved));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
