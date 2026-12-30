//! The Layers panel's top row: the displayed channel, the Add effect and Add mask menus, the add-layer buttons, the smart material picker and remove

use std::path::PathBuf;

use craft::behavior::IconId;
use craft::ui::bars::{Bar, BarKind};
use craft::ui::buttons::{IconButton, PopupMark};
use craft::ui::contract::{Bind, Entry, PopupKind, Props as _, Show as _, ShowContainer as _, Trigger};
use craft::ui::layout_components::Row;
use craft::ui::menu::Menu;
use craft::ui::pickers::Select;
use egui::{Rect, Ui};
use serde_json::{Value, json};
use texturecraft_engine::Session;
use texturecraft_engine::core::{Channel, Layer, LayerId};
use texturecraft_engine::materials::MATERIALS;
use texturecraft_engine::paint::alphas;

use crate::TextureCraftApp;
use crate::docking::{self, Panel};
use crate::i18n::tr;
use crate::layers_panel::menus::{AddItem, BITMAP_MASK, effect_items, mask_items};
use crate::picker_group::PickerGroup;
use crate::picker_tab::PickerTab;
use crate::resource_picker;
use crate::resource_picker_item::ResourcePickerItem;
use crate::state::LayerPicker;
use crate::tile_picture::TilePicture;

mod bitmap_choice;
mod smart_material_choice;

use bitmap_choice::BitmapChoice;
use smart_material_choice::SmartMaterialChoice;

/// What the channel list shows the layer rows as: the whole material, or one channel
#[derive(Clone, Copy, Debug, PartialEq)]
enum LayerView {
    Material,
    Channel(Channel),
}

/// What a pass of the toolbar asked for, applied after the bar has run
enum ToolbarAction {
    /// The channel list picked a view
    View(LayerView),
    /// A pick of the Add effect or Add mask menu, by command
    Add { command: String },
    /// An add-layer button or Remove, run on the selection with no params
    Run(&'static str),
    /// Add smart material
    SmartMaterials,
}

/// The Layers panel's top row and the picker it has open
pub(crate) fn show(app: &mut TextureCraftApp, ui: &mut Ui) {
    let selected = app.session.selected_layer().filter(|id| app.session.doc.project.layers.contains_key(id));
    let layer = layer_of(app, selected);
    let effects = effect_items(app, layer, false, false);
    let masks = mask_items(layer);
    let effect_entries = menu_entries(tr("Add effect"), &effects);
    let mask_entries = menu_entries(tr("Add mask"), &masks);

    let current = if app.ui.layer_material_view { LayerView::Material } else { LayerView::Channel(app.ui.layer_channel) };
    let channels = app.session.doc.project.texture_set(app.session.ts()).map(|set| set.channel_list()).unwrap_or_default();
    let views: Vec<Entry<LayerView>> = std::iter::once(Entry::new(LayerView::Material, tr("Material")))
        .chain(channels.into_iter().map(|channel| Entry::new(LayerView::Channel(channel), tr(channel.label()))))
        .collect();
    // The framework tooltip has no shortcut part, so the keymap's text carries it
    let remove_tip = app.bindings.tip(tr("Remove layer"), "layer.remove");
    let smart_open = matches!(app.ui.layer_picker, LayerPicker::SmartMaterial { .. });

    let mut remove = false;
    let shown = Bar::new(tr("Layer toolbar"), BarKind::Options)
        .trailing(|ui, _| {
            // Remove stays at the bar's trailing edge at every width
            if IconButton::new(IconId::new("trash")).label(tr("Remove layer")).tooltip(remove_tip.clone()).show(ui).response.clicked() {
                remove = true;
            }
        })
        .show(ui, |ui, _| {
            let mut action = None;
            if let Some(view) = Select::new(tr("Channel"), Bind::given(current), &views).show(ui).value().copied() {
                action = Some(ToolbarAction::View(view));
            }
            for (icon, label, entries) in [("wand", tr("Add effect"), &effect_entries), ("layer_mask", tr("Add mask"), &mask_entries)] {
                let button =
                    IconButton::new(IconId::new(icon)).label(label).tooltip(label).popup(PopupKind::Menu).popup_mark(PopupMark::Menu).show(ui).response;
                if let Some(command) = Menu::new(label).opened_by(&button, Trigger::Press).pick(ui, entries).picked {
                    action = Some(ToolbarAction::Add { command });
                }
            }
            // The add-layer group leaves a short bar before the channel list and the menus narrow
            let layers = Row::new().fit_rank(1).show(ui, |ui, _| layer_buttons(ui, smart_open));
            if let Some(picked) = layers.inner.flatten() {
                action = Some(picked);
            }
            action
        });

    // PLAN: assumed the output of `Bar::show` carries the bar's `Response` as `response`, as `BarOutput` does
    let bar: Rect = shown.response.rect;
    let action = shown.inner.flatten().or(remove.then_some(ToolbarAction::Run("layer.remove")));
    match action {
        Some(ToolbarAction::View(LayerView::Material)) => app.ui.layer_material_view = true,
        Some(ToolbarAction::View(LayerView::Channel(channel))) => {
            app.ui.layer_channel = channel;
            app.ui.layer_material_view = false;
        }
        Some(ToolbarAction::Add { command }) => {
            if let Some(layer) = selected {
                if command == BITMAP_MASK {
                    open_bitmap_picker(app, layer, bar);
                } else if let Some(item) = effects.iter().chain(&masks).find(|item| item.command == command) {
                    run_on(app, layer, item.command, item.params.clone());
                }
            }
        }
        Some(ToolbarAction::Run(command)) => {
            app.run(command, Value::Null);
        }
        Some(ToolbarAction::SmartMaterials) => {
            app.ui.layer_picker = if smart_open { LayerPicker::Closed } else { LayerPicker::SmartMaterial { under: bar } };
        }
        None => {}
    }
    pickers(app, ui);
}

/// The add-layer buttons and Add smart material: what was clicked
fn layer_buttons(ui: &mut Ui, smart_open: bool) -> Option<ToolbarAction> {
    let mut action = None;
    let mut button = |ui: &mut Ui, icon: &'static str, label: &'static str, command: &'static str| {
        if IconButton::new(IconId::new(icon)).label(label).tooltip(label).show(ui).response.clicked() {
            action = Some(ToolbarAction::Run(command));
        }
    };
    button(ui, "brush", tr("Add paint layer"), "layer.add.paint");
    button(ui, "paint_bucket", tr("Add fill layer"), "layer.add.fill");
    let smart = IconButton::new(IconId::new("layers"))
        .label(tr("Add smart material"))
        .tooltip(tr("Add smart material"))
        .popup(PopupKind::Dialog)
        .expanded(smart_open)
        .show(ui)
        .response;
    if smart.clicked() {
        action = Some(ToolbarAction::SmartMaterials);
    }
    let mut button = |ui: &mut Ui, icon: &'static str, label: &'static str, command: &'static str| {
        if IconButton::new(IconId::new(icon)).label(tr(label)).tooltip(tr(label)).show(ui).response.clicked() {
            action = Some(ToolbarAction::Run(command));
        }
    };
    button(ui, "folder", "Add folder", "layer.add.group");
    action
}

/// A toolbar menu's entries: its caption, then its items by their short names, each valued by its command
fn menu_entries(caption: &'static str, items: &[AddItem]) -> Vec<Entry<String>> {
    std::iter::once(Entry::heading(caption)).chain(items.iter().map(|item| item.entry(false))).collect()
}

/// Layer `id` of the project, when there is one
fn layer_of(app: &TextureCraftApp, id: Option<LayerId>) -> Option<&Layer> {
    id.and_then(|id| app.session.doc.project.layers.get(&id))
}

/// Selects `layer` when it isn't, runs `command` on it, and shows a filter Add filter added in Properties with its picker open
pub(crate) fn run_on(app: &mut TextureCraftApp, layer: LayerId, command: &str, params: Value) {
    if app.session.selected_layer() != Some(layer) {
        app.run("layer.select", json!({"layer": layer.0}));
    }
    let mut params = params;
    if let Some(object) = params.as_object_mut() {
        object.insert("layer".into(), json!(layer.0));
    }
    let added = app.run(command, params);
    if command == "effect.add.filter"
        && let Some(effect) = added.as_ref().and_then(|result| result["effect"].as_u64())
    {
        docking::open_panel(app, Panel::Properties);
        app.ui.filter_picker = Some(effect);
    }
}

/// Opens Add bitmap mask's texture picker for `layer` under the toolbar's rect `under`, or closes it when it is already open for that layer
// PLAN: ly.A8 takes the toolbar's rect instead of a point so the picker hangs at the toolbar's width (decision 62); layers-w4's row-menu caller passes the toolbar rect
pub(crate) fn open_bitmap_picker(app: &mut TextureCraftApp, layer: LayerId, under: Rect) {
    app.ui.layer_picker = match app.ui.layer_picker {
        LayerPicker::Bitmap { layer: open, .. } if open == layer => LayerPicker::Closed,
        _ => LayerPicker::Bitmap { layer, under },
    };
}

/// The open layer picker: a pick adds what it names, Escape or a click elsewhere adds nothing, and either closes it
fn pickers(app: &mut TextureCraftApp, ui: &mut Ui) {
    match app.ui.layer_picker {
        LayerPicker::Closed => {}
        LayerPicker::Bitmap { layer, under } => {
            // The picker belongs to the layer that opened it: once the selection moves, a pick could mask a layer the user did not aim at
            if app.session.selected_layer() != Some(layer) {
                app.ui.layer_picker = LayerPicker::Closed;
                return;
            }
            let ctx = ui.ctx().clone();
            let tabs = bitmap_tabs(&app.session);
            // The popover hangs under the toolbar, at least its width (decision 62)
            let shown = resource_picker::show(ui, tr("Add bitmap mask"), Bind::<Option<BitmapChoice>>::given(None), &tabs, &app.thumbs, |picker| {
                picker.at(under.left_bottom()).width(under.width()).opened(Bind::given(true))
            });
            // The picker reports its own close; the toolbar's state is the open flag
            let (still_open, picked) = (shown.open, shown.picked);
            if !still_open {
                app.ui.layer_picker = LayerPicker::Closed;
            }
            match picked {
                Some(BitmapChoice::Import) => crate::menus::invoke(app, &ctx, "resource.import"),
                Some(BitmapChoice::Image(name)) => {
                    app.run("layer.select", json!({"layer": layer.0}));
                    app.run(BITMAP_MASK, json!({"layer": layer.0, "image": name}));
                }
                Some(BitmapChoice::Alpha(alpha)) => {
                    app.run("layer.select", json!({"layer": layer.0}));
                    app.run(BITMAP_MASK, json!({"layer": layer.0, "alpha": alpha}));
                }
                None => {}
            }
        }
        LayerPicker::SmartMaterial { under } => {
            // Opening the picker can be the first use of the saved library
            crate::shelf_library::scan_library(app);
            let tabs = smart_material_tabs(app.library.as_deref().unwrap_or_default());
            let shown = resource_picker::show(ui, tr("Add smart material"), Bind::<Option<SmartMaterialChoice>>::given(None), &tabs, &app.thumbs, |picker| {
                picker.at(under.left_bottom()).width(under.width()).opened(Bind::given(true))
            });
            // The picker reports its own close; the toolbar's state is the open flag
            let (still_open, picked) = (shown.open, shown.picked);
            if !still_open {
                app.ui.layer_picker = LayerPicker::Closed;
            }
            match picked {
                Some(SmartMaterialChoice::BuiltIn(id)) => {
                    app.run("material.apply", json!({"material": id}));
                }
                Some(SmartMaterialChoice::Saved(path)) => {
                    app.run("material.load", json!({"path": path.display().to_string()}));
                }
                None => {}
            }
        }
    }
}

/// The bitmap picker's one tab: Textures (Import... first) and the Alphas in their shelf groups
fn bitmap_tabs(session: &Session) -> Vec<PickerTab<BitmapChoice>> {
    let tile = |id, label: &str, caption, picture| ResourcePickerItem { id, label: label.to_owned(), caption, picture };
    let textures = ResourcePickerItem::textures(session, BitmapChoice::Import, |name| BitmapChoice::Image(name.to_owned()));
    let alphas = alphas::library()
        .iter()
        .map(|alpha| tile(BitmapChoice::Alpha(alpha.id.as_str()), tr(&alpha.label), Some(tr(alpha.category)), TilePicture::Alpha(alpha)))
        .collect();
    let groups = vec![PickerGroup { header: Some(tr("Textures")), items: textures }, PickerGroup { header: Some(tr("Alphas")), items: alphas }];
    vec![PickerTab { icon: IconId::new("layout_grid"), name: tr("Resources"), groups }]
}

/// The smart material picker's one tab: the built-in smart materials, then the ones the user saved
fn smart_material_tabs(library: &[PathBuf]) -> Vec<PickerTab<SmartMaterialChoice>> {
    let built_in = MATERIALS
        .iter()
        .filter(|material| material.smart)
        .map(|material| ResourcePickerItem {
            id: SmartMaterialChoice::BuiltIn(material.id),
            label: tr(material.label).to_owned(),
            caption: Some(tr(material.category)),
            picture: TilePicture::Material(material.id),
        })
        .collect();
    let saved: Vec<_> = library
        .iter()
        // The load command requires a UTF-8 path
        .filter(|path| !crate::shelf_library::is_saved_mask(path) && path.to_str().is_some())
        .map(|path| ResourcePickerItem {
            id: SmartMaterialChoice::Saved(path.clone()),
            label: crate::shelf_library::saved_material_name(path).to_owned(),
            caption: None,
            picture: TilePicture::Glyph(IconId::new("sphere")),
        })
        .collect();
    let mut groups = vec![PickerGroup { header: Some(tr("Smart materials")), items: built_in }];
    if !saved.is_empty() {
        groups.push(PickerGroup { header: Some(tr("Your assets")), items: saved });
    }
    vec![PickerTab { icon: IconId::new("layers"), name: tr("Smart materials"), groups }]
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::ffi::OsStringExt;

    use super::*;

    #[test]
    fn the_smart_material_picker_lists_only_files_it_can_name_to_the_load_command() {
        let unnameable = PathBuf::from(std::ffi::OsString::from_vec(b"/library/rust\xff.tcmat".to_vec()));
        let tabs = smart_material_tabs(&[unnameable, PathBuf::from("/library/steel.tcmat")]);

        let saved: Vec<_> = tabs
            .iter()
            .flat_map(|tab| &tab.groups)
            .flat_map(|group| &group.items)
            .filter_map(|item| match &item.id {
                SmartMaterialChoice::Saved(path) => Some(path.as_path()),
                SmartMaterialChoice::BuiltIn(_) => None,
            })
            .collect();

        assert_eq!(saved, [std::path::Path::new("/library/steel.tcmat")]);
    }
}
