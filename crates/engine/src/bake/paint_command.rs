use crate::commands::{CommandSpec, always, bad, boolp, f32p, strp, u64p};
use crate::{Result, Session, cmd};
use serde_json::Value;
use std::sync::Arc;
use texturecraft_bake::BakePaintMap;
use texturecraft_core::{BakePaintTarget, BakedMap};
use texturecraft_geom::glam::Vec2;

pub(super) fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!("bake.skew.set", "Set Skew Correction", [], None, "{ts?, value?: 0..1 | path: grayscale image}", always, |session, parameters| set(
            session,
            parameters,
            BakePaintTarget::Skew
        )),
        cmd!(
            "bake.skew.paint",
            "Paint Skew Correction",
            [],
            None,
            "{ts?, points: [[u,v],...], radius?: 0.03, value?: 1, hardness?: 0.5, strength?: 1, size?: 1024, continue?: false}",
            always,
            |session, parameters| paint(session, parameters, BakePaintTarget::Skew)
        ),
        cmd!("bake.skew.clear", "Remove Skew Correction", [], None, "{ts?}", always, |session, parameters| clear(session, parameters, BakePaintTarget::Skew)),
        cmd!(
            "bake.cage.paint",
            "Paint Cage",
            [],
            None,
            "{ts?, points: [[u,v],...], radius?: 0.03, value?: 1 (frontal distance multiplier, 0..1), hardness?: 0.5, strength?: 1, size?: 1024, continue?: false}",
            always,
            |session, parameters| paint(session, parameters, BakePaintTarget::Cage)
        ),
        cmd!("bake.cage.reset", "Reset Painted Cage", [], None, "{ts?}", always, |session, parameters| clear(session, parameters, BakePaintTarget::Cage)),
    ]
}

fn texture_set(session: &Session, parameters: &Value) -> Result<usize> {
    let index = match parameters.get("ts") {
        None => session.ts(),
        Some(value) => value.as_u64().and_then(|value| usize::try_from(value).ok()).ok_or_else(|| bad("bake.paint", "ts must be a texture set index"))?,
    };
    session.doc.project.texture_set(index)?;
    Ok(index)
}

fn number(parameters: &Value, name: &str, default: f32, minimum: f32, maximum: f32) -> Result<f32> {
    if parameters.get(name).is_none() {
        return Ok(default);
    }

    f32p(parameters, name)
        .filter(|value| (minimum..=maximum).contains(value))
        .ok_or_else(|| bad("bake.paint", format!("{name} must be in {minimum}..={maximum}")))
}

fn set(session: &mut Session, parameters: &Value, target: BakePaintTarget) -> Result<Value> {
    let texture_set = texture_set(session, parameters)?;
    let map = match strp(parameters, "path") {
        Some(path) => load_image(path)?,
        None => BakePaintMap::constant(number(parameters, "value", 1.0, 0.0, 1.0)?),
    };
    map.validate().map_err(|error| bad("bake.paint", error.to_string()))?;

    session.edit("Set Bake Paint Map", |session| {
        session.doc.bake_paint.insert((texture_set, target), Arc::new(map));
        Ok(())
    })?;
    session.note_bake_paint(texture_set, None);

    Ok(super::meshes_json(session))
}

fn clear(session: &mut Session, parameters: &Value, target: BakePaintTarget) -> Result<Value> {
    let texture_set = texture_set(session, parameters)?;
    if session.doc.bake_paint.contains_key(&(texture_set, target)) {
        session.edit("Clear Bake Paint Map", |session| {
            session.doc.bake_paint.remove(&(texture_set, target));
            Ok(())
        })?;
        session.note_bake_paint(texture_set, None);
    }

    Ok(super::meshes_json(session))
}

/// Brush radius in UV units: the default, and the smallest that still paints
const DEFAULT_RADIUS: f32 = 0.03;
const MIN_RADIUS: f32 = 0.00001;
/// Brush hardness when a call gives none: halfway between a soft and a hard edge
const DEFAULT_HARDNESS: f32 = 0.5;
/// Side of a new paint map in texels: the default, and the range a call may ask for
const DEFAULT_PAINT_SIZE_TEXELS: u64 = 1024;
const PAINT_SIZE_RANGE_TEXELS: std::ops::RangeInclusive<u64> = 16..=4096;

fn paint(session: &mut Session, parameters: &Value, target: BakePaintTarget) -> Result<Value> {
    let texture_set = texture_set(session, parameters)?;
    let points = parameters
        .get("points")
        .and_then(Value::as_array)
        .filter(|points| !points.is_empty())
        .ok_or_else(|| bad("bake.paint", "points must contain at least one UV coordinate"))?;

    let mut points = points
        .iter()
        .map(|point| {
            let coordinate = |index| point.get(index).and_then(Value::as_f64).map(|value| value as f32).filter(|value| value.is_finite());
            match (coordinate(0), coordinate(1)) {
                (Some(u), Some(v)) => Ok(Vec2::new(u, v)),
                _ => Err(bad("bake.paint", "each point must contain two finite UV coordinates")),
            }
        })
        .collect::<Result<Vec<_>>>()?;

    let value = number(parameters, "value", 1.0, 0.0, 1.0)?;
    let radius = number(parameters, "radius", DEFAULT_RADIUS, MIN_RADIUS, 1.0)?;
    let hardness = number(parameters, "hardness", DEFAULT_HARDNESS, 0.0, 1.0)?;
    let strength = number(parameters, "strength", 1.0, 0.0, 1.0)?;
    let size = match parameters.get("size") {
        None => DEFAULT_PAINT_SIZE_TEXELS,
        Some(_) => u64p(parameters, "size").ok_or_else(|| bad("bake.paint", "size must be an integer"))?,
    };
    if !PAINT_SIZE_RANGE_TEXELS.contains(&size) {
        return Err(bad("bake.paint", format!("size must be between {} and {}", PAINT_SIZE_RANGE_TEXELS.start(), PAINT_SIZE_RANGE_TEXELS.end())));
    }

    let default = match target {
        BakePaintTarget::Cage => 1.0,
        BakePaintTarget::Skew => 0.0,
    };
    let label = match target {
        BakePaintTarget::Cage => "Paint Cage",
        BakePaintTarget::Skew => "Paint Skew Correction",
    };

    let layout = session.doc.project.texture_set(texture_set)?.block_scales();
    let has_scaled_tiles = !layout.layout().2.is_empty();
    if has_scaled_tiles {
        for point in &mut points {
            *point = Vec2::from_array(layout.view_uv(point.to_array(), point.to_array()));
        }
    }

    session.edit_merging(label, boolp(parameters, "continue") == Some(true), |session| {
        // Default to the Normal map so skew edits show in the rebake
        let first_skew = target == BakePaintTarget::Skew && !session.doc.bake_paint.contains_key(&(texture_set, target));
        let set = session.doc.project.texture_set_mut(texture_set)?;
        if first_skew && set.auto_rebake.is_none() {
            set.auto_rebake = Some(BakedMap::Normal);
        }

        let map = session.doc.bake_paint.entry((texture_set, target)).or_insert_with(|| Arc::new(BakePaintMap::constant(default)));
        if map.values.len() == 1 {
            *map = Arc::new(map.resized(size as u32, size as u32).map_err(|error| bad("bake.paint", error.to_string()))?);
        }
        Arc::make_mut(map).paint_tiles(&points, radius, value, hardness, strength, &layout).map_err(|error| bad("bake.paint", error.to_string()))
    })?;

    let region = (!has_scaled_tiles).then(|| {
        // Bilinear sampling extends each dab's reach by one paint texel
        let paint_texel = session.doc.bake_paint.get(&(texture_set, target)).map_or(0.0, |map| 1.0 / map.width.min(map.height).max(1) as f32);
        let reach = Vec2::splat(radius + paint_texel);
        let (uv_min, uv_max) = points.iter().fold((Vec2::INFINITY, Vec2::NEG_INFINITY), |(min, max), point| (min.min(*point), max.max(*point)));
        (uv_min - reach, uv_max + reach)
    });
    session.note_bake_paint(texture_set, region);

    Ok(super::meshes_json(session))
}

#[cfg(not(target_arch = "wasm32"))]
fn load_image(path: &str) -> Result<BakePaintMap> {
    load_image_within(path, texturecraft_formats::configured_ram_budget())
}

/// The image at `path` as a paint map while the file and its decoded pixels fit in `budget` bytes
/// (Max RAM for file work), checked from the image header before any pixel is decoded
#[cfg(not(target_arch = "wasm32"))]
fn load_image_within(path: &str, budget: u64) -> Result<BakePaintMap> {
    let bytes = crate::resource_cmds::read_resource_file("bake.paint", std::path::Path::new(path), budget)?;
    crate::resource_cmds::check_decode_budget(path, &bytes, budget, size_of::<f32>() as u64)?;
    let image = texturecraft_formats::decode_image(&bytes).map_err(|error| bad("bake.paint", error.to_string()))?;
    drop(bytes);

    let mut values = Vec::new();
    values
        .try_reserve_exact(image.rgba.len())
        .map_err(|_| bad("bake.paint", format!("not enough memory for a {} x {} paint map", image.width, image.height)))?;
    values.extend(image.rgba.iter().map(|pixel| ((pixel[0] + pixel[1] + pixel[2]) / 3.0).clamp(0.0, 1.0)));

    Ok(BakePaintMap { width: image.width, height: image.height, values })
}

#[cfg(target_arch = "wasm32")]
fn load_image(_: &str) -> Result<BakePaintMap> {
    Err(bad("bake.paint", "file paths are unavailable in the browser"))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    #[test]
    fn a_paint_map_image_decodes_within_max_ram_for_file_work() {
        let png = texturecraft_formats::rgba16_resource(4, 4, &[u16::MAX; 16 * 4]).unwrap().0;
        let path = std::env::temp_dir().join(format!("texturecraft-paint-map-within-{}.png", std::process::id()));
        std::fs::write(&path, &png).unwrap();

        // RGBA16 samples coexist with float RGBA before the smaller gray map exists
        let fits = png.len() as u64 + 16 * (size_of::<[u16; 4]>() + size_of::<[f32; 4]>()) as u64;

        let refused = super::load_image_within(path.to_str().unwrap(), fits - 1);
        let loaded = super::load_image_within(path.to_str().unwrap(), fits);

        std::fs::remove_file(&path).unwrap();

        assert!(refused.is_err(), "16 texels do not fit in one byte less");
        assert_eq!(loaded.unwrap().values.len(), 16);
    }
}
