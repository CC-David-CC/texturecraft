//! Tool commands: pick a tool, set brush and material values, and paint scripted strokes (the
//! way agents and the CLI paint).

use serde::Deserialize;
use serde_json::{Value, json};
use texturecraft_core::Channel;
use texturecraft_geom::glam::Vec2;
use texturecraft_paint::{Alignment, BrushAlpha, MAX_RADIAL_COPIES, StampBlending, alphas};

use crate::brush_ranges::{MAX_BRUSH_SIZE, PERCENT};
use crate::commands::{CommandSpec, always, bad, boolp, channel_param, color_of, color_param, f32p, strp, vec3};
use crate::fill_hit_test::FillHitTest;
use crate::fill_mode::FillMode;
use crate::session::{CloneFrom, CloneSource, StackTarget, Tool};
use crate::{Result, Session, cmd};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!("tool.paint", "Paint", ["Tools"], Some("1"), "{}", always, |s, _| set_tool(s, Tool::Paint)),
        cmd!("tool.eraser", "Eraser", ["Tools"], Some("2"), "{}", always, |s, _| set_tool(s, Tool::Eraser)),
        cmd!("tool.projection", "Projection", ["Tools"], Some("3"), "{}", always, |s, _| set_tool(s, Tool::Projection)),
        cmd!("tool.polygonFill", "Polygon fill", ["Tools"], Some("4"), "{}", always, |s, _| set_tool(s, Tool::PolygonFill)),
        cmd!("tool.smudge", "Smudge", ["Tools"], Some("5"), "{}", always, |s, _| set_tool(s, Tool::Smudge)),
        cmd!("tool.clone", "Clone", ["Tools"], None, "{}", always, |s, _| set_tool(s, Tool::Clone)),
        cmd!("tool.clone.relative", "Clone with relative source", ["Tools"], Some("6"), "{}", always, |s, _| select_clone(s, true)),
        cmd!("tool.clone.absolute", "Clone with fixed source", ["Tools"], Some("Ctrl+6"), "{}", always, |s, _| select_clone(s, false)),
        cmd!("tool.colorPicker", "Material picker", ["Tools"], Some("P"), "{}", always, |s, _| set_tool(s, Tool::ColorPicker)),
        cmd!(
            "tool.geometryMask",
            "Geometry mask",
            ["Tools"],
            None,
            "{} — then tool.click toggles the selected layer on the mesh part under the point",
            always,
            |s, _| { set_tool(s, Tool::GeometryMask) }
        ),
        cmd!("tool.select", "Select tool", [], None, "{tool: paint|eraser|projection|polygonFill|smudge|clone|colorPicker|path}", always, select),
        cmd!(
            "tool.brush",
            "Brush settings",
            [],
            None,
            "{size?: 0..100, flow?: 0..100, opacity?: 0..100, stampBlending?: normal|lighten|add, spacing?: 1..1000, hardness?: 0..100, angle?, followPath?, alignment?: tangent|camera, lazy?, jitterSize?, jitterAngle?, jitterFlow?, jitterPosition?, alpha?: procedural name | {image: resource name} | {library: id (alpha.list)}, alphaSizeX?: 5..100 and alphaSizeY?: 5..100 (percent of the stamp the alpha fills), alphaRotation?: -360..360 degrees inside the stamp, alphaRoundness?: 0..100 (Round alpha only: 100 circle, 0 square), alphaContrast?: 1..8, alphaInvert?, alphaLibraryParams?: {control: number or null to reset} (see alpha.list), backfaceCulling?, angleFade?: [from, to] degrees 0..90 (culled faces fade out between them), screenSpace? (the size follows the view), stampDepth?: 0.05..4, symmetryOn? (the toolbar toggle; off keeps the settings), symmetryX?, symmetryY?, symmetryZ?, symmetryRadial?: 0..32 copies around symmetryAxis?: x|y|z (default y), symmetryOffset?: [x, y, z] (world units from the mesh center, where the mirror planes and radial axis cross), symmetryAngleSpan?: 0..360 degrees the radial copies spread over, minSize?, sizePressure? (default true: pen pressure shrinks the size towards minSize), smudgeStrength?: 0..100, cloneSource?: composite|layer (what the Clone tool copies), cloneAligned? (default true: the first stroke fixes the offset to the source for the following strokes; false: every stroke starts sampling at the source point)}",
            always,
            brush
        ),
        cmd!("alpha.list", "List brush alphas", [], None, "{} — procedural alphas and the built-in library", always, |_, _| Ok(json!({
            "procedural": BrushAlpha::ALL.map(BrushAlpha::label),
            "library": alphas::library().iter().map(|alpha| {
                let parameters: Vec<_> = alpha.options().iter().map(|option| json!({
                    "name": option.control.key(), "label": option.label, "min": option.minimum, "max": option.maximum,
                    "default": option.default, "integer": option.control.whole_number(),
                })).collect();
                json!({"id": alpha.id, "label": alpha.label, "category": alpha.category, "parameters": parameters})
            }).collect::<Vec<_>>(),
        }))),
        cmd!(
            "tool.material",
            "Tool material",
            [],
            None,
            "{channel, color?: ([r,g,b] linear or \"#rrggbb\" sRGB)|value?, enabled?, solo?: true (paint this channel only)} or {maskValue?: 0..1, maskImage?: image resource | null (paint its gray into masks; null = maskValue)} or {material: id or label of a simple material (see material.list, smart: false)} — the brush paints that material's pattern (colour, metallic, roughness, height…, fixed to the surface, its size following the brush size) in the channels that are on; no layer is added, smart materials are refused (add them with material.apply)",
            always,
            material
        ),
        cmd!(
            "tool.swapMaskValue",
            "Invert mask value",
            ["Tools"],
            Some("X"),
            "{} — mask value becomes 1 − value: switch the brush between adding to and removing from the mask",
            paints_mask,
            swap_mask_value
        ),
        cmd!(
            "tool.stencil",
            "Stencil",
            [],
            None,
            "{image?: resource name, center?: [x,y] NDC, scale?: 0.01..10, rotation?: degrees, tile?, opacity?, clear?: bool}",
            always,
            stencil
        ),
        cmd!(
            "tool.cloneSource",
            "Set clone source",
            [],
            None,
            "{x, y, viewport?: [w,h]} a point on the mesh, or {uv: [u,v]}, or {clear: true} — the Clone tool copies from here (V + click)",
            always,
            clone_source
        ),
        cmd!("tool.fillMode", "Polygon fill mode", [], None, "{mode: triangle|polygon|uvIsland|mesh}", always, fill_mode),
        cmd!(
            "tool.fillSelection",
            "Polygon fill selection",
            [],
            None,
            "{hitTest?: intersection|containedCenter (a box selects polygons it touches, or whose center it holds), visibleOnly?: bool (3D view boxes select only what the camera sees)}",
            always,
            fill_selection
        ),
        cmd!("tool.stroke", "Paint stroke", [], None, "{points: [[x,y],...] viewport pixels, viewport?: [w,h]} — paints with the current tool", always, stroke),
        cmd!(
            "tool.strokeUv",
            "Paint stroke in the 2D view",
            [],
            None,
            "{points: [[u,v],...] texture coordinates 0..1} — paints in UV space like the 2D view",
            always,
            stroke_uv
        ),
        cmd!(
            "tool.click",
            "Tool click",
            [],
            None,
            "{x, y, viewport?: [w,h]} — polygon fill / material picker / single dab; polygon fill also takes a box {x0, y0, x1, y1, viewport?}, a 2D view point {uv: [u,v]} or a 2D view box {uv0: [u,v], uv1: [u,v]}",
            always,
            click
        ),
        cmd!("tool.state", "Tool state", [], None, "{}", always, |s, _| Ok(serde_json::to_value(&s.tool).unwrap_or(Value::Null))),
    ]
}

pub(crate) fn set_tool(session: &mut Session, tool: Tool) -> Result<Value> {
    session.cancel_stroke();

    // A box fill under way keeps what it filled as one undo step
    session.end_polygon_fill_box();
    session.tool.tool = tool;
    session.revision = session.revision.wrapping_add(1);
    Ok(json!({ "tool": tool.id() }))
}

fn select_clone(session: &mut Session, aligned: bool) -> Result<Value> {
    set_clone_alignment(session, aligned);
    set_tool(session, Tool::Clone)
}

fn set_clone_alignment(session: &mut Session, aligned: bool) {
    if aligned != session.tool.clone_aligned {
        session.tool.clone_aligned = aligned;

        // A new mode starts without the offset of an earlier stroke
        if let Some(source) = session.tool.clone_source.as_mut() {
            source.offset = None;
        }
    }
}

fn select(s: &mut Session, p: &Value) -> Result<Value> {
    let name = strp(p, "tool").ok_or_else(|| bad("tool.select", "`tool` is required"))?;
    let t = Tool::parse(name).ok_or_else(|| bad("tool.select", format!("unknown tool `{name}`")))?;
    set_tool(s, t)
}

/// Brush values use the UI's 0–100 scales, so agents and the sliders speak the same numbers
fn brush(session: &mut Session, params: &Value) -> Result<Value> {
    if params.get("particles").is_some() {
        return Err(bad("tool.brush", "particle brush settings are no longer supported"));
    }

    let mut settings = session.tool.brush.clone();
    let percent = |key: &str| f32p(params, key).map(|value| value / PERCENT);

    if let Some(value) = percent("size") {
        settings.size = value * MAX_BRUSH_SIZE;
    }
    if let Some(value) = percent("minSize") {
        settings.min_size = value;
    }
    if let Some(value) = boolp(params, "sizePressure") {
        settings.size_pressure = value;
    }

    if let Some(value) = percent("flow") {
        settings.flow = value;
    }
    if let Some(value) = percent("opacity") {
        settings.opacity = value;
    }
    if let Some(value) = params.get("stampBlending") {
        settings.stamp_blending = StampBlending::deserialize(value).map_err(|_| bad("tool.brush", "`stampBlending` must be normal, lighten or add"))?;
    }
    if let Some(value) = percent("spacing") {
        settings.spacing = value;
    }
    if let Some(value) = percent("hardness") {
        settings.hardness = value;
    }

    if let Some(value) = f32p(params, "angle") {
        settings.angle = value;
    }
    if let Some(value) = boolp(params, "followPath") {
        settings.follow_path = value;
    }
    if let Some(alignment) = strp(params, "alignment") {
        settings.alignment = match alignment {
            "camera" => Alignment::Camera,
            "tangent" | "uv" => Alignment::Tangent,
            other => return Err(bad("tool.brush", format!("unknown alignment `{other}`"))),
        };
    }

    if let Some(value) = f32p(params, "lazy") {
        settings.lazy = value;
    }

    for (key, slot) in [("jitterSize", &mut settings.jitter_size), ("jitterAngle", &mut settings.jitter_angle), ("jitterFlow", &mut settings.jitter_flow)] {
        if let Some(value) = f32p(params, key) {
            *slot = value / PERCENT;
        }
    }
    if let Some(value) = f32p(params, "jitterPosition") {
        settings.jitter_position = value / PERCENT;
    }

    let selected_library = settings.alpha_library.clone();
    let alpha = params.get("alpha");
    if let Some(alpha_name) = strp(params, "alpha") {
        settings.alpha = BrushAlpha::parse(alpha_name).ok_or_else(|| bad("tool.brush", format!("unknown alpha `{alpha_name}`")))?;
        (settings.alpha_image, settings.alpha_library) = (None, None);
    } else if let Some(name) = alpha.and_then(|alpha| alpha.get("image")).and_then(Value::as_str) {
        if !session.images.contains_key(name) {
            return Err(bad("tool.brush", format!("no image resource `{name}` (import it first)")));
        }

        (settings.alpha_image, settings.alpha_library) = (Some(name.to_string()), None);
    } else if let Some(id) = alpha.and_then(|alpha| alpha.get("library")).and_then(Value::as_str) {
        let alpha = alphas::find(id).ok_or_else(|| bad("tool.brush", format!("unknown library alpha `{id}` (see alpha.list)")))?;

        (settings.alpha_image, settings.alpha_library) = (None, Some(alpha.id.clone()));
    }

    if settings.alpha_library != selected_library {
        settings.alpha_library_params.clear();
    }
    if let Some(changes) = params.get("alphaLibraryParams") {
        set_library_alpha_parameters(&mut settings, changes)?;
    }

    let alpha_params = &mut settings.alpha_params;
    for (key, slot) in [("alphaSizeX", &mut alpha_params.size_x), ("alphaSizeY", &mut alpha_params.size_y), ("alphaRoundness", &mut alpha_params.roundness)] {
        if let Some(value) = percent(key) {
            *slot = value;
        }
    }
    if let Some(value) = f32p(params, "alphaRotation") {
        alpha_params.rotation = value;
    }
    if let Some(value) = f32p(params, "alphaContrast") {
        alpha_params.contrast = value;
    }
    if let Some(value) = boolp(params, "alphaInvert") {
        alpha_params.invert = value;
    }

    if let Some(value) = boolp(params, "backfaceCulling") {
        settings.backface_culling = value;
    }
    if params.get("angleFade").is_some() {
        let [from, to] = pair(params, "angleFade").ok_or_else(|| bad("tool.brush", "`angleFade` must be [from, to] in degrees"))?;
        settings.angle_fade = (from, to);
    }
    if let Some(value) = f32p(params, "stampDepth") {
        settings.depth = value;
    }

    if let Some(value) = boolp(params, "symmetryOn") {
        settings.symmetry.enabled = value;
    }

    for (key, slot) in [("symmetryX", &mut settings.symmetry.x), ("symmetryY", &mut settings.symmetry.y), ("symmetryZ", &mut settings.symmetry.z)] {
        if let Some(value) = boolp(params, key) {
            *slot = value;
        }
    }

    if let Some(value) = f32p(params, "symmetryRadial") {
        settings.symmetry.radial = value.clamp(0.0, f32::from(MAX_RADIAL_COPIES)) as u8;
    }

    if let Some(axis) = strp(params, "symmetryAxis") {
        settings.symmetry.axis = match axis.to_ascii_lowercase().as_str() {
            "x" => 0,
            "y" => 1,
            "z" => 2,
            _ => return Err(bad("tool.brush", format!("unknown symmetry axis `{axis}` (x, y or z)"))),
        };
    }

    if let Some(value) = f32p(params, "symmetryAngleSpan") {
        settings.symmetry.angle_span = value;
    }

    if params.get("symmetryOffset").is_some() {
        settings.symmetry.offset = vec3(params, "symmetryOffset").ok_or_else(|| bad("tool.brush", "`symmetryOffset` must be [x, y, z]"))?.to_array();
    }

    if let Some(value) = boolp(params, "screenSpace") {
        settings.screen_space = value;
    }

    let clone_from = if let Some(value) = strp(params, "cloneSource") {
        match value {
            "composite" => CloneFrom::Composite,
            "layer" => CloneFrom::Layer,
            other => return Err(bad("tool.brush", format!("unknown clone source `{other}`: use composite or layer"))),
        }
    } else {
        session.tool.clone_from
    };

    let settings = settings.sanitized();
    if settings.alpha_library != selected_library {
        // Selecting a generator prepares its tip before the first stroke
        settings.library_alpha_image();
    }
    session.tool.brush = settings;
    session.tool.clone_from = clone_from;
    if let Some(aligned) = boolp(params, "cloneAligned") {
        set_clone_alignment(session, aligned);
    }
    if let Some(value) = f32p(params, "smudgeStrength") {
        session.tool.smudge_strength = (value / PERCENT).clamp(0.0, 1.0);
    }

    session.revision = session.revision.wrapping_add(1);
    Ok(brush_json(session))
}

fn set_library_alpha_parameters(settings: &mut texturecraft_paint::BrushSettings, changes: &Value) -> Result<()> {
    let alpha = settings
        .library_alpha()
        .filter(|_| settings.alpha_image.is_none())
        .ok_or_else(|| bad("tool.brush", "choose a library alpha before editing its generator parameters"))?;
    let options = changes.as_object().ok_or_else(|| bad("tool.brush", "`alphaLibraryParams` must be an object"))?;
    for (key, value) in options {
        let option = alpha
            .options()
            .iter()
            .find(|option| option.control.key() == key)
            .ok_or_else(|| bad("tool.brush", format!("{} does not expose an alpha parameter named `{key}`", alpha.label)))?;
        if value.is_null() {
            settings.alpha_library_params.remove(&option.control);
        } else {
            let value = value
                .as_f64()
                .filter(|value| value.is_finite() && value.abs() <= f32::MAX as f64)
                .ok_or_else(|| bad("tool.brush", format!("alpha parameter `{key}` must be a finite number")))?;
            settings.alpha_library_params.insert(option.control, value as f32);
        }
    }
    Ok(())
}

/// The brush settings `tool.brush` reports, on the UI's 0–100 scales
pub(crate) fn brush_json(session: &Session) -> Value {
    let settings = &session.tool.brush;
    json!({
        "size": settings.size / MAX_BRUSH_SIZE * PERCENT, "minSize": settings.min_size * PERCENT, "sizePressure": settings.size_pressure, "flow": settings.flow * PERCENT, "opacity": settings.opacity * PERCENT,
        "spacing": settings.spacing * PERCENT, "hardness": settings.hardness * PERCENT, "angle": settings.angle, "followPath": settings.follow_path,
        "stampBlending": settings.stamp_blending,
        "alignment": format!("{:?}", settings.alignment).to_lowercase(), "lazy": settings.lazy,
        "alpha": match (&settings.alpha_image, &settings.alpha_library) {
            (Some(name), _) => json!({ "image": name }),
            (None, Some(id)) => json!({ "library": id }),
            (None, None) => json!(settings.alpha.label()),
        },
        "alphaSizeX": settings.alpha_params.size_x * PERCENT, "alphaSizeY": settings.alpha_params.size_y * PERCENT,
        "alphaRotation": settings.alpha_params.rotation, "alphaLibraryParams": settings.alpha_library_params,
        "alphaRoundness": settings.alpha_params.roundness * PERCENT, "alphaContrast": settings.alpha_params.contrast, "alphaInvert": settings.alpha_params.invert,
        "backfaceCulling": settings.backface_culling, "angleFade": [settings.angle_fade.0, settings.angle_fade.1], "screenSpace": settings.screen_space,
        "stampDepth": settings.depth, "symmetry": [settings.symmetry.x, settings.symmetry.y, settings.symmetry.z],
        "radialSymmetry": { "copies": settings.symmetry.radial, "axis": (["x", "y", "z"].get(settings.symmetry.axis as usize)) },
        "symmetryOffset": settings.symmetry.offset, "symmetryOn": settings.symmetry.enabled, "symmetryAngleSpan": settings.symmetry.angle_span,
        "material": session.tool.material, "smudgeStrength": session.tool.smudge_strength * PERCENT,
        "cloneSource": if session.tool.clone_from == CloneFrom::Layer { "layer" } else { "composite" },
        "cloneAligned": session.tool.clone_aligned,
    })
}

fn material(s: &mut Session, p: &Value) -> Result<Value> {
    let channel = channel_param("tool.material", p, "channel")?;
    let color = color_param("tool.material", p, "color")?;
    let value = color_param("tool.material", p, "value")?;

    // Every param is checked before the tool changes, so a refused call changes nothing
    let mask_image = match p.get("maskImage") {
        Some(Value::Null) => Some(None),
        Some(name) => {
            let name = name.as_str().ok_or_else(|| bad("tool.material", "maskImage must be an image resource name or null"))?;

            // The brush reads the decoded image: a resource that is not one (an environment, a linked package) is refused
            if !s.images.contains_key(name) {
                return Err(bad("tool.material", format!("no image resource '{name}'")));
            }

            Some(Some(name.to_owned()))
        }
        None => None,
    };
    if let Some(id) = strp(p, "material") {
        let values = crate::materials::brush_values(id).ok_or_else(|| {
            bad("tool.material", format!("`{id}` is not a simple material (a brush paints plain values; add smart materials with material.apply)"))
        })?;

        // Reset omitted channels so values from the previous brush material do not persist
        // Normal maps remain flat
        for channel in Channel::ALL {
            if channel.kind() == texturecraft_core::ChannelKind::NormalMap {
                continue;
            }

            let value = values.iter().find(|(set, _)| *set == channel).map_or(channel.default_value(), |(_, value)| *value);
            s.tool.values.insert(channel, value);
        }
        s.tool.material = Some(crate::materials::find(id).map_or_else(|| id.to_string(), |m| m.id.to_string()));
    }
    if let Some(mask_value) = f32p(p, "maskValue") {
        s.tool.mask_value = mask_value.clamp(0.0, 1.0);
    }
    if let Some(mask_image) = mask_image {
        s.tool.mask_image = mask_image;
    }
    if let Some(channel) = channel {
        if let Some(picked) = color.or(value) {
            let picked =
                if channel == Channel::Height { picked.map(|component| component.clamp(-1.0, 1.0)) } else { picked.map(|component| component.clamp(0.0, 1.0)) };
            s.tool.values.insert(channel, picked);
            s.tool.enabled.insert(channel);
            s.tool.material = None;
        }
        match boolp(p, "enabled") {
            Some(true) => {
                s.tool.enabled.insert(channel);
            }
            Some(false) => {
                s.tool.enabled.remove(&channel);
            }
            None => {}
        }
        if boolp(p, "solo") == Some(true) {
            s.tool.enabled = std::iter::once(channel).collect();
        }
    }
    s.revision = s.revision.wrapping_add(1);
    Ok(json!({
        "material": s.tool.material,
        "values": s.tool.values.iter().map(|(channel, value)| (channel.id().to_string(), json!(value))).collect::<serde_json::Map<_, _>>(),
        "enabled": s.tool.enabled.iter().map(|channel| channel.id()).collect::<Vec<_>>(),
        "maskValue": s.tool.mask_value,
        "maskImage": s.tool.mask_image,
    }))
}

/// Whether strokes paint the selected layer's mask: the mask itself or one of its effects
fn paints_mask(session: &Session) -> std::result::Result<(), String> {
    session.selected_layer().ok_or("no layer selected")?;

    let project = &session.doc.project;
    let targets_mask = match session.target {
        StackTarget::Content => false,
        StackTarget::Mask => true,
        StackTarget::Effect(effect_id) => project
            .effect(effect_id)
            .and_then(|(owner, _)| project.layers.get(&owner))
            .is_some_and(|owner_layer| !owner_layer.content_effects.iter().any(|effect| effect.id == effect_id)),
    };

    if targets_mask { Ok(()) } else { Err("select a mask to paint on".into()) }
}

fn swap_mask_value(session: &mut Session, _: &Value) -> Result<Value> {
    session.tool.mask_value = 1.0 - session.tool.mask_value;
    session.revision = session.revision.wrapping_add(1);

    Ok(json!({ "maskValue": session.tool.mask_value }))
}

fn stencil(session: &mut Session, params: &Value) -> Result<Value> {
    if boolp(params, "clear") == Some(true) {
        if let Some(cleared) = session.tool.stencil.take() {
            session.tool.stencil_look = cleared.look();
        }
        return Ok(Value::Null);
    }

    if let Some(name) = strp(params, "image") {
        if !session.doc.resources.contains_key(name) {
            return Err(bad("tool.stencil", format!("no resource `{name}` (import it first)")));
        }

        let previous_stencil = session.tool.stencil.take();
        let mut stencil_state = crate::session::StencilState::with_look(name, session.tool.stencil_look);
        if let Some(previous_stencil) = previous_stencil {
            stencil_state = crate::session::StencilState { image: name.to_string(), ..previous_stencil };
        }
        session.tool.stencil = Some(stencil_state);
    }

    use crate::session::StencilLook;
    let stencil_state = session.tool.stencil.as_mut().ok_or_else(|| bad("tool.stencil", "no stencil: give `image`"))?;
    if let Some(center) = pair(params, "center").or_else(|| params.get("center").and_then(color_of).map(|color| [color[0], color[1]])) {
        stencil_state.center = center.map(|value| value.clamp(-StencilLook::MAX_CENTER_OFFSET, StencilLook::MAX_CENTER_OFFSET));
    }
    if let Some(scale) = f32p(params, "scale") {
        stencil_state.scale = scale.clamp(StencilLook::MIN_SCALE, StencilLook::MAX_SCALE);
    }
    if let Some(rotation) = f32p(params, "rotation") {
        stencil_state.rotation = rotation.rem_euclid(360.0);
    }
    if let Some(tile) = boolp(params, "tile") {
        stencil_state.tile = tile;
    }
    if let Some(opacity) = f32p(params, "opacity") {
        stencil_state.opacity = opacity.clamp(0.0, 1.0);
    }

    session.revision = session.revision.wrapping_add(1);
    Ok(serde_json::to_value(&session.tool.stencil).unwrap_or(Value::Null))
}

/// A `[a, b]` param of two finite numbers.
pub(crate) fn pair(params: &Value, key: &str) -> Option<[f32; 2]> {
    let [x, y] = params.get(key)?.as_array()?.as_slice() else { return None };
    let pair = [x.as_f64()? as f32, y.as_f64()? as f32];

    pair.iter().all(|component| component.is_finite()).then_some(pair)
}

fn clone_source(s: &mut Session, p: &Value) -> Result<Value> {
    if boolp(p, "clear") == Some(true) {
        s.tool.clone_source = None;
        return Ok(Value::Null);
    }

    let uv = match (pair(p, "uv"), f32p(p, "x"), f32p(p, "y")) {
        (Some(uv), _, _) => uv.map(|v| v.clamp(0.0, 1.0)),
        (None, Some(x), Some(y)) => {
            let hit = s.pick(Vec2::new(x, y), viewport_of(s, p)).ok_or_else(|| bad("tool.cloneSource", "nothing under that point"))?;
            if s.doc.project.texture_set(s.ts()).ok().map(|t| t.material) != Some(hit.material) {
                return Err(bad("tool.cloneSource", "that surface belongs to another texture set"));
            }

            [hit.uv.x, hit.uv.y]
        }
        _ => return Err(bad("tool.cloneSource", "give `uv: [u, v]` or `x` and `y`")),
    };
    s.tool.clone_source = Some(CloneSource { uv, offset: None });
    s.revision = s.revision.wrapping_add(1);
    Ok(serde_json::to_value(s.tool.clone_source).unwrap_or(Value::Null))
}

fn fill_mode(session: &mut Session, params: &Value) -> Result<Value> {
    session.tool.fill_mode = match strp(params, "mode").unwrap_or("triangle") {
        "triangle" => FillMode::Triangle,
        "polygon" => FillMode::Polygon,
        "uvIsland" | "island" => FillMode::UvIsland,
        "mesh" => FillMode::Mesh,
        other => return Err(bad("tool.fillMode", format!("unknown fill mode `{other}`"))),
    };

    Ok(Value::Null)
}

fn fill_selection(session: &mut Session, params: &Value) -> Result<Value> {
    match strp(params, "hitTest") {
        None => {}
        Some("intersection") => session.tool.fill_hit_test = FillHitTest::Intersection,
        Some("containedCenter") => session.tool.fill_hit_test = FillHitTest::ContainedCenter,
        Some(other) => return Err(bad("tool.fillSelection", format!("unknown hit-test `{other}` (intersection or containedCenter)"))),
    }
    if let Some(visible_only) = boolp(params, "visibleOnly") {
        session.tool.fill_visible_only = visible_only;
    }

    Ok(Value::Null)
}

pub(crate) fn viewport_of(s: &Session, p: &Value) -> Vec2 {
    match p.get("viewport").and_then(Value::as_array) {
        Some(a) if a.len() == 2 => {
            let w = a[0].as_f64().unwrap_or(0.0) as f32;
            let h = a[1].as_f64().unwrap_or(0.0) as f32;
            if w.is_finite() && h.is_finite() && w >= 16.0 && h >= 16.0 { Vec2::new(w.min(16384.0), h.min(16384.0)) } else { s.viewport }
        }
        _ => s.viewport,
    }
}

/// A `[[x, y], ...]` param of finite points, None when the key is absent.
pub(crate) fn points_param(command: &str, params: &Value, key: &str) -> Result<Option<Vec<Vec2>>> {
    let Some(value) = params.get(key) else { return Ok(None) };
    let entries = value.as_array().ok_or_else(|| bad(command, format!("`{key}` must be an array of [x, y]")))?;

    let points: Vec<Vec2> = entries
        .iter()
        .filter_map(|value| {
            let pair = value.as_array()?;
            let (x, y) = (pair.first()?.as_f64()? as f32, pair.get(1)?.as_f64()? as f32);
            (x.is_finite() && y.is_finite()).then_some(Vec2::new(x, y))
        })
        .collect();
    if points.is_empty() {
        return Err(bad(command, "no valid points"));
    }

    Ok(Some(points))
}

fn stroke(s: &mut Session, p: &Value) -> Result<Value> {
    let points = points_param("tool.stroke", p, "points")?.ok_or_else(|| bad("tool.stroke", "`points` must be an array of [x, y]"))?;
    let vp = viewport_of(s, p);
    let stamps = s.stroke_points(&points, vp)?;
    s.update();
    Ok(json!({ "stamps": stamps }))
}

fn click(session: &mut Session, params: &Value) -> Result<Value> {
    if session.tool.tool == Tool::PolygonFill
        && let Some(triangles) = polygon_fill_click(session, params)?
    {
        session.update();
        return Ok(json!({ "triangles": triangles }));
    }

    let (Some(x), Some(y)) = (f32p(params, "x"), f32p(params, "y")) else { return Err(bad("tool.click", "`x` and `y` are required")) };

    let point = Vec2::new(x, y);
    let viewport = viewport_of(session, params);
    let out = match session.tool.tool {
        Tool::PolygonFill => json!({ "triangles": session.polygon_fill(point, viewport)? }),
        Tool::ColorPicker => {
            let picked = session.color_pick(point, viewport)?;
            json!(picked.iter().map(|(channel, value)| (channel.id().to_string(), json!(value))).collect::<serde_json::Map<_, _>>())
        }
        Tool::GeometryMask => crate::instance_cmds::toggle_part_at(session, point, viewport)?,
        _ => json!({ "stamps": session.stroke_points(&[point], viewport)? }),
    };
    session.update();
    Ok(out)
}

/// The polygon fill forms of `tool.click` besides a plain `{x, y}` point: None for that point
fn polygon_fill_click(session: &mut Session, params: &Value) -> Result<Option<usize>> {
    let screen_box = (f32p(params, "x0"), f32p(params, "y0"), f32p(params, "x1"), f32p(params, "y1"));
    let given = |keys: &[&str]| keys.iter().any(|key| params.get(*key).is_some());
    let filled = match (pair(params, "uv0"), pair(params, "uv1"), pair(params, "uv"), screen_box) {
        (Some(corner), Some(opposite), ..) => session.polygon_fill_box_uv(corner.into(), opposite.into())?,
        _ if given(&["uv0", "uv1"]) => return Err(bad("tool.click", "a UV box needs `uv0` and `uv1` as [u, v]")),
        (_, _, Some(uv), _) => session.polygon_fill_uv(uv.into())?,
        _ if given(&["uv"]) => return Err(bad("tool.click", "a 2D view point needs `uv` as [u, v]")),
        (.., (Some(x0), Some(y0), Some(x1), Some(y1))) => session.polygon_fill_box(Vec2::new(x0, y0), Vec2::new(x1, y1), viewport_of(session, params))?,
        _ if given(&["x0", "y0", "x1", "y1"]) => return Err(bad("tool.click", "a screen box needs numbers `x0`, `y0`, `x1` and `y1`")),
        _ => return Ok(None),
    };

    Ok(Some(filled))
}

fn stroke_uv(s: &mut Session, p: &Value) -> Result<Value> {
    let points = points_param("tool.strokeUv", p, "points")?.ok_or_else(|| bad("tool.strokeUv", "`points` must be an array of [u, v]"))?;
    let tiles = s.stroke_uv_points(&points)?;
    s.update();
    Ok(json!({ "tiles": tiles }))
}
