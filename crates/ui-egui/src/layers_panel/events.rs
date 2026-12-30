//! What the Layers panel's events do: each one runs the engine command production's rows ran, so
//! the automation interface reaches every change the panel makes.

use craft::behavior::{EditEvent, SelectionChange};
use craft::keymap::Mods;
use craft::layers::ui::panel::{LayerColumn, LayerDrop, LayerMove, LayerPosition, LayerSelect, LayerToggle, LayersEvent, SubRowMove};
use craft::layers::ui::tree::{LayerPart, LayerRowKey, LayerTree as _};
use craft::theme::LabelColor;
use craft::ui::contract::OpenChange;
use egui::{Context, Rect};
use serde_json::json;
use texturecraft_engine::ViewMode;
use texturecraft_engine::core::LayerId;

use super::tree::{LayerKey, LayersModel, tag_of, toggle_stack};
use crate::TextureCraftApp;
use crate::shelf::{Asset, ShelfDrag};

/// Apply the panel's events of this pass, in the order they happened. `menu_anchor` is where the
/// row menu a `Menu` pick came from opened.
pub(super) fn apply(app: &mut TextureCraftApp, ctx: &Context, events: Vec<LayersEvent<LayerKey>>, menu_anchor: Option<Rect>) {
    for event in events {
        match event {
            LayersEvent::Select(select) => select_rows(app, select),
            LayersEvent::Toggle(toggle) => toggle_rows(app, toggle),
            LayersEvent::CellClick { row, column: LayerColumn::Visibility, mods, .. } if mods.alt => toggle_solo(app, row.layer().0, mods.shift),
            LayersEvent::ThumbClick { layer, part, mods, .. } => thumb_click(app, layer, part, mods),
            LayersEvent::FxOpen { layer, open, .. } => fx_open(app, layer, open),
            LayersEvent::Open(change) => fold(app, change),
            LayersEvent::Rename { row, text, .. } => rename(app, &row, &text),
            LayersEvent::Drop(EditEvent::Set { after, .. }) => drop_rows(app, after),
            LayersEvent::Delete(rows) => remove_effects(app, &rows),
            LayersEvent::HostDrop { payload, target, position, .. } => {
                if let Some(drag) = payload.get::<ShelfDrag>() {
                    // Only a folder takes a material inside; on another row's middle it goes directly below the row
                    let position = if position == LayerPosition::Into && !app.layers_view.model.is_folder(&target) { LayerPosition::After } else { position };
                    for (command, params) in crate::shelf_drop::onto_layer(&drag.asset, target.0, position) {
                        app.run(command, params);
                    }
                }
            }
            LayersEvent::Menu { target, command, .. } => super::menus::apply(app, ctx, &target, &command, menu_anchor),
            LayersEvent::LabelColor { rows, color, .. } => label_color(app, &rows, color),
            // PLAN: layers-w1 — a mask's link chain shows on hover, but TextureCraft masks have no link; `MaskLink` is ignored until the panel can hide the chain.
            // The rows have no activation, show-only eye, clip line, blend rows, filter bar or footer here.
            _ => {}
        }
    }
}

/// Show `layer` alone (its mask ignored with `ignore_mask`), or end the solo when it is the one shown.
pub(super) fn toggle_solo(app: &mut TextureCraftApp, layer: LayerId, ignore_mask: bool) {
    if app.session.solo.is_some_and(|solo| solo.layer == layer) {
        app.run("view.solo", json!({"layer": null}));
    } else {
        app.run("view.solo", json!({"layer": layer.0, "ignoreMask": ignore_mask}));
    }
}

/// Whether a shelf asset may drop `position` of the row of `layer`: a material anywhere (on the
/// middle of a row that is not a folder it lands below the row), a smart mask on any row, a filter
/// on a layer that is not a folder.
pub(super) fn accepts_shelf(model: &LayersModel, drag: &ShelfDrag, layer: &LayerKey, _position: LayerPosition) -> bool {
    let folder = model.is_folder(layer);
    match &drag.asset {
        asset if asset.is_material() => true,
        Asset::SmartMask(_) | Asset::SavedMask(_) => true,
        Asset::Filter(_) => !folder,
        _ => false,
    }
}

/// A click or a selection key: Shift selects the rows from the last clicked layer, Ctrl/Cmd adds
/// or takes out one layer, an effect row selects that effect, a thumbnail selects its part and
/// toggles its stack, and a plain click on the row selects the layer alone and closes its stack.
/// A click on the empty space keeps the selection.
fn select_rows(app: &mut TextureCraftApp, select: LayerSelect<LayerKey>) {
    let LayerSelect { change, part, row, mods, .. } = select;
    match change {
        SelectionChange::Toggle(layer) => {
            app.run("layer.select", json!({"layer": layer.0.0, "toggle": true}));
        }
        SelectionChange::Set(layers) => {
            let Some(last) = layers.last().copied() else { return };
            let effect = row.as_ref().and_then(|row| app.layers_view.model.effect_of(row).map(|effect| (row.layer().0.0, effect)));
            if mods.shift {
                app.run("layer.select", json!({"layer": last.0.0, "range": true}));
            } else if let Some((layer, effect)) = effect {
                app.run("layer.select", json!({"layer": layer, "target": effect}));
            } else if layers.len() > 1 {
                let ids: Vec<u64> = layers.iter().map(|layer| layer.0.0).collect();
                app.run("layer.select", json!({"layers": ids, "layer": last.0.0}));
            } else if let Some(part) = part {
                part_click(app, last, part, mods);
            } else {
                app.run("layer.select", json!({"layer": last.0.0}));
                app.ui.layer_stack = None;
            }
        }
        _ => {}
    }
}

/// A plain click on a content or mask thumbnail: selects that part and opens or closes its effect
/// stack; a content click leaves the mask view unless Alt is held.
fn part_click(app: &mut TextureCraftApp, layer: LayerKey, part: LayerPart, mods: Mods) {
    let mask = part == LayerPart::LayerMask;
    let stack = app.layers_view.model.stack_of_part(&layer, part);
    app.run("layer.select", json!({"layer": layer.0.0, "target": if mask { "mask" } else { "content" }}));
    app.ui.layer_stack = toggle_stack(app.ui.layer_stack, stack);
    if !mask && !mods.alt && matches!(app.session.view, ViewMode::Mask(_)) {
        app.run("viewport.view", json!({"mode": "material"}));
    }
}

/// A modified thumbnail click: on a mask, Shift switches it on or off and Alt shows it in the
/// viewport (Alt again goes back to the material); on the content, Shift and Ctrl/Cmd pick rows as
/// on the row, and Alt selects the content without leaving the mask view.
fn thumb_click(app: &mut TextureCraftApp, layer: LayerKey, part: LayerPart, mods: Mods) {
    let id = layer.0.0;
    if part == LayerPart::LayerMask {
        if mods.shift && !mods.alt {
            app.run("mask.toggle", json!({"layer": id}));
        } else if mods.alt {
            app.run("layer.select", json!({"layer": id, "target": "mask"}));
            let showing = app.session.view == ViewMode::Mask(layer.0);
            let view = if showing { json!({"mode": "material"}) } else { json!({"mode": "mask", "layer": id}) };
            app.run("viewport.view", view);
        } else {
            part_click(app, layer, part, mods);
        }
    } else if mods.shift {
        app.run("layer.select", json!({"layer": id, "range": true}));
    } else if mods.cmd {
        app.run("layer.select", json!({"layer": id, "toggle": true}));
    } else {
        part_click(app, layer, LayerPart::Pixels, mods);
    }
}

/// The effects disclosure of `layer`: opens the stack of its targeted part (else the one it has),
/// or closes the layer's open stack.
fn fx_open(app: &mut TextureCraftApp, layer: LayerKey, open: bool) {
    if !open {
        if app.ui.layer_stack.is_some_and(|(shown, _)| shown == layer.0.0) {
            app.ui.layer_stack = None;
        }
        return;
    }
    let model = &app.layers_view.model;
    let mask_first = model.active() == Some(layer) && !super::targets_content(app);
    let (first, second) = if mask_first { (LayerPart::LayerMask, LayerPart::Pixels) } else { (LayerPart::Pixels, LayerPart::LayerMask) };
    if let Some(stack) = model.stack_of_part(&layer, first).or_else(|| model.stack_of_part(&layer, second)) {
        app.ui.layer_stack = Some(stack);
    }
}

/// A folder's caret (with Alt, every folder inside it too): a view change with no undo step.
fn fold(app: &mut TextureCraftApp, change: OpenChange<LayerKey>) {
    let model = &app.layers_view.model;
    let mut folders = vec![change.key];
    if change.all {
        folders.extend(model.folders_in(&change.key));
    }
    folders.retain(|folder| model.is_folder(folder));
    for folder in folders {
        app.run("layer.set", json!({"layer": folder.0.0, "collapsed": !change.open}));
    }
}

/// An eye: a click sets its row, a sweep sets every row it crossed as one step on release, and
/// Escape during the sweep leaves every eye as it was.
fn toggle_rows(app: &mut TextureCraftApp, toggle: LayerToggle<LayerKey>) {
    if toggle.column != LayerColumn::Visibility {
        return;
    }
    let visible = match toggle.edit {
        EditEvent::Set { after, .. } | EditEvent::Commit { after, .. } => after,
        _ => return,
    };
    let model = &app.layers_view.model;
    let layers: Vec<u64> = toggle.rows.iter().filter_map(|row| if let LayerRowKey::Layer(layer) = row { Some(layer.0.0) } else { None }).collect();
    let effects: Vec<u64> = toggle.rows.iter().filter_map(|row| model.effect_of(row)).collect();
    let mut merge = false;
    if let Some(first) = layers.first().copied() {
        // The eye sets its own rows only, even on one of several selected layers
        app.run("layer.visible", json!({"layers": layers, "layer": first, "visible": visible}));
        merge = true;
    }
    for effect in effects {
        app.run("effect.set", json!({"effect": effect, "visible": visible, "merge": merge}));
        merge = true;
    }
}

fn rename(app: &mut TextureCraftApp, row: &LayerRowKey<LayerKey>, name: &str) {
    match row {
        LayerRowKey::Layer(layer) => {
            app.run("layer.rename", json!({"layer": layer.0.0, "name": name}));
        }
        sub => {
            if let Some(effect) = app.layers_view.model.effect_of(sub) {
                app.run("effect.set", json!({"effect": effect, "name": name}));
            }
        }
    }
}

fn drop_rows(app: &mut TextureCraftApp, drop: LayerDrop<LayerKey>) {
    match drop {
        LayerDrop::Layers(moved) => move_layers(app, moved),
        LayerDrop::SubRows(moved) => move_effect(app, &moved),
        // Transfers and mask moves are refused while dragging (`LayersModel::accepts_drop`, `accepts_mask_drop`)
        _ => {}
    }
}

/// Layers dropped beside or into a layer, as one step. Below the bottom layer of a folder, which
/// `layer.move` has no place for, the layers go above it and it goes back above them, merged into
/// the same step.
fn move_layers(app: &mut TextureCraftApp, moved: LayerMove<LayerKey>) {
    let ids: Vec<u64> = moved.layers.iter().map(|layer| layer.0.0).collect();
    let Some(top) = ids.first().copied() else { return };
    let target = moved.target.0.0;
    match moved.position {
        LayerPosition::Before => {
            app.run("layer.move", json!({"layers": ids, "above": target}));
        }
        LayerPosition::Into => {
            app.run("layer.move", json!({"layers": ids, "above": target, "inside": true}));
        }
        LayerPosition::After => {
            // Below a layer is above the next sibling that is not itself moving; only the bottom row has none
            let model = &app.layers_view.model;
            let parent = model.parent(&moved.target);
            let siblings = model.children(parent.as_ref());
            let below = siblings.iter().skip_while(|sibling| **sibling != moved.target).skip(1).find(|sibling| !ids.contains(&sibling.0.0)).copied();
            match (below, parent) {
                (Some(below), _) => {
                    app.run("layer.move", json!({"layers": ids, "above": below.0.0}));
                }
                (None, None) => {
                    app.run("layer.move", json!({"layers": ids, "index": 0}));
                }
                (None, Some(_)) => {
                    if app.run("layer.move", json!({"layers": ids, "above": target})).is_some() {
                        app.run("layer.move", json!({"layers": [target], "above": top, "merge": true}));
                    }
                }
            }
        }
        _ => {}
    }
}

/// An effect row dropped within its stack. Rows count top first with the moved row taken out;
/// `effect.move` takes the effect out and counts from the bottom, so the index is `len - 1 - to`
/// with `len` the stack's length before the move: in [e0, e1, e2] (e2 on top) e2 moved to the
/// bottom row (`to` 2) lands at index 0, and e0 moved to the top row (`to` 0) at index 2.
fn move_effect(app: &mut TextureCraftApp, moved: &SubRowMove<LayerKey>) {
    let model = &app.layers_view.model;
    let len = model.stack_len(&moved.layer, moved.group);
    let (Some(effect), Some(index)) = (model.effect_at(&moved.layer, moved.group, moved.from), len.checked_sub(1 + moved.to)) else { return };
    app.run("effect.move", json!({"effect": effect, "index": index}));
}

/// An effect row's remove part: removes its effect, several as one step.
fn remove_effects(app: &mut TextureCraftApp, rows: &[LayerRowKey<LayerKey>]) {
    let effects: Vec<u64> = rows.iter().filter_map(|row| app.layers_view.model.effect_of(row)).collect();
    for (at, effect) in effects.into_iter().enumerate() {
        app.run("effect.remove", json!({"effect": effect, "merge": at > 0}));
    }
}

/// A Label Color pick: the colour tag of every layer it names, as one step; None clears the tag.
fn label_color(app: &mut TextureCraftApp, rows: &[LayerKey], color: Option<LabelColor>) {
    let tag = color.and_then(tag_of);
    for (at, layer) in rows.iter().enumerate() {
        let mut params = json!({"layer": layer.0.0, "merge": at > 0});
        if let Some(tag) = tag {
            params["tag"] = json!(tag);
        }
        app.run("layer.colorTag", params);
    }
}
