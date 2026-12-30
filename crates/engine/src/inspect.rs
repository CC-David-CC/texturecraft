//! JSON views of the session for agents: everything an agent changed must be visible here
//! without a screenshot.

use serde_json::{Value, json};
use texturecraft_core::{Effect, EffectKind, Fill, Filter, Generator, GeneratorKind, Layer, LayerKind, NormalFormat, Projection, Sampling, Source};

use crate::Session;
use crate::session::StackTarget;

fn source_json(source: &Source) -> Value {
    match source {
        Source::Uniform(value) => json!({ "uniform": value }),
        Source::Procedural { pattern, low, high, ramp } => {
            let mut out = json!({
                "procedural": pattern.kind.label(), "scale": pattern.scale, "seed": pattern.seed, "contrast": pattern.contrast,
                "balance": pattern.balance, "invert": pattern.invert, "low": low, "high": high
            });

            if !pattern.resolution.is_default() {
                out["resolution"] =
                    json!({ "mode": format!("{:?}", pattern.resolution.mode), "custom": pattern.resolution.custom, "factor": pattern.resolution.factor });
            }
            if let Some(tile) = &pattern.tile {
                out["tile"] = crate::procedural_params::tile_report(tile);
            }

            with_ramp(out, ramp)
        }
        Source::Image { name, normal_format: NormalFormat::OpenGl } => json!({ "image": name }),
        Source::Image { name, normal_format: NormalFormat::DirectX } => json!({ "image": name, "normalFormat": "directX" }),
        Source::ImageTiles { tiles, normal_format: NormalFormat::OpenGl } => json!({ "imageTiles": tiles }),
        Source::ImageTiles { tiles, normal_format: NormalFormat::DirectX } => json!({ "imageTiles": tiles, "normalFormat": "directX" }),
        Source::Anchor { anchor, channel, ramp } => with_ramp(json!({ "anchor": anchor.0, "channel": channel.id() }), ramp),
    }
}

/// `out` with the gradient map stops of its source as `colors`, when it has any
fn with_ramp(mut out: Value, ramp: &[[f32; 3]]) -> Value {
    if !ramp.is_empty() {
        out["colors"] = json!(ramp);
    }
    out
}

fn fill_json(fill: &Fill) -> Value {
    let sources = fill.sources.iter().map(|(channel, source)| (channel.id().to_string(), source_json(source)));
    let mut out = json!({ "sources": sources.collect::<serde_json::Map<_, _>>() });
    placement_json(&fill.projection, &fill.sampling, &mut out);
    if let Some(link) = &fill.link {
        out["link"] = json!(link);
    }
    if let Some(material) = &fill.material {
        out["material"] = json!(material);
    }
    out
}

/// Where a fill lands and how it reads its sources: the projection, its frame when placed on the surface, and the sampling
fn placement_json(projection: &Projection, sampling: &Sampling, out: &mut Value) {
    out["projection"] = json!(projection.label());
    out["projectionSettings"] = json!(projection);
    out["filtering"] = json!(sampling.filtering.id());
    out["wrap"] = json!(sampling.wrap.id());
    out["scaleMode"] = json!(sampling.scale.id());
    out["symmetry"] = json!(sampling.symmetry);
    if let Some(frame) = projection.placed() {
        out["decal"] = json!(frame);
    }
}

/// A mask or content (`content`) effect
fn effect_json(session: &Session, effect: &Effect, content: bool) -> Value {
    let mut out = json!({ "id": effect.id.0, "name": effect.name, "kind": effect.kind.name(), "visible": effect.visible, "blend": effect.blend.label(), "opacity": effect.opacity });
    if !effect.channel_blends.is_empty() {
        let channels =
            effect.channel_blends.iter().map(|(channel, blend)| (channel.id().to_string(), json!({ "blend": blend.mode.label(), "opacity": blend.opacity })));
        out["channelBlends"] = Value::Object(channels.collect());
    }
    if !effect.off_channels.is_empty() {
        out["offChannels"] = json!(effect.off_channels.iter().map(|channel| channel.id()).collect::<Vec<_>>());
    }
    if !effect.inputs.is_empty() {
        out["inputs"] = Value::Object(effect.inputs.iter().map(|(id, source)| (id.clone(), source_json(source))).collect());
    }
    let mask_tiles = || session.doc.pixels.masks.get(&effect.id).map_or(0, |image| image.allocated_count());
    let content_tiles = || session.doc.pixels.layers.iter().filter(|((id, _), _)| *id == effect.id).map(|(_, image)| image.allocated_count()).sum::<usize>();

    match &effect.kind {
        EffectKind::Generator(generator) => out["generator"] = generator_json(generator),
        EffectKind::Levels(levels) => {
            out["levels"] = json!([levels.in_low, levels.in_high, levels.gamma, levels.out_low, levels.out_high]);
            out["affects"] = levels.affects.map_or(json!("all"), |channel| json!(channel.id()));
            out["clamp"] = json!(levels.clamp);
            if content {
                out["rgb"] = Value::Object(
                    texturecraft_core::Levels::RGB_COMPONENTS.into_iter().zip(levels.rgb).map(|(name, curve)| (name.to_owned(), json!(curve))).collect(),
                );
            }
        }
        EffectKind::ColorSelection(selection) => {
            out["colors"] = json!(selection.colors);
            out["tolerance"] = json!(selection.tolerance);
            out["output"] = json!(selection.output);
            out["hardness"] = json!(selection.hardness);
            out["background"] = json!(selection.background.id());
            out["idMap"] = json!(selection.id_map);
        }
        EffectKind::Compare { op, value, tolerance, left, right, channel, hardness } => {
            out["compare"] = json!({
                "left": left.id(),
                "op": op.id(),
                "right": right.id(),
                "compareChannel": channel.id(),
                "value": value,
                "tolerance": tolerance,
                "hardness": hardness,
            });
        }
        EffectKind::Path(paths) => {
            out["paths"] = json!(
                paths.iter().map(|path| json!({ "points": path.points.len(), "uv": path.uv, "closed": path.closed, "fill": path.fill })).collect::<Vec<_>>()
            );
            out["tiles"] = json!(if content { content_tiles() } else { mask_tiles() });
        }
        EffectKind::Paint if content => out["tiles"] = json!(content_tiles()),
        EffectKind::Paint => out["tiles"] = json!(mask_tiles()),
        EffectKind::Fill { source, projection, sampling } => {
            out["source"] = source_json(source);
            placement_json(projection, sampling, &mut out);
        }
        EffectKind::Material(fill) => out["fill"] = fill_json(fill),
        EffectKind::Filter(filter) => {
            out["filter"] = json!(filter);
            match filter {
                Filter::Hsl { hue, saturation, lightness, .. } => out["hsl"] = json!([hue, saturation, lightness]),
                Filter::Blur { radius, .. } => out["radius"] = json!(radius),
                _ => {}
            }
        }
        EffectKind::Anchor => {
            let readers = session
                .doc
                .project
                .anchor_readers(effect.id)
                .into_iter()
                .map(|(layer, reader)| json!({ "layer": layer.0, "effect": reader.map(|reader| reader.0) }));
            out["references"] = Value::Array(readers.collect());
        }
    }
    out
}

/// A generator's settings: global adjustments, then its resolution, replaced inputs and curvature detail when it has them
fn generator_json(generator: &Generator) -> Value {
    let mut out = json!({ "type": format!("{:?}", generator.kind), "level": generator.level, "softness": generator.softness, "noise": generator.noise_amount, "offset": generator.offset, "invert": generator.invert, "blur": generator.global.blur, "balance": generator.global.balance, "contrast": generator.global.contrast });
    if !generator.resolution.is_default() {
        out["resolution"] =
            json!({ "mode": format!("{:?}", generator.resolution.mode), "custom": generator.resolution.custom, "factor": generator.resolution.factor });
    }
    if !generator.inputs.is_empty() {
        out["inputs"] = generator.inputs.iter().map(|(map, source)| (map.id().to_string(), source_json(source))).collect::<serde_json::Map<_, _>>().into();
    }
    if let Some(wear) = &generator.wear {
        out["wear"] = json!(wear);
    }
    if let Some(section) = &generator.section {
        out["section"] = json!(section);
    }
    if let Some(light) = &generator.light {
        out["light"] = json!(light);
    }
    if generator.on_earlier_model() && matches!(generator.kind, GeneratorKind::Position | GeneratorKind::Direction) {
        out["direction"] = json!(generator.direction);
    }
    if let Some(texture) = &generator.texture {
        out["texture"] = json!(texture);
    }
    if let Some(grunge) = &generator.grunge {
        out["grunge"] = source_json(grunge);
    }
    if let Some(micro) = &generator.micro {
        out["micro"] = json!(micro);
    }
    if let Some(controls) = &generator.controls {
        out["controls"] = json!(controls);
    }
    if let Some(detail) = &generator.detail {
        out["mode"] = json!(format!("{:?}", detail.mode));
        out["sizes"] = json!(detail.weights);
    }
    out
}

fn layer_json(s: &Session, l: &Layer, depth: usize) -> Value {
    let channels: serde_json::Map<String, Value> =
        l.channels.iter().map(|(c, b)| (c.id().to_string(), json!({ "mode": b.mode.label(), "opacity": b.opacity }))).collect();
    let mut v = json!({
        "id": l.id.0,
        "name": l.name,
        "kind": l.kind.name(),
        "visible": l.visible,
        "channels": channels,
        "colorTag": l.color_tag,
    });
    if let LayerKind::Fill(f) = &l.kind {
        v["fill"] = fill_json(f);
    }
    if let Some(src) = l.instance_source() {
        let source = s.doc.project.layers.get(&src);
        let set = s.doc.project.locate(src).map(|(ts, _, _)| ts);
        v["instanceOf"] = json!({ "layer": src.0, "name": source.map(|x| x.name.as_str()), "textureSet": set });
    }
    if l.height_mask.enabled {
        v["heightMask"] = json!({ "contrast": l.height_mask.contrast, "offset": l.height_mask.offset });
    }
    if let Some(parts) = &l.geometry_mask {
        v["geometryMask"] = json!(parts);
    }
    if matches!(l.kind, LayerKind::Paint) {
        // Sort the hash map entries for stable inspection output
        let mut painted: Vec<(&str, usize)> =
            s.doc.pixels.layers.iter().filter(|((id, _), _)| *id == l.id).map(|((_, c), img)| (c.id(), img.allocated_count())).collect();
        painted.sort_unstable();
        v["painted"] = json!(painted.iter().map(|(c, n)| json!({ "channel": c, "tiles": n })).collect::<Vec<_>>());
    }
    if let Some(m) = &l.mask {
        v["mask"] = json!({
            "enabled": m.enabled,
            "background": format!("{:?}", m.background).to_lowercase(),
            "effects": m.effects.iter().map(|e| effect_json(s, e, false)).collect::<Vec<_>>(),
        });
    }
    if !l.content_effects.is_empty() {
        v["contentEffects"] = json!(l.content_effects.iter().map(|e| effect_json(s, e, true)).collect::<Vec<_>>());
    }
    if let LayerKind::Group { contents, .. } = &l.kind
        && !contents.is_none()
    {
        v["contents"] = json!({ "scale": contents.scale, "rotation": contents.rotation });
    }
    if depth < texturecraft_core::project::MAX_DEPTH {
        let kids: Vec<Value> = l.children().iter().rev().filter_map(|c| s.doc.project.layers.get(c)).map(|c| layer_json(s, c, depth + 1)).collect();
        if l.is_group() {
            v["children"] = json!(kids);
        }
    }
    v
}

/// The layer stack of texture set `ts`, top → bottom (as displayed)
pub fn stack(s: &Session, ts: usize) -> Value {
    let Some(set) = s.doc.project.texture_sets.get(ts) else { return Value::Null };
    json!(set.stack.iter().rev().filter_map(|id| s.doc.project.layers.get(id)).map(|l| layer_json(s, l, 0)).collect::<Vec<_>>())
}

pub fn texture_sets(s: &Session) -> Value {
    json!((0..s.set_count()).map(|i| texture_set(s, i)).collect::<Vec<_>>())
}

/// One texture set, including UV tile layout and bake selection
pub fn texture_set(session: &Session, index: usize) -> Value {
    let Some(texture_set) = session.doc.project.texture_sets.get(index) else { return Value::Null };

    let grid = texture_set.tile_grid();
    let tiles: Vec<Value> = texture_set
        .uv_tiles
        .iter()
        .filter_map(|tile| {
            grid?.block(*tile).map(|(x, y)| {
                json!({"udim": tile, "block": [x, y], "resolution": texture_set.tile_resolution(*tile), "bakeEnabled": !texture_set.bake_excluded_tiles.contains(tile)})
            })
        })
        .collect();

    let out_of_date: std::collections::BTreeMap<_, Vec<_>> =
        session.out_of_date_maps(index).into_iter().map(|(map, changes)| (map.id(), changes.iter().map(|change| change.id()).collect())).collect();

    json!({
        "index": index,
        "name": texture_set.name,
        "originalName": session.original_set_name(index),
        "description": texture_set.description,
        "resolution": texture_set.resolution,
        "height": texture_set.height(),
        "size": texture_set.size(),
        "blockResolution": texture_set.block_resolution(),
        "uvTiles": texture_set.uv_tiles,
        "tiles": tiles,
        "channels": texture_set.formats().iter().map(|(channel, format)| json!({ "channel": channel.id(), "format": format.label(), "shaded": channel.is_shaded() })).collect::<Vec<_>>(),
        "layers": session.doc.project.walk(index).len(),
        "parts": crate::set_cmds::parts(session, index),
        "baked": crate::project_cmds::baked_json(session.doc.baked.get(&index)),
        "outOfDate": out_of_date,
        "autoRebake": texture_set.auto_rebake.map(texturecraft_core::BakedMap::id),
        "visible": texture_set.visible,
        "normalMixing": texture_set.normal_mixing.id(),
        "aoMixing": texture_set.ao_mixing.id(),
        "heightToNormal": texture_set.height_to_normal.id(),
        "uvPadding": texture_set.uv_padding.id(),
        "active": index == session.ts(),
    })
}

/// The whole session
pub fn session(session: &Session) -> Value {
    let memory = session.memory();
    let texture_set = session.ts();
    json!({
        "projectOpen": session.project_open,
        "project": session.doc.project.name,
        "mesh": {
            "source": session.doc.project.mesh, "triangles": session.mesh.triangle_count(), "vertices": session.mesh.vertex_count(),
            "materials": session.mesh.materials, "uvSets": session.source.uv_set_count(),
            "uvSetLimitReached": session.uv_set_limit_warning().is_some(),
            "omittedUvSets": session.omitted_uv_sets,
        },
        "path": session.path,
        "modified": session.modified,
        "textureSets": texture_sets(session),
        "bakeMeshes": crate::bake::meshes_json(session),
        "activeTextureSet": texture_set,
        "selectedLayer": session.selected_layer().map(|layer| layer.0),
        "selectedLayers": crate::layer_selection::ids_json(&session.selected_layers()),
        "target": match session.target { StackTarget::Content => json!("content"), StackTarget::Mask => json!("mask"), StackTarget::Effect(effect) => json!(effect.0) },
        "layers": stack(session, texture_set),
        "tool": { "tool": session.tool.tool.id(), "brush": crate::tool_cmds::brush_json(session) },
        "view": session.view.label(),
        "solo": session.solo.map(|solo| json!({ "layer": solo.layer.0, "ignoreMask": solo.ignore_mask })),
        "bakePreview": crate::bake_preview::preview_json(session),
        "camera": crate::view_cmds::camera_json(session),
        "display": session.doc.project.display,
        "swatches": session.doc.project.swatches,
        "history": { "undo": session.undo_label(), "redo": session.redo_label(), "depth": session.history_labels().len() },
        "memoryBytes": memory.total(),
        "geometryBytes": memory.geometry,
        "pendingTiles": session.pending_tiles(),
    })
}
