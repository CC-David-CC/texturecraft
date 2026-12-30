//! Copy a layer's mask and paste it on another layer, in this or another texture set. The mask
//! clipboard is its own, so a copied mask never pastes as a layer or an effect.

use serde_json::{Value, json};
use texturecraft_core::Source;

use crate::commands::{CommandSpec, bad, has_layer, layer_param};
use crate::copied_mask::CopiedMask;
use crate::layer_ops::fit;
use crate::mask_cmds::anchor_source;
use crate::session::StackTarget;
use crate::{EngineError, Result, Session, cmd};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "mask.copy",
            "Copy mask",
            ["Layers", "Mask"],
            None,
            "{layer?} — the mask the layer draws with (an instance's source mask until it has its own), with its painted pixels",
            has_mask,
            copy
        ),
        cmd!(
            "mask.paste",
            "Paste mask",
            ["Layers", "Mask"],
            None,
            "{layer?} — the copied mask replaces the layer's own mask (an instance gets its own), painted pixels resampled to the layer's texture set; one undo step",
            can_paste,
            paste
        ),
    ]
}

fn has_mask(s: &Session) -> std::result::Result<(), String> {
    has_layer(s)?;
    let project = &s.doc.project;
    let drawn = s.selected_layer().and_then(|layer| project.layers.get(&project.mask_owner(layer))).and_then(|owner| owner.mask.as_ref());
    drawn.map(|_| ()).ok_or_else(|| "the layer has no mask".into())
}

fn can_paste(s: &Session) -> std::result::Result<(), String> {
    has_layer(s)?;
    s.mask_clipboard.as_ref().map(|_| ()).ok_or_else(|| "no mask is copied".into())
}

fn copy(s: &mut Session, p: &Value) -> Result<Value> {
    let layer = layer_param(s, "mask.copy", p)?;
    let owner = s.doc.project.mask_owner(layer);
    let mask = s.doc.project.layer(owner)?.mask.clone().ok_or_else(|| EngineError::Other("the layer has no mask".into()))?;
    let paint = mask.effects.iter().filter_map(|effect| s.doc.pixels.masks.get(&effect.id).map(|image| (effect.id, image.clone()))).collect();

    s.mask_clipboard = Some(CopiedMask { mask, paint });
    Ok(json!({ "copied": layer.0 }))
}

fn paste(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "mask.paste";
    let copied = s.mask_clipboard.clone().ok_or_else(|| EngineError::Other("no mask is copied".into()))?;
    let layer = layer_param(s, CMD, p)?;

    // Each anchor point the mask reads must be below its new layer, and each image it reads loaded
    for effect in &copied.mask.effects {
        let input_anchors = effect.inputs.values().filter_map(|source| match source {
            Source::Anchor { anchor, channel, .. } => Some((*anchor, *channel)),
            _ => None,
        });
        for (anchor, channel) in effect.kind.anchors_read().into_iter().chain(input_anchors) {
            anchor_source(s, CMD, layer, anchor, channel)?;
        }

        if let Some(missing) = effect.images_read().find(|name| !s.images.contains_key(*name)) {
            return Err(bad(CMD, format!("no image resource `{missing}` (the copied mask reads it; import it first)")));
        }
    }

    let (set, _, _) = s.doc.project.locate(layer).ok_or_else(|| EngineError::Other("the layer is not in a stack".into()))?;
    let size = s.doc.project.texture_set(set)?.size();

    s.edit("Paste mask", |s| {
        let mut mask = copied.mask;
        for effect in &mut mask.effects {
            let old = effect.id;
            effect.id = s.doc.project.alloc_id();
            if let Some((_, image)) = copied.paint.iter().find(|(id, _)| *id == old) {
                s.doc.pixels.masks.insert(effect.id, fit(image, size, &[0, 0]));
            }
        }

        // The replaced mask's painted pixels go with it
        let replaced = s.doc.project.layer_mut(layer)?.mask.replace(mask);
        for effect in replaced.into_iter().flat_map(|mask| mask.effects) {
            s.doc.pixels.masks.remove(&effect.id);
        }

        if let Some((layer_set, _, _)) = s.doc.project.locate(layer) {
            s.select_one(layer_set, layer);
            if layer_set == s.ts() {
                s.target = StackTarget::Mask;
            }
        }
        Ok(())
    })?;

    Ok(json!({ "layer": layer.0 }))
}
