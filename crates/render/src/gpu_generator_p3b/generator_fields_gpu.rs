//! Builds the whole-map generator fields on the GPU (P3b, `gpu_generator_p3b.rs`): the passes
//! of shaders/generator_p3b.wgsl, one array layer per field, kept while the program reads the
//! same fields of the same mesh, coverage and bake.

use std::collections::BTreeMap;
use std::sync::{Arc, Weak};

use texturecraft_compose::field_recipe as recipe;
use texturecraft_core::{BorderDistanceParameters, DrippingRustParameters, KindControls, UvCheckerParameters};
use texturecraft_geom::{Mesh, TrianglePartition, UvGBuffer};
use texturecraft_texel::linear_to_srgb;

use super::field_plan::FieldPlan;
use super::field_request::FieldRequest;
use super::params::FieldParams;
use crate::gpu_composite::udim::UdimLayout;
#[path = "generator_fields_gpu/kernels.rs"]
mod kernels;
#[path = "generator_fields_gpu/pass.rs"]
mod pass;

use kernels::Kernels;
use pass::{Pass, block_radii, box_workgroups};

const WORKGROUP: u32 = 8;
/// Rows per lower bound in the wide distance search, shared with the shader
const DISTANCE_BAND_ROWS: u32 = 32;
const LINE_WORKGROUP: u32 = 64;
/// Texels one box-pass invocation writes along its line (BOX_CHUNK in generator_p3b.wgsl)
const BOX_CHUNK: u32 = 64;
/// Texels the distance search goes past the farthest reach a request reads, and the farthest it searches at all
const DISTANCE_REACH_MARGIN: f32 = 2.0;
const MAX_DISTANCE_REACH: f32 = 65536.0;
/// The box passes per axis of a blur (compose's `BLUR_BOX_PASSES`)
const BOX_PASSES: usize = 3;
/// Scratch planes a Dripping Rust field needs: its values, the blurred sums, the cover, the blurred cover and a blur's middle pass
const SCRATCH_PLANES: usize = 5;
/// Scratch planes for the border gradient and the two blur outputs
const BORDER_BLUR_PLANES: usize = 3;
/// Taps per uniform vector (`Params.taps` in WGSL)
const TAPS_PER_VECTOR: usize = 2;

/// The fields built last: their mesh, coverage and occlusion bake, requests, material and UV tile layout, and their array view
type Built = (Weak<Mesh>, Weak<UvGBuffer>, Option<(Weak<Vec<f32>>, u32, u32)>, Vec<FieldRequest>, usize, Option<UdimLayout>, wgpu::TextureView);

/// The compositor's whole-map field builder: its kernels once a program needs them, an empty
/// array for programs without fields, and the fields built last for each texture set's material
/// and mask preview
pub(crate) struct GeneratorFieldsGpu {
    kernels: Option<Kernels>,
    empty: wgpu::TextureView,
    built: BTreeMap<(usize, bool), Built>,
}

fn plane(device: &wgpu::Device, label: &str, (width, height): (u32, u32), layers: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width, height, depth_or_array_layers: layers },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R32Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

/// GL selects a plain 2D or cube texture for these extents instead of a sampled 2D array
fn array_layers(device: &wgpu::Device, size: (u32, u32), requested: u32) -> u32 {
    let pad = device.adapter_info().backend == wgpu::Backend::Gl && (requested == 1 || (size.0 == size.1 && requested.is_multiple_of(6)));
    requested.saturating_add(u32::from(pad))
}

fn layer_view(texture: &wgpu::Texture, layer: u32) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2),
        base_array_layer: layer,
        array_layer_count: Some(1),
        ..Default::default()
    })
}

/// Upload the triangle corners and release the CPU partition before building fields
fn upload_surface_corners(device: &wgpu::Device, mesh: &Mesh, material: usize) -> (wgpu::Buffer, usize) {
    let islands = TrianglePartition::uv_islands(mesh, material);
    let mut corners: Vec<[u32; 8]> = Vec::with_capacity(mesh.indices.len());
    for (triangle, indices) in mesh.indices.as_chunks::<3>().0.iter().enumerate() {
        let island = islands.index_of(triangle as u32).map_or(u32::MAX, |island| island as u32);
        for &index in indices {
            let position = mesh.positions.get(index as usize).copied().unwrap_or_default();
            let uv = mesh.uvs.get(index as usize).copied().unwrap_or_default();
            corners.push([position.x.to_bits(), position.y.to_bits(), position.z.to_bits(), uv.x.to_bits(), uv.y.to_bits(), island, 0, 0]);
        }
    }

    let corners = crate::gpu_trace::buffer(device, "tc_generator_field_corners", if corners.is_empty() { &[0; 32] } else { bytemuck::cast_slice(&corners) });

    (corners, islands.groups.len())
}

/// The island table of a field: Random Color's gray in x, Random Colors' light sRGB colour in yzw
fn island_table(device: &wgpu::Device, request: &FieldRequest, islands: usize, empty: &wgpu::Buffer) -> wgpu::Buffer {
    let indices = 0..islands.max(1) as u32;
    let rows: Vec<[f32; 4]> = match &request.controls {
        KindControls::UvRandomColor(random) => indices.map(|island| [recipe::random_gray(random, request.seed, island), 0.0, 0.0, 0.0]).collect(),
        KindControls::UvChecker(checker) if checker.random_colors => indices
            .map(|island| {
                let [red, green, blue] = recipe::island_color(request.seed, island);
                [0.0, red, green, blue]
            })
            .collect(),
        _ => return empty.clone(),
    };

    crate::gpu_trace::buffer(device, "tc_generator_field_islands", bytemuck::cast_slice(&rows))
}

impl GeneratorFieldsGpu {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let empty = plane(device, "tc_generator_fields_empty", (1, 1), array_layers(device, (1, 1), 1))
            .create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default() });
        Self { kernels: None, empty, built: BTreeMap::new() }
    }

    /// Drop the kernels so the next build makes them anew: an allocation that failed while they
    /// were made left an invalid buffer in them
    pub(crate) fn forget_kernels(&mut self) {
        self.kernels = None;
    }

    /// Drop the fields of texture sets from `count` on
    pub(crate) fn retain_texture_sets(&mut self, count: usize) {
        self.built.retain(|&(ts, _), _| ts < count);
    }

    /// The material and mask arrays retained for one texture set or capture.
    pub(crate) fn cached_bytes(&self, ts: usize) -> u64 {
        self.built
            .range((ts, false)..=(ts, true))
            .map(|(_, built)| {
                let array = built.6.texture();
                array.format().theoretical_memory_footprint(array.size())
            })
            .sum()
    }

    /// Drop the fields of texture set `ts`
    pub(crate) fn release(&mut self, ts: usize) -> bool {
        let material = self.built.remove(&(ts, false)).is_some();
        let mask = self.built.remove(&(ts, true)).is_some();
        material || mask
    }

    /// Drop the fields whose mesh or UV coverage is gone
    pub(crate) fn release_unused(&mut self) {
        self.built.retain(|_, built| built.0.strong_count() != 0 && built.1.strong_count() != 0);
    }

    /// The fields `plan` asks for as one array, a layer each (an empty array without any)
    pub(crate) fn fields(
        &mut self,
        (device, queue): (&wgpu::Device, &wgpu::Queue),
        key: (usize, bool),
        plan: &FieldPlan,
        layout: Option<&UdimLayout>,
        surface_uv: &wgpu::TextureView,
    ) -> Result<wgpu::TextureView, String> {
        if plan.requests.is_empty() {
            self.built.remove(&key);
            return Ok(self.empty.clone());
        }

        let (mesh, gbuf) = plan.surface.as_ref().ok_or("The whole-map generator fields are missing their UV surface.")?;
        let occlusion = plan.occlusion.as_ref().map(|(map, width, height)| (Arc::downgrade(map), *width, *height));
        let same = |built: &&Built| {
            built.0.ptr_eq(&Arc::downgrade(mesh))
                && built.1.ptr_eq(&Arc::downgrade(gbuf))
                && match (&built.2, &occlusion) {
                    (Some((old, old_width, old_height)), Some((new, width, height))) => old.ptr_eq(new) && old_width == width && old_height == height,
                    (None, None) => true,
                    _ => false,
                }
                && built.3 == plan.requests
                && built.4 == plan.material
                && built.5.as_ref() == layout
        };
        if let Some(built) = self.built.get(&key).filter(same) {
            return Ok(built.6.clone());
        }

        self.built.remove(&key);
        let view = self.build(device, queue, plan, layout, surface_uv)?;
        self.built.insert(key, (Arc::downgrade(mesh), Arc::downgrade(gbuf), occlusion, plan.requests.clone(), plan.material, layout.cloned(), view.clone()));
        Ok(view)
    }

    fn build(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        plan: &FieldPlan,
        layout: Option<&UdimLayout>,
        surface_uv: &wgpu::TextureView,
    ) -> Result<wgpu::TextureView, String> {
        let grid = layout.map(|layout| layout.grid);
        let (mesh, gbuf) = plan.surface.as_ref().ok_or("The whole-map generator fields are missing their UV surface.")?;
        let size = (gbuf.width, gbuf.height);
        let limits = device.limits();
        let layers = array_layers(device, size, plan.requests.len() as u32);
        if size.0.max(size.1) > limits.max_texture_dimension_2d || layers > limits.max_texture_array_layers {
            return Err("The whole-map generator fields exceed the GPU texture limits.".into());
        }

        let corner_bytes = mesh.indices.len().max(1) as u64 * size_of::<[u32; 8]>() as u64;
        if corner_bytes > limits.max_storage_buffer_binding_size {
            return Err("The mesh exceeds the GPU's whole-map generator field limits.".into());
        }

        let block = grid.map_or(size, |grid| (size.0 / grid.cols.max(1), size.1 / grid.rows.max(1)));
        let block = (block.0.clamp(1, size.0.max(1)), block.1.clamp(1, size.1.max(1)));
        let field_size = [size.0, size.1, block.0, block.1];
        let scaled = layout.filter(|layout| layout.scaled);
        let scales = scaled.map_or((&[][..], 0, 0), |layout| (layout.scales.as_slice(), layout.block, layout.grid.cols));
        check_box_dispatch(field_size, scales, &plan.requests, limits.max_compute_workgroups_per_dimension)?;

        let (corners, island_count) = upload_surface_corners(device, mesh, plan.material);

        // The occlusion bake's first component, read nearest as BakedMaps::sample_working reads it
        let (occlusion, bake) = match &plan.occlusion {
            Some((map, width, height)) if (*width).max(*height) <= limits.max_texture_dimension_2d => {
                let values = map.get(..(*width as usize * *height as usize)).ok_or("The occlusion bake is shorter than its size.")?;
                let texture = plane(device, "tc_generator_field_occlusion", (*width, *height), 1);
                queue.write_texture(
                    texture.as_image_copy(),
                    bytemuck::cast_slice(values),
                    wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(width * 4), rows_per_image: None },
                    wgpu::Extent3d { width: *width, height: *height, depth_or_array_layers: 1 },
                );
                (texture.create_view(&Default::default()), [*width, *height, 1, 0])
            }
            Some(_) => return Err("The occlusion bake exceeds the GPU texture limits.".into()),
            None => (plane(device, "tc_generator_field_no_occlusion", (1, 1), 1).create_view(&Default::default()), [0; 4]),
        };

        let grid_words = grid.map_or([0.0; 4], |grid| [grid.cols as f32, grid.rows as f32, grid.col as f32, grid.row as f32]);

        // A UV tile with a resolution of its own fills a share of its block (TextureSet::block_scales)
        let bake = [bake[0], bake[1], bake[2], scales.1];
        let block_scales =
            crate::gpu_trace::buffer(device, "tc_generator_field_block_scales", if scales.0.is_empty() { &[0; 4] } else { bytemuck::cast_slice(scales.0) });
        let block_count = (size.0.div_ceil(block.0) * size.1.div_ceil(block.1)) as usize;
        let no_radii = crate::gpu_trace::buffer(device, "tc_generator_field_no_radii", bytemuck::cast_slice(&vec![0u32; block_count.max(1)]));
        let base = FieldParams { size: field_size, words: [0; 4], grid: grid_words, bake, values: [[0.0; 4]; 5], taps: [[0.0; 4]; 16] };
        let blank = plane(device, "tc_generator_field_blank", (1, 1), 1).create_view(&Default::default());
        let output = plane(device, "tc_generator_fields", size, layers);
        let kernels = self.kernels.get_or_insert_with(|| Kernels::new(device));
        let pass = Pass {
            device,
            kernels,
            surface_uv,
            corners: &corners,
            occlusion: &occlusion,
            blank: &blank,
            scales,
            block_scales: &block_scales,
            no_radii: &no_radii,
            base,
        };

        crate::gpu_trace::scoped(device, "GPU whole-map generator fields", || {
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("tc_generator_fields") });
            let mut planes = Vec::new();
            let needs_distances = plan.requests.iter().any(|request| match &request.controls {
                KindControls::BorderDistance(_) => true,
                KindControls::UvChecker(checker) => checker.border_width > 0.0,
                _ => false,
            });
            let distances = needs_distances.then(|| {
                let rows = plane(device, "tc_generator_field_row_distances", size, 1).create_view(&Default::default());
                let distances = plane(device, "tc_generator_field_distances", size, 1).create_view(&Default::default());
                let table = &kernels.empty_islands;
                let blocks = size.0.div_ceil(block.0);
                pass.run(&mut encoder, &kernels.distance_rows, &base, ([None, None, None], table), &rows, ((size.1 * blocks).div_ceil(LINE_WORKGROUP), 1));
                let reach_squared = pass.distance_reach_squared(&plan.requests);
                let reach = FieldParams { values: [[reach_squared, 0.0, 0.0, 0.0], [0.0; 4], [0.0; 4], [0.0; 4], [0.0; 4]], ..base };

                // Short searches cannot skip a full band of rows
                if reach_squared > (DISTANCE_BAND_ROWS * DISTANCE_BAND_ROWS) as f32 && block.1 > DISTANCE_BAND_ROWS {
                    let band_count = size.1.div_ceil(DISTANCE_BAND_ROWS);
                    let minima = plane(device, "tc_generator_distance_band_minima", (size.0, band_count), 1).create_view(&Default::default());
                    let groups = (size.0.div_ceil(WORKGROUP), band_count.div_ceil(WORKGROUP));
                    pass.run(&mut encoder, &kernels.distance_band_minima, &base, ([Some(&rows), None, None], table), &minima, groups);
                    pass.run(&mut encoder, &kernels.distance_banded, &reach, ([Some(&rows), Some(&minima), None], table), &distances, pass.texels());
                } else {
                    pass.run(&mut encoder, &kernels.distance_columns, &reach, ([Some(&rows), None, None], table), &distances, pass.texels());
                }
                distances
            });
            for (layer, request) in plan.requests.iter().enumerate() {
                let target = layer_view(&output, layer as u32);
                let table = island_table(device, request, island_count, &kernels.empty_islands);
                match &request.controls {
                    KindControls::BorderDistance(border) => border_distance(&pass, &mut encoder, &table, border, (distances.as_ref(), &mut planes), &target),
                    KindControls::DrippingRust(rust) => dripping_rust(&pass, &mut encoder, &table, (rust, request.seed, mesh), &mut planes, &target),
                    KindControls::UvRandomColor(_) => {
                        pass.run(&mut encoder, &kernels.random_color, &base, ([None, None, None], &table), &target, pass.texels())
                    }
                    KindControls::UvChecker(checker) => uv_checker(&pass, &mut encoder, &table, checker, distances.as_ref(), &target),
                    _ => return Err("A whole-map generator field has controls the GPU does not build.".to_string()),
                }
            }
            queue.submit([encoder.finish()]);
            Ok(output.create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default() }))
        })?
    }
}

fn blur_radius(smoothness: f32, sigma_2k: f32, tile_texels: f32) -> usize {
    recipe::box_radius(smoothness * sigma_2k * tile_texels / recipe::REFERENCE_TILE_TEXELS)
}

fn check_box_dispatch(size: [u32; 4], scales: (&[f32], u32, u32), requests: &[FieldRequest], limit: u32) -> Result<(), String> {
    let workgroups = box_workgroups(size, false).max(box_workgroups(size, true));
    if workgroups <= u64::from(limit) {
        return Ok(());
    }

    // A block whose radius rounds to zero does not require a blur unless another block does
    let blurs = |smoothness, sigma_2k| block_radii(size, scales, |texels| blur_radius(smoothness, sigma_2k, texels)).any(|radius| radius != 0);
    let needs_box_pass = requests.iter().any(|request| match &request.controls {
        KindControls::BorderDistance(border) => border.smoothness > 0.0 && blurs(border.smoothness, recipe::SMOOTHNESS_SIGMA_2K),
        KindControls::DrippingRust(rust) => {
            blurs(rust.spreading_smoothness, recipe::SPREADING_SIGMA_2K) || blurs(rust.drips_smoothness, recipe::DRIPS_SIGMA_2K)
        }
        _ => false,
    });
    if needs_box_pass {
        return Err("The whole-map generator blur exceeds the GPU dispatch limit.".into());
    }

    Ok(())
}

/// UV Border Distance (uv_border_distance.rs build): the gradient, blurred with the empty space by Smoothness
fn border_distance(
    pass: &Pass,
    encoder: &mut wgpu::CommandEncoder,
    islands: &wgpu::Buffer,
    border: &BorderDistanceParameters,
    (distances, planes): (Option<&wgpu::TextureView>, &mut Vec<wgpu::TextureView>),
    target: &wgpu::TextureView,
) {
    let reach_per_texel = border.distance * recipe::REACH_PER_DISTANCE;
    let radii: Vec<_> =
        block_radii(pass.base.size, pass.scales, |tile_texels| blur_radius(border.smoothness.max(0.0), recipe::SMOOTHNESS_SIGMA_2K, tile_texels)).collect();
    let params = FieldParams { values: [[reach_per_texel, 0.0, 0.0, 0.0], [0.0; 4], [0.0; 4], [0.0; 4], [0.0; 4]], ..pass.base };
    let inputs = [distances, None, None];
    let Some(radii) = pass.radii_buffer(&radii) else {
        pass.run(encoder, &pass.kernels.border_gradient, &params, (inputs, islands), target, pass.texels());
        return;
    };

    pass.reserve_scratch_planes(planes, BORDER_BLUR_PLANES);
    let (gradient, middle, blurred) = (&planes[0], &planes[1], &planes[2]);
    pass.run(encoder, &pass.kernels.border_gradient, &params, (inputs, islands), gradient, pass.texels());
    pass.blur(encoder, islands, &radii, (gradient, middle, blurred));
    pass.run(encoder, &pass.kernels.keep_covered, &pass.base, ([Some(blurred), None, None], islands), target, pass.texels());
}

/// Dripping Rust (dripping_rust.rs build): the rust from the occlusion and grunge, spread over the cover, run down in drips and softened
fn dripping_rust(
    pass: &Pass,
    encoder: &mut wgpu::CommandEncoder,
    islands: &wgpu::Buffer,
    (rust, seed, mesh): (&DrippingRustParameters, u32, &Mesh),
    planes: &mut Vec<wgpu::TextureView>,
    target: &wgpu::TextureView,
) {
    let Some((_, repeats, mean, spread)) = recipe::rust_grunge() else { return };

    pass.reserve_scratch_planes(planes, 1);
    let shape = [recipe::RUST_FLOOR, recipe::RUST_GAIN, recipe::RUST_OCCLUSION, recipe::RUST_POWER];
    let seed_params =
        FieldParams { words: [0, 0, seed, 0], values: [shape, [repeats, mean, spread, recipe::GRUNGE_SPREAD], [0.0; 4], [0.0; 4], [0.0; 4]], ..pass.base };
    pass.run(encoder, &pass.kernels.rust_seed, &seed_params, ([None, None, None], islands), &planes[0], pass.texels());
    let radii = |sigma_2k: f32, smoothness: f32| {
        block_radii(pass.base.size, pass.scales, |tile_texels| blur_radius(smoothness, sigma_2k, tile_texels)).collect::<Vec<_>>()
    };
    let mut field = pass.blur_over_cover(encoder, islands, &radii(recipe::SPREADING_SIGMA_2K, rust.spreading_smoothness), planes, 0);

    if rust.drips_samples > 0 && rust.drips_intensity > 0.0 {
        pass.reserve_scratch_planes(planes, 2);
        let axis = usize::from(rust.axis.min(2));
        let (low, high) = mesh.bounds();
        let low = low.to_array()[axis];
        let extent = (high.to_array()[axis] - low).max(f32::EPSILON);
        let reach_per_texel = rust.drips_intensity * recipe::DRIP_LENGTH_2K;
        let mut taps = [[0.0; 4]; 16];
        for (index, (fraction, fade)) in recipe::drip_taps(rust.drips_samples).into_iter().enumerate() {
            let slot = &mut taps[index / TAPS_PER_VECTOR];
            slot[(index % TAPS_PER_VECTOR) * 2] = fraction;
            slot[(index % TAPS_PER_VECTOR) * 2 + 1] = fade;
        }
        let params = FieldParams {
            words: [axis as u32, rust.drips_samples, 0, 0],
            values: [[low, extent, reach_per_texel, recipe::REFERENCE_TILE_TEXELS], [0.0; 4], [0.0; 4], [0.0; 4], [0.0; 4]],
            taps,
            ..pass.base
        };
        let dripped = usize::from(field == 0);
        pass.run(encoder, &pass.kernels.drips, &params, ([Some(&planes[field]), None, None], islands), &planes[dripped], pass.texels());
        field = dripped;
    }

    let field = pass.blur_over_cover(encoder, islands, &radii(recipe::DRIPS_SIGMA_2K, rust.drips_smoothness), planes, field);
    let params = FieldParams { values: [[0.0, 1.0, 0.0, 0.0], [0.0; 4], [0.0; 4], [0.0; 4], [0.0; 4]], ..pass.base };
    pass.run(encoder, &pass.kernels.keep_covered, &params, ([Some(&planes[field]), None, None], islands), target, pass.texels());
}

/// UV Checker (uv_islands.rs checker_field): the checker and grid per UV tile, the islands' borders drawn in
fn uv_checker(
    pass: &Pass,
    encoder: &mut wgpu::CommandEncoder,
    islands: &wgpu::Buffer,
    checker: &UvCheckerParameters,
    distances: Option<&wgpu::TextureView>,
    target: &wgpu::TextureView,
) {
    let square = recipe::REFERENCE_TILE_TEXELS / (recipe::SQUARES_PER_GRID_TILE * checker.grid_tile.max(1) as f32);
    let minor = square / recipe::MINOR_LINES_PER_SQUARE;
    let [light_red, light_green, light_blue] = checker.checker_color.map(linear_to_srgb);
    let [border_red, border_green, border_blue] = checker.border_color.map(linear_to_srgb);
    let values = [
        [light_red, light_green, light_blue, f32::from(u8::from(checker.random_colors))],
        [square, minor, recipe::LINE_HALF_WIDTH_2K, checker.grid_opacity.clamp(0.0, 1.0)],
        [border_red, border_green, border_blue, checker.border_width * recipe::BORDER_TEXELS_PER_WIDTH_2K],
        [recipe::DARK_SQUARE_SHADE, recipe::MINOR_LINE_SHADE, recipe::MAJOR_LINE_SHADE, 0.0],
        [recipe::REFERENCE_TILE_TEXELS, 0.0, 0.0, 0.0],
    ];
    let bordered = checker.border_width > 0.0 && distances.is_some();
    let params = FieldParams { words: [u32::from(bordered), 0, 0, 0], values, ..pass.base };
    pass.run(encoder, &pass.kernels.checker, &params, ([distances.filter(|_| bordered), None, None], islands), target, pass.texels());
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn box_dispatch_checks_both_axes_before_allocating_a_field() {
        let blurred = FieldRequest { controls: KindControls::BorderDistance(BorderDistanceParameters { smoothness: 1.0, ..Default::default() }), seed: 0 };
        let plain = FieldRequest { controls: KindControls::BorderDistance(BorderDistanceParameters { smoothness: 0.0, ..Default::default() }), seed: 0 };
        let limit = wgpu::Limits::default().max_compute_workgroups_per_dimension;
        let scales = (&[][..], 0, 0);

        let two_by_two = [16384, 16384, 8192, 8192];
        assert!(check_box_dispatch(two_by_two, scales, std::slice::from_ref(&blurred), limit).is_err());
        assert!(check_box_dispatch(two_by_two, scales, &[plain], limit).is_ok());
        assert!(check_box_dispatch([8192, 8192, 4096, 4096], scales, std::slice::from_ref(&blurred), limit).is_ok());

        // Partial blocks can make one orientation use more workgroups than the other
        let partial = [513, 512, 512, 512];
        let rows = box_workgroups(partial, false);
        let columns = box_workgroups(partial, true);
        assert!(rows > columns);
        assert!(check_box_dispatch(partial, scales, std::slice::from_ref(&blurred), columns as u32).is_err());
        let transposed = [512, 513, 512, 512];
        assert!(check_box_dispatch(transposed, scales, std::slice::from_ref(&blurred), columns as u32).is_err());

        // A smaller device limit exercises the same refusal without a large texture
        let limits = wgpu::Limits { max_compute_workgroups_per_dimension: 128, ..Default::default() };
        let (device, queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor { required_limits: limits, ..Default::default() });
        let mesh = Arc::new(texturecraft_geom::primitives::plane(1.0, 1));
        let mut gbuf = UvGBuffer::new(&mesh, 0, 1, 1).unwrap();
        (gbuf.width, gbuf.height) = (1024, 1024);
        let plan = FieldPlan { surface: Some((mesh, Arc::new(gbuf))), requests: vec![blurred], ..Default::default() };
        let mut gpu = GeneratorFieldsGpu::new(&device);
        let surface = gpu.empty.clone();

        let result = gpu.fields((&device, &queue), (0, false), &plan, None, &surface);

        assert!(matches!(result, Err(error) if error.contains("blur exceeds the GPU dispatch limit")));
        assert!(gpu.kernels.is_none() && gpu.built.is_empty(), "a refused field must skip GPU build setup");
    }

    #[test]
    fn rust_scratch_planes_follow_executed_passes() {
        let (device, queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
        let kernels = Kernels::new(&device);
        let (width, height, block) = (128, 64, 64);
        let image = plane(&device, "rust scratch probe", (width, height), 1).create_view(&Default::default());
        let surface = device
            .create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba32Uint,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let scales = [1.0 / 16.0, 1.0];
        let corners = crate::gpu_trace::buffer(&device, "corners", &[0; 32]);
        let block_scales = crate::gpu_trace::buffer(&device, "scales", bytemuck::cast_slice(&scales));
        let no_radii = crate::gpu_trace::buffer(&device, "radii", &[0; 8]);
        let base = FieldParams {
            size: [width, height, block, block],
            words: [0; 4],
            grid: [2.0, 1.0, 0.0, 0.0],
            bake: [0, 0, 0, block],
            values: [[0.0; 4]; 5],
            taps: [[0.0; 4]; 16],
        };
        let pass = Pass {
            device: &device,
            kernels: &kernels,
            surface_uv: &surface,
            corners: &corners,
            occlusion: &image,
            blank: &image,
            scales: (&scales, block, 2),
            block_scales: &block_scales,
            no_radii: &no_radii,
            base,
        };
        let target = plane(&device, "rust result", (width, height), 1).create_view(&Default::default());
        let mesh = texturecraft_geom::primitives::plane(1.0, 1);
        let seed_only = DrippingRustParameters { spreading_smoothness: 0.0, drips_intensity: 0.0, drips_smoothness: 0.0, ..Default::default() };
        let drips = DrippingRustParameters { drips_intensity: 1.0, drips_samples: 1, ..seed_only };
        let mixed_scale_blur = DrippingRustParameters { spreading_smoothness: 1.0, ..seed_only };
        assert_eq!(blur_radius(1.0, recipe::SPREADING_SIGMA_2K, block as f32 * scales[0]), 0);
        assert!(blur_radius(1.0, recipe::SPREADING_SIGMA_2K, block as f32) > 0);

        let requested = [seed_only, drips, mixed_scale_blur].map(|rust| {
            let mut encoder = device.create_command_encoder(&Default::default());
            let mut planes = Vec::new();
            dripping_rust(&pass, &mut encoder, &kernels.empty_islands, (&rust, 0, &mesh), &mut planes, &target);
            queue.submit([encoder.finish()]);

            eprintln!(
                "Dripping Rust {width}x{height}: {} bytes requested in scratch texture descriptors",
                planes.len() * width as usize * height as usize * size_of::<f32>()
            );
            planes.len()
        });
        assert_eq!(requested, [1, 2, SCRATCH_PLANES]);
    }
}
