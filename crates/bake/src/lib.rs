//! Deterministic mesh-map baking with bounded batches and CPU fallback

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

mod bake_error;
mod bake_output;
mod bake_passes;
mod bake_request;
mod cage;
mod high_poly;
mod mesh_extent;
mod name_pair;
mod progress;
mod region_bake;
mod texel_box;

pub use bake_error::BakeError;
pub use bake_output::BakeOutput;
pub use bake_passes::BakePasses;
pub use bake_request::BakeRequest;
pub use cage::{CageShell, HighPolyReach, RayStart, VertexReach};
pub use high_poly::HighPoly;
pub(crate) use mesh_extent::MeshExtent;
pub use mesh_extent::mesh_scale;
pub use name_pair::NamePair;
pub use progress::Progress;
pub use region_bake::{RegionBake, region_keeps_pixels};
pub use texel_box::TexelBox;

mod map;
mod skew;
#[cfg(test)]
mod tests;
pub mod tracing;

use std::collections::BTreeMap;
use std::sync::atomic::Ordering::Relaxed;

use rayon::prelude::*;
use texturecraft_core::{BakedMap, CurvatureMethod};
use texturecraft_geom::glam::{Vec2, Vec3};
use texturecraft_geom::{MAX_NUMBERED_TRIANGLES, Mesh, NO_TRI, Surface, UvGBuffer};
use texturecraft_texel::DilationMap;
use texturecraft_texel::dilate::DilationError;

mod bake_paint_map;
use crate::tracing::{RayScene, Tracer};
pub use bake_paint_map::BakePaintMap;

pub const MAX_RAYS: u32 = 4096;
// Bound each supersampled G-buffer to roughly 200 MB
const STRIP_TEXELS: usize = 1 << 24;
const BATCH: usize = 1 << 18;
// Curvature batches stay small so progress and cancellation remain responsive
const CURVATURE_BATCH: usize = 1 << 15;
/// Smallest mesh extent the maps are normalized by, so a flat mesh never divides by zero
const MIN_MESH_EXTENT: f32 = 1e-6;

fn validate_settings(request: &BakeRequest) -> Result<(), BakeError> {
    let settings = request.settings;
    let invalid = |message: String| Err(BakeError::Invalid(message));
    let (resolution, resolution_height) = settings.common.output_size();

    let (columns, rows) = request.tiles;
    if columns == 0 || rows == 0 {
        return invalid(format!("{columns} × {rows} UV tiles hold no texels"));
    }

    // The whole map must be addressable; whether it fits in memory shows when its buffers are allocated
    let width = u64::from(resolution) * u64::from(columns);
    let height = u64::from(resolution_height) * u64::from(rows);
    if u32::try_from(width).is_err() || u32::try_from(height).is_err() {
        return invalid(format!("{columns} × {rows} UV tiles at {resolution} make a map wider than its size can record"));
    }

    let samples_per_axis = settings.common.antialiasing.samples_per_axis();
    let sample_limit = u64::from(u32::MAX);
    if width * u64::from(samples_per_axis) > sample_limit || height * u64::from(samples_per_axis) > sample_limit {
        return invalid(format!("{columns} × {rows} UV tiles at {resolution} with {samples_per_axis}× supersampling make a map too large to sample"));
    }

    // Strips constrain sample height but sample indices still span the whole atlas
    texel_count(width, height, (samples_per_axis * samples_per_axis) as usize)?;

    for (map, ray_settings) in [
        (BakedMap::AmbientOcclusion, &settings.maps.ao.parameters.rays),
        (BakedMap::Thickness, &settings.maps.thickness.parameters.rays),
        (BakedMap::BentNormal, &settings.maps.bent_normal.parameters.rays),
    ] {
        if !settings.maps.is_enabled(map) {
            continue;
        }

        if ray_settings.rays == 0 || ray_settings.rays > MAX_RAYS {
            return invalid(format!("{} ray count {} is not in 1..={MAX_RAYS}", map.id(), ray_settings.rays));
        }

        if !(ray_settings.max_distance.is_finite() && ray_settings.max_distance > 0.0) {
            return invalid(format!("{} max distance {} must be positive", map.id(), ray_settings.max_distance));
        }

        if !(ray_settings.min_distance.is_finite() && ray_settings.min_distance >= 0.0 && ray_settings.min_distance <= ray_settings.max_distance) {
            return invalid(format!("{} minimum distance must be finite and between zero and its maximum distance", map.id()));
        }

        if !ray_settings.spread.is_finite() || !(0.0..=180.0).contains(&ray_settings.spread) {
            return invalid(format!("{} spread angle is not finite", map.id()));
        }
    }

    if !(settings.cage.max_frontal.is_finite() && settings.cage.max_frontal >= 0.0 && settings.cage.max_rear.is_finite() && settings.cage.max_rear >= 0.0) {
        return invalid(format!("frontal/rear distances {}/{} must be finite and ≥ 0", settings.cage.max_frontal, settings.cage.max_rear));
    }

    let curvature = settings.maps.curvature.parameters;
    if settings.maps.curvature.is_enabled {
        if curvature.mesh.rays == 0 || curvature.mesh.rays > MAX_RAYS || !curvature.mesh.sampling_radius.is_finite() || curvature.mesh.sampling_radius <= 0.0 {
            return invalid("curvature requires a positive finite radius and a supported ray count".into());
        }

        if !curvature.mesh.value_min.is_finite()
            || !curvature.mesh.value_max.is_finite()
            || (!curvature.mesh.auto_tonemapping && curvature.mesh.value_min >= curvature.mesh.value_max)
        {
            return invalid("curvature bounds must be finite, with minimum below maximum".into());
        }
    }
    for (name, value) in [
        ("edge distance", settings.skew.edge_distance),
        ("edge contrast", settings.skew.edge_contrast),
        ("curvature details", curvature.normal_map.details),
        ("seam intensity", curvature.normal_map.seams_intensity),
    ] {
        if !value.is_finite() || !(0.0..=1.0).contains(&value) {
            return invalid(format!("{name} must be finite and in 0..=1"));
        }
    }
    if settings.maps.height.is_enabled
        && (!settings.maps.height.parameters.scaling_divisor.is_finite() || settings.maps.height.parameters.scaling_divisor <= 0.0)
    {
        return invalid("height scaling divisor must be finite and positive".into());
    }

    if !settings.maps.ao.parameters.ground_plane.offset.is_finite() || settings.maps.ao.parameters.ground_plane.offset < 0.0 {
        return invalid("ground plane offset must be finite and nonnegative".into());
    }

    Ok(())
}

fn validate_geometry(request: &BakeRequest) -> Result<(), BakeError> {
    let invalid = |message: String| Err(BakeError::Invalid(message));
    request.mesh.validate_with_limit(MAX_NUMBERED_TRIANGLES).map_err(|e| BakeError::Invalid(e.to_string()))?;
    if request.material >= request.mesh.materials.len().max(1) {
        return invalid(format!("material {} out of range ({} materials)", request.material, request.mesh.materials.len()));
    }

    if let Some(high) = &request.high {
        high.mesh.validate_with_limit(MAX_NUMBERED_TRIANGLES).map_err(|e| BakeError::Invalid(format!("high poly: {e}")))?;
    }

    if let Some(map) = request.cage_paint {
        map.validate()?;
    }
    if let Some(cage) = request.cage {
        cage.validate_with_limit(MAX_NUMBERED_TRIANGLES).map_err(|e| BakeError::Invalid(format!("cage: {e}")))?;
        if cage.indices.len() != request.mesh.indices.len() {
            return invalid(format!("the cage has {} triangles, the low poly {}", cage.triangle_count(), request.mesh.triangle_count()));
        }
    }

    Ok(())
}

/// Values in a `width` × `height` map of `components` per texel, an error when the count does not fit in memory addresses
fn texel_count(width: u64, height: u64, components: usize) -> Result<usize, BakeError> {
    width
        .checked_mul(height)
        .and_then(|texels| texels.checked_mul(components as u64))
        .and_then(|count| usize::try_from(count).ok())
        .ok_or_else(|| BakeError::OutOfMemory(format!("Not enough memory for a {width} x {height} map")))
}

/// A `width` × `height` map of `components` values per texel filled with `value`; running out of memory is an error, not an abort
pub fn texel_buffer<T: Clone>(width: u32, height: u32, components: usize, value: T) -> Result<Vec<T>, BakeError> {
    let count = texel_count(u64::from(width), u64::from(height), components)?;
    let mut values = Vec::new();
    values.try_reserve_exact(count).map_err(|_| BakeError::OutOfMemory(format!("Not enough memory for a {width} x {height} map")))?;
    values.resize(count, value);

    Ok(values)
}

pub fn bake(request: &BakeRequest, progress: &Progress) -> Result<BakeOutput, BakeError> {
    bake_tiles(request, progress, &[], None)
}

/// Retry on the CPU if the supplied tracer fails
pub fn bake_on(request: &BakeRequest, progress: &Progress, tracer: &dyn Tracer) -> Result<BakeOutput, BakeError> {
    bake_tiles(request, progress, &[], Some(tracer))
}

/// Excluded atlas blocks produce no samples; their geometry still participates in ray tracing
pub fn bake_tiles(request: &BakeRequest, progress: &Progress, excluded_tiles: &[(u32, u32)], tracer: Option<&dyn Tracer>) -> Result<BakeOutput, BakeError> {
    bake_tiles_in(request, progress, excluded_tiles, None, tracer)
}

/// [`bake_tiles`] sampling only `region`'s texels and padding a whole map; equal to a whole bake for [`region_keeps_pixels`] maps
pub fn bake_tiles_in(
    request: &BakeRequest,
    progress: &Progress,
    excluded_tiles: &[(u32, u32)],
    region: Option<RegionBake>,
    tracer: Option<&dyn Tracer>,
) -> Result<BakeOutput, BakeError> {
    BakePasses::new(*request).run(request.settings, progress, excluded_tiles, region, tracer, STRIP_TEXELS)
}

type OutRow<'a> = Vec<&'a mut [f32]>;

#[cfg(test)]
fn bake_in_strips(
    request: &BakeRequest,
    progress: &Progress,
    strip_texels: usize,
    tracer: &dyn Tracer,
    excluded_tiles: &[(u32, u32)],
    region: Option<RegionBake>,
) -> Result<BakeOutput, BakeError> {
    BakePasses::new(*request).run(request.settings, progress, excluded_tiles, region, Some(tracer), strip_texels)
}

fn bake_prepared(
    request: &BakeRequest,
    context: &map::BakeContext,
    progress: &Progress,
    window: bake_passes::BakeWindow,
    scene: &mut dyn RayScene,
    tracer_name: String,
) -> Result<BakeOutput, BakeError> {
    let bake_passes::BakeWindow { excluded_tiles, region, strip_texels } = window;
    if progress.cancel.load(Relaxed) {
        return Err(BakeError::Cancelled);
    }

    let settings = request.settings;
    let (tile_width, tile_height) = settings.common.output_size();
    let tile_size = (tile_width as usize, tile_height as usize);
    let samples_per_axis = settings.common.antialiasing.samples_per_axis() as usize;
    let (width, height) = (tile_size.0 * request.tiles.0 as usize, tile_size.1 * request.tiles.1 as usize);
    progress.done.store(0, Relaxed);

    // Normal-map curvature needs a world normal bake even when that output is disabled
    let from_normal = settings.maps.curvature.parameters.method == CurvatureMethod::NormalMap && settings.maps.is_enabled(BakedMap::Curvature);
    let mut maps: Vec<BakedMap> = settings.maps.enabled().collect();
    if from_normal && !maps.contains(&BakedMap::WorldNormal) {
        maps.push(BakedMap::WorldNormal);
    }

    let mut buffers = maps.iter().map(|map| texel_buffer(width as u32, height as u32, map.components(), 0.0f32)).collect::<Result<Vec<_>, _>>()?;
    let mut covered = texel_buffer(width as u32, height as u32, 1, false)?;
    let mut padding_map = None;
    let total_rows = height.max(1) as u64;
    let mut rows_done = 0u64;
    let strip_error = || BakeError::Invalid("strip output out of range".into());

    let (sample_width, sample_height) = (width * samples_per_axis, height * samples_per_axis);
    let rows_per_strip = (strip_texels / (sample_width * samples_per_axis)).max(1).min(height);
    let batch = if context.traces_curvature() { CURVATURE_BATCH } else { BATCH };
    let rows_per_batch = (batch / (sample_width * samples_per_axis)).max(1);
    let mut strip_mesh = Mesh { indices: request.mesh.indices.clone(), submeshes: request.mesh.submeshes.clone(), ..Mesh::default() };
    let mut strip_start = 0;
    while strip_start < height {
        // Dividing by a power of two does not round, so every strip height sees a UV edge at the same place
        let rows = 1 << rows_per_strip.min(height - strip_start).ilog2();
        let (sample_start_y, strip_sample_height) = (strip_start * samples_per_axis, rows * samples_per_axis);
        strip_mesh.uvs.clear();
        strip_mesh
            .uvs
            .extend(request.mesh.uvs.iter().map(|uv| Vec2::new(uv.x, (uv.y * sample_height as f32 - sample_start_y as f32) / strip_sample_height as f32)));
        let mut gbuffer = map::uv_gbuffer(&strip_mesh, request.material, (sample_width, strip_sample_height))?;
        for &(column, row) in excluded_tiles {
            let start_x = column as usize * tile_size.0 * samples_per_axis;
            let start_y = row as usize * tile_size.1 * samples_per_axis;
            let end_y = (start_y + tile_size.1 * samples_per_axis).min(sample_start_y + strip_sample_height);
            for sample_y in start_y.max(sample_start_y)..end_y {
                let first = (sample_y - sample_start_y) * sample_width + start_x;
                gbuffer.tri.get_mut(first..first + tile_size.0 * samples_per_axis).ok_or_else(strip_error)?.fill(NO_TRI);
            }
        }

        let coverage_rows = covered.get_mut(strip_start * width..(strip_start + rows) * width).ok_or_else(strip_error)?;
        if samples_per_axis == 1 {
            for (pixel, &triangle) in coverage_rows.iter_mut().zip(&gbuffer.tri) {
                *pixel = triangle != NO_TRI;
            }
        } else {
            coverage_rows.par_chunks_mut(width).enumerate().for_each(|(row_index, row)| {
                for (x, covered_pixel) in row.iter_mut().enumerate() {
                    *covered_pixel = (0..samples_per_axis * samples_per_axis).any(|sample_index| {
                        gbuffer
                            .tri
                            .get(
                                (row_index * samples_per_axis + sample_index / samples_per_axis) * sample_width
                                    + x * samples_per_axis
                                    + sample_index % samples_per_axis,
                            )
                            .is_some_and(|triangle_index| *triangle_index != NO_TRI)
                    });
                }
            });
        }

        // Coverage stays the whole map's, so padding matches a whole bake; only the region is sampled
        if let Some(region) = region {
            for (row_index, row) in gbuffer.tri.chunks_mut(sample_width).enumerate() {
                let y = (sample_start_y + row_index) / samples_per_axis;
                for outside in region.texels.outside_row(y, samples_per_axis, row.len()) {
                    row.get_mut(outside).unwrap_or_default().fill(NO_TRI);
                }
            }
        }

        let mut output_rows: Vec<OutRow> = (0..rows).map(|_| Vec::with_capacity(maps.len())).collect();
        for (map, data) in maps.iter().zip(buffers.iter_mut()) {
            let component_count = map.components();
            let strip = data.get_mut(strip_start * width * component_count..(strip_start + rows) * width * component_count).ok_or_else(strip_error)?;
            for (row, chunk) in output_rows.iter_mut().zip(strip.chunks_mut(width * component_count)) {
                row.push(chunk);
            }
        }

        let mut bake_strip = || {
            for (batch_index, batch) in output_rows.chunks_mut(rows_per_batch).enumerate() {
                if progress.cancel.load(Relaxed) {
                    return Err(BakeError::Cancelled);
                }

                // Global sample indices keep noise unchanged across strip and batch sizes
                bake_rows(
                    context,
                    &maps,
                    request.mesh,
                    &gbuffer,
                    scene,
                    batch,
                    batch_index * rows_per_batch,
                    (width, samples_per_axis, sample_start_y * sample_width),
                )?;
                rows_done += batch.len() as u64;
                progress.done.store((rows_done.saturating_mul(u64::from(Progress::DONE)) / total_rows).min(u64::from(Progress::DONE)) as u32, Relaxed);
            }
            Ok(())
        };

        if strip_start + rows < height || (settings.common.dilation == 0 && !settings.common.apply_diffusion) {
            bake_strip()?;
        } else {
            let padding = || {
                DilationMap::try_in_rectangular_blocks(&covered, width as u32, height as u32, Some(settings.common.dilation), (tile_width, tile_height))
                    .map_err(|error| match error {
                        DilationError::TooManyTexels { .. } => BakeError::OutOfMemory(format!("A {width} x {height} map is too large to pad")),
                        DilationError::OutOfMemory(_) => BakeError::OutOfMemory(format!("Not enough memory to pad a {width} x {height} map")),
                    })
            };
            let (padding, baked) = rayon::join(padding, bake_strip);
            baked?;
            padding_map = Some(padding?);
        }
        strip_start += rows;
    }

    if let Some(region) = region {
        for (map, pixels) in maps.iter().zip(buffers.iter_mut()) {
            let previous = region.previous.get(map).filter(|previous| previous.len() == pixels.len());
            let previous = previous.ok_or_else(|| BakeError::Invalid(format!("no whole {} map of this size to bake a region of", map.id())))?;
            let components = map.components();
            let row_len = (width * components).max(1);
            for (y, (row, kept)) in pixels.chunks_exact_mut(row_len).zip(previous.chunks_exact(row_len)).enumerate() {
                for outside in region.texels.outside_row(y, components, row_len) {
                    if let (Some(row), Some(kept)) = (row.get_mut(outside.clone()), kept.get(outside)) {
                        row.copy_from_slice(kept);
                    }
                }
            }
        }
    }

    let mut output: BTreeMap<BakedMap, Vec<f32>> = maps.into_iter().zip(buffers).collect();
    if from_normal && let Some(world_normal) = output.remove(&BakedMap::WorldNormal) {
        if let Some(curvature_pixels) = output.get_mut(&BakedMap::Curvature) {
            let parameters = settings.maps.curvature.parameters.normal_map;
            let grid = map::TexelGrid { covered: &covered, size: (width, height), tile_size };
            map::curvature_from_normal(&world_normal, request.mesh, request.material, &grid, parameters, curvature_pixels)?;
            if parameters.enable_seams {
                map::fix_seams(request.mesh, request.material, &covered, (width, height), parameters.seams_intensity, curvature_pixels);
            }
        }

        if settings.maps.is_enabled(BakedMap::WorldNormal) {
            output.insert(BakedMap::WorldNormal, world_normal);
        }
    }

    let (bounds_min, bounds_max) = request.mesh.bounds();
    map::normalize(&mut output, &covered, width, tile_size, settings, (bounds_max - bounds_min).max_element().max(MIN_MESH_EXTENT));

    if let Some(padding_map) = padding_map {
        for (map, data) in output.iter_mut() {
            padding_map.apply(data, map.components());
            if settings.common.apply_diffusion {
                map::diffuse(data, map.components(), &padding_map, tile_size);
            }
        }
    }

    if progress.cancel.load(Relaxed) {
        return Err(BakeError::Cancelled);
    }

    progress.done.store(Progress::DONE, Relaxed);

    Ok(BakeOutput { resolution: width as u32, height: height as u32, maps: output, tracer: tracer_name })
}

#[allow(clippy::too_many_arguments)]
fn bake_rows(
    context: &map::BakeContext,
    maps: &[BakedMap],
    mesh: &Mesh,
    gbuffer: &UvGBuffer,
    scene: &mut dyn RayScene,
    rows: &mut [OutRow],
    first_row: usize,
    (width, samples_per_axis, first_sample_seed): (usize, usize, usize),
) -> Result<(), BakeError> {
    let sample_width = width * samples_per_axis;
    let samples_by_row: Vec<Vec<map::Sample>> = (first_row..first_row + rows.len())
        .into_par_iter()
        .map(|row| {
            let subsamples = (0..width).flat_map(|x| {
                (0..samples_per_axis * samples_per_axis).map(move |sample_index| {
                    (x, (row * samples_per_axis + sample_index / samples_per_axis) * sample_width + x * samples_per_axis + sample_index % samples_per_axis)
                })
            });
            subsamples
                .filter_map(|(x, sample_index)| {
                    Some(map::Sample {
                        x,
                        surface: gbuffer.surface(mesh, sample_index)?,
                        bary: *gbuffer.bary.get(sample_index)?,
                        seed: (first_sample_seed + sample_index) as u64,
                    })
                })
                .collect()
        })
        .collect();

    let row_offsets: Vec<usize> = samples_by_row
        .iter()
        .scan(0, |sample_count, row| {
            *sample_count += row.len();
            Some(*sample_count - row.len())
        })
        .collect();
    let samples = || samples_by_row.par_iter().flat_map_iter(|row| row.iter());

    let transfers = match context.has_high() {
        true => {
            let (rays, frontal_distances): (Vec<tracing::Ray>, Vec<f32>) = samples().map(|sample| context.transfer_ray(&sample.surface, sample.bary)).unzip();
            let hits = scene.closest(1, &rays, context.ignore_transfer_backface())?;
            hits.into_par_iter().zip(&rays).zip(frontal_distances).map(|((hit, ray), front)| context.transfer(hit, front, ray.max_distance)).collect()
        }
        false => Vec::new(),
    };
    let transfer = |sample_index: usize| transfers.get(sample_index).and_then(Option::as_ref);

    let curvature = match context.traces_curvature() {
        true => {
            let items: Vec<(&Surface, Option<&map::Transfer>)> = samples_by_row
                .iter()
                .zip(&row_offsets)
                .flat_map(|(row, &first)| row.iter().zip(first..))
                .map(|(sample, sample_index)| (&sample.surface, transfer(sample_index)))
                .collect();
            context.trace_curvature(scene, &items)?
        }
        false => Vec::new(),
    };

    let queries: Vec<tracing::Query> = match context.ao.is_some() || context.bent.is_some() || context.thickness.is_some() {
        true => samples_by_row
            .par_iter()
            .zip(&row_offsets)
            .flat_map_iter(|(row, &first)| row.iter().zip(first..))
            .map(|(sample, sample_index)| context.query(transfer(sample_index), &sample.surface, sample.seed))
            .collect(),
        false => Vec::new(),
    };

    // Share occlusion results when the bent-normal ray settings match
    let separate_bent_pass = context.bent.filter(|_| context.bent != context.ao);
    let passes: Vec<tracing::Hemisphere> = [context.ao, separate_bent_pass, context.thickness].into_iter().flatten().collect();
    let mut results = scene.hemispheres(&passes, &queries)?.into_iter();
    let mut next = |enabled: bool| if enabled { results.next().unwrap_or_default() } else { Vec::new() };
    let (occlusion_results, separate_bent_results, thickness) =
        (next(context.ao.is_some()), next(separate_bent_pass.is_some()), next(context.thickness.is_some()));
    let bent_results = if separate_bent_pass.is_some() { &separate_bent_results } else { &occlusion_results };

    rows.par_iter_mut().zip(&samples_by_row).zip(&row_offsets).for_each(|((row, samples), &first)| {
        let mut sample_values = [[0.0f32; 3]; BakedMap::ALL.len()];
        let mut row_sample_index = 0;
        for x in 0..width {
            let mut accumulated = [[0.0f32; 3]; BakedMap::ALL.len()];
            let mut sample_count = 0u32;
            while let Some(sample) = samples.get(row_sample_index).filter(|sample| sample.x == x) {
                let sample_index = first + row_sample_index;
                let traced = map::Traced {
                    ao: occlusion_results.get(sample_index).map_or(1.0, |value| value[0]),
                    bent: bent_results.get(sample_index).map(|value| Vec3::new(value[1], value[2], value[3])),
                    thickness: thickness.get(sample_index).map_or(1.0, |value| value[0]),
                    curvature: curvature.get(sample_index).copied().unwrap_or(0.5),
                };
                context.evaluate(maps, &sample.surface, sample.bary, transfer(sample_index), &traced, &mut sample_values);
                for (sum, value) in accumulated.iter_mut().zip(&sample_values) {
                    sum.iter_mut().zip(value).for_each(|(sum, value)| *sum += value);
                }
                sample_count += 1;
                row_sample_index += 1;
            }

            for ((map, destination), sum) in maps.iter().zip(row.iter_mut()).zip(&accumulated) {
                let component_count = map.components();
                let mean = sum.map(|sum| sum / sample_count.max(1) as f32);
                let value = if sample_count == 0 || mean.iter().any(|value| !value.is_finite()) { map.neutral() } else { mean };
                if let Some(pixel) = destination.get_mut(x * component_count..(x + 1) * component_count) {
                    pixel.iter_mut().zip(value).for_each(|(component, value)| *component = value);
                }
            }
        }
    });
    Ok(())
}
