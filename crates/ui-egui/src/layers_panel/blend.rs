//! The blend pair of the Layers panel's rows: the blend mode and opacity of a layer row's displayed channel and of
//! an effect row, and the engine commands behind their edits.

use craft::behavior::EditEvent;
use craft::layers::ui::blend_pair::{BlendArrangement, BlendPair};
use craft::layers::ui::rows::LayerPropertyEdit;
use craft::layers::ui::tree::{LayerInfo, LayerRowKey, SubRowGroup};
use craft::ui::contract::Entry;
use serde_json::json;
use texturecraft_engine::core::{BlendMode, Channel, Effect};

use super::menus::effect_channel;
use super::tree::{LayerKey, effect_rows};
use crate::TextureCraftApp;
use crate::edit_merge::merged;
use crate::i18n::tr;

/// The modes the select offers, in menu order with the engine's separators, keyed by the mode's variant name and
/// labelled in the interface language; the closed select shows the mode's short name, so the pair fits beside a row's
/// name. Built each pass, so a language change shows at once.
pub(crate) fn modes() -> Vec<Entry<String>> {
    BlendMode::MENU
        .iter()
        .map(|item| match item {
            Some(mode) => Entry::new(format!("{mode:?}"), tr(mode.label())).closed_label(tr(mode.short())),
            None => Entry::separator(),
        })
        .collect()
}

/// The effect a sub-row key names, and whether it is in the mask's stack.
fn effect_of<'a>(app: &'a TextureCraftApp, key: &LayerRowKey<LayerKey>) -> Option<(&'a Effect, bool)> {
    let (layer, index, group) = match key {
        LayerRowKey::Effects(layer, Some(index)) => (layer, *index, SubRowGroup::Effects),
        LayerRowKey::MaskEffects(layer, Some(index)) => (layer, *index, SubRowGroup::MaskEffects),
        _ => return None,
    };
    let effect = effect_rows(&app.session.doc.project, layer.0, group).nth(index)?;
    Some((effect, group == SubRowGroup::MaskEffects))
}

/// The blend pair of a row: stacked on a layer row from the displayed channel's blend (off where the layer has none),
/// inline on an effect row, which edits the effect's own blend where no channel is displayed (mask effects, the
/// Material view). `modes` is the pass's [`modes`]; each pair owns its copy (decision 61).
pub(crate) fn cell<'a>(app: &'a TextureCraftApp, modes: &'a [Entry<String>]) -> impl Fn(&LayerRowKey<LayerKey>, &LayerInfo) -> Option<BlendPair> + 'a {
    move |key, _info| match key {
        LayerRowKey::Layer(id) => {
            let project = &app.session.doc.project;
            let layer = project.layers.get(&id.0)?;
            let content = project.content_layer(id.0).unwrap_or(layer);
            let pair = match content.blend(app.ui.layer_channel) {
                Some(blend) => BlendPair::new(modes.to_vec(), &format!("{:?}", blend.mode), f64::from(blend.opacity) * 100.0),
                None => BlendPair::new(modes.to_vec(), &format!("{:?}", BlendMode::Normal), 100.0).off(),
            };
            Some(pair.name(&layer.name))
        }
        LayerRowKey::Effects(..) | LayerRowKey::MaskEffects(..) => {
            let (effect, in_mask) = effect_of(app, key)?;
            let blend = effect.blend_of(effect_channel(app, in_mask));
            Some(
                BlendPair::new(modes.to_vec(), &format!("{:?}", blend.mode), f64::from(blend.opacity) * 100.0)
                    .arrangement(BlendArrangement::Inline)
                    .name(&effect.name),
            )
        }
        _ => None,
    }
}

/// What the edits of one row say, by kind.
struct RowEdits {
    key: LayerRowKey<LayerKey>,
    modes: Vec<EditEvent<String>>,
    opacities: Vec<EditEvent<f64>>,
}

/// Applies the pass's edits of the blend pairs; a gesture's `Begin`, `Update`s and `Commit` are one undo step.
pub(crate) fn apply(app: &mut TextureCraftApp, ctx: &egui::Context, edits: Vec<(LayerRowKey<LayerKey>, LayerPropertyEdit)>) {
    let mut rows: Vec<RowEdits> = Vec::new();
    for (key, edit) in edits {
        let at = match rows.iter().position(|row| row.key == key) {
            Some(at) => at,
            None => {
                rows.push(RowEdits { key, modes: Vec::new(), opacities: Vec::new() });
                rows.len() - 1
            }
        };
        match edit {
            LayerPropertyEdit::Blend(event) => rows[at].modes.push(event),
            LayerPropertyEdit::Opacity(event) => rows[at].opacities.push(event),
            _ => {}
        }
    }
    for row in rows {
        for (value, merge) in merged(ctx, &row.modes) {
            if let Some(mode) = BlendMode::parse(&value) {
                send(app, &row.key, json!({"mode": format!("{mode:?}"), "merge": merge}));
            }
        }
        for (percent, merge) in merged(ctx, &row.opacities) {
            send(app, &row.key, json!({"opacity": (percent / 100.0).clamp(0.0, 1.0), "merge": merge}));
        }
    }
}

/// Runs the blend change `change` on the layer or effect of `key`.
fn send(app: &mut TextureCraftApp, key: &LayerRowKey<LayerKey>, mut change: serde_json::Value) {
    let (command, mut params) = match key {
        LayerRowKey::Layer(id) => ("layer.blend", json!({"layer": id.0.0, "channel": app.ui.layer_channel.id()})),
        LayerRowKey::Effects(..) | LayerRowKey::MaskEffects(..) => {
            let Some((effect, in_mask)) = effect_of(app, key) else { return };
            let params = json!({"effect": effect.id.0, "channel": effect_channel(app, in_mask).map(Channel::id)});
            if let Some(mode) = change.as_object_mut().and_then(|object| object.remove("mode")) {
                change["blend"] = mode;
            }
            ("effect.set", params)
        }
        _ => return,
    };
    if let (Some(into), Some(from)) = (params.as_object_mut(), change.as_object()) {
        into.extend(from.clone());
    }
    app.run(command, params);
}
