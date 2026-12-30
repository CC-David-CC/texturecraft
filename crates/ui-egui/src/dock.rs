//! Helpers the Properties and generator panels share: the `with` merge of command parameters, the anchor point lists
//! and labels a source picker offers, and the hand-off of a linked material to MaterialCraft.

use serde_json::Value;
use texturecraft_engine::core::{Channel, EffectKind, LayerId};

use crate::TextureCraftApp;
use crate::i18n::{tr, trf};

/// Writes the material's package to a temporary file and opens it in MaterialCraft
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn open_link_in_materialcraft(app: &mut TextureCraftApp, layer: LayerId, link: &texturecraft_engine::core::MaterialLink) {
    let ext = texturecraft_engine::link_cmds::source_extension(&link.package);
    let file_name = format!("{}.{ext}", texturecraft_engine::formats::export::sanitize_file_stem(&link.name));
    let opened = app
        .session
        .link_package(layer)
        .and_then(|package| texturecraft_engine::link_cmds::stage_handoff_package(&file_name, package.as_slice()))
        .and_then(|path| texturecraft_engine::link_cmds::open_in_materialcraft(&path));
    match opened {
        Ok(()) => app.toast(tr("Opened in MaterialCraft: use File > Send to TextureCraft there to bring your changes back"), false),
        Err(e) => app.toast(e.to_string(), true),
    }
}

/// `base` with the fields of `extra` added
pub(crate) fn with(base: &Value, extra: Value) -> Value {
    let mut merged = base.clone();
    if let (Some(fields), Value::Object(extra_fields)) = (merged.as_object_mut(), extra) {
        fields.extend(extra_fields);
    }
    merged
}

/// Anchor points (content and mask ones) below layer `reader` in its texture set: (effect id, its name, or "layer / name" where two share a name; marked off in a mask turned off)
pub(crate) fn anchors_below(project: &texturecraft_engine::core::Project, reader: LayerId) -> Vec<(LayerId, String)> {
    let Some((texture_set, _, _)) = project.locate(reader) else { return Vec::new() };

    // (id, layer name, anchor name, in a mask, the mask off)
    let anchors: Vec<(LayerId, &str, &str, bool, bool)> = project
        .walk(texture_set)
        .into_iter()
        .map(|(id, _)| id)
        .take_while(|id| *id != reader)
        .filter_map(|id| project.layers.get(&id))
        .flat_map(|layer| {
            let content = layer.content_effects.iter().map(|effect| (effect, false, false));
            let mask = layer.mask.iter().flat_map(|mask| mask.effects.iter().map(move |effect| (effect, true, !mask.enabled)));
            content
                .chain(mask)
                .filter(|(effect, _, _)| matches!(effect.kind, EffectKind::Anchor))
                .map(move |(effect, in_mask, off)| (effect.id, layer.name.as_str(), effect.name.as_str(), in_mask, off))
        })
        .collect();
    let shared = |name: &str| anchors.iter().filter(|anchor| anchor.2 == name).count() > 1;
    anchors
        .iter()
        .map(|&(id, layer, name, in_mask, off)| {
            let label = match (shared(name), in_mask) {
                (false, _) => name.to_owned(),
                (true, false) => format!("{layer} / {name}"),
                (true, true) => trf("{layer} / mask / {name}", &[("layer", &layer), ("name", &name)]),
            };
            (id, if off { format!("{label} ({})", tr("Off")) } else { label })
        })
        .collect()
}

/// Anchor choices for the Properties source picker: those valid below both the effect's owner and its displayed instance
pub(crate) fn project_effect_anchors_below(project: &texturecraft_engine::core::Project, layer: LayerId, effect: LayerId) -> Vec<(LayerId, String)> {
    let owner = project.effect(effect).map_or(layer, |(owner, _)| owner);
    let owner_anchors = anchors_below(project, owner);
    if owner == layer {
        return owner_anchors;
    }

    let displayed_anchors = anchors_below(project, layer);
    owner_anchors.into_iter().filter(|(id, _)| displayed_anchors.iter().any(|(displayed, _)| id == displayed)).collect()
}

/// Whether anchor point `anchor` sits in a mask (it then records the mask's gray, whatever the channel).
pub(crate) fn anchor_in_mask(app: &TextureCraftApp, anchor: LayerId) -> bool {
    let project = &app.session.doc.project;
    project
        .effect(anchor)
        .and_then(|(owner, _)| project.layers.get(&owner))
        .is_some_and(|layer| layer.mask.iter().flat_map(|m| m.effects.iter()).any(|effect| effect.id == anchor))
}

/// Whether this mask anchor currently records a value
pub(crate) fn mask_anchor_enabled(app: &TextureCraftApp, anchor: LayerId) -> Option<bool> {
    let project = &app.session.doc.project;
    let (owner, _) = project.effect(anchor)?;
    let mask = project.layers.get(&owner)?.mask.as_ref()?;
    mask.effects.iter().any(|effect| effect.id == anchor).then_some(mask.enabled)
}

/// The label of a source reading anchor point `anchor` on `channel`, marked off while its mask is turned off
pub(crate) fn anchor_label(app: &TextureCraftApp, anchor: LayerId, channel: Channel) -> String {
    let name = app.session.doc.project.effect(anchor).map(|(_, e)| e.name.clone()).unwrap_or_else(|| tr("missing").into());
    let label = trf("Anchor: {name} ({channel})", &[("name", &name), ("channel", &tr(channel.label()))]);
    if mask_anchor_enabled(app, anchor) == Some(false) { format!("{label} ({})", tr("Off")) } else { label }
}
