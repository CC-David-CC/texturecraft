//! GPU brush coverage and projection. Only finished stroke tiles return to the document.

use crate::buffer_init::BufferInit as _;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, Weak};

use bytemuck::{Pod, Zeroable};
use texturecraft_compose::{ImageRes, Stencil};
use texturecraft_geom::{
    Bvh, Mesh, UvGBuffer,
    glam::{Mat4, Vec2},
};
use texturecraft_paint::{BrushAlpha, BrushSettings, CloneSource, EyeDepth, SmudgeSource, Stamp, UvStamp};
use texturecraft_texel::{TILE, TileImage};

use crate::gpu_stencil::{self, GpuStencil};

type Tiles = BTreeSet<(u32, u32)>;
type TileDabs = BTreeMap<(u32, u32), Vec<u32>>;
type ProjectedTiles = BTreeMap<(u32, u32), Vec<[f32; 4]>>;
/// A finished stroke's alpha map and the tiles it wrote, which the next stroke of that size
/// clears and reuses instead of allocating a set-size map (a path repaints one per change)
type SpareAlpha = Arc<Mutex<Option<(wgpu::Texture, Tiles)>>>;
const ROW_BYTES: u32 = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
const TILE_BYTES: u64 = (ROW_BYTES * TILE) as u64;
const CHUNK: usize = 256;
const LIBRARY_ALPHA_KIND: u32 = 7;
const IMAGE_ALPHA_KIND: u32 = 8;
const PROJECTION_TILE_BYTES: u64 = (TILE * TILE) as u64 * size_of::<[f32; 4]>() as u64;
const PROJECTION_READBACK_TILES: usize = 64;

mod brush_compile;
mod brush_compiles;
mod brush_input;
mod brush_pipeline;
mod brush_pipeline_key;
mod brush_shader;
mod clone_source;
mod dab;
mod dab_batch;
mod gpu_brush_stroke;
mod parameters;
mod pickup_source;
mod smudge;
mod visibility;

pub(crate) use brush_compiles::BrushCompiles;
pub use brush_input::BrushInput;
pub(crate) use brush_pipeline::BrushPipeline;
use brush_pipeline::SurfaceCovers;
pub use brush_pipeline_key::BrushPipelineKey;
use dab::Dab;
pub use gpu_brush_stroke::GpuBrushStroke;
use parameters::Parameters;
pub(crate) use pickup_source::composite_pickup_source;
use visibility::Visibility;

// Clip the triangle to the dab's enclosing volume before binning its projected texels
fn footprint(mesh: &Mesh, triangle: u32, stamp: &Stamp) -> Option<(Vec2, Vec2)> {
    let corners = mesh.tri(triangle as usize)?;
    let mut polygon = Vec::with_capacity(9);
    for index in corners {
        polygon.push((*mesh.positions.get(index)? - stamp.center, *mesh.uvs.get(index)?));
    }
    let mut next = Vec::with_capacity(9);
    let r = stamp.radius;
    for (axis, limit) in [(stamp.tangent, r * Stamp::PLANAR_RADIUS_SCALE), (stamp.bitangent, r * Stamp::PLANAR_RADIUS_SCALE), (stamp.normal, r * stamp.depth)] {
        for axis in [axis, -axis] {
            next.clear();
            let mut prev = *polygon.last()?;
            let mut d0 = prev.0.dot(axis) - limit;
            for &curr in &polygon {
                let d1 = curr.0.dot(axis) - limit;
                if (d0 <= 0.0) != (d1 <= 0.0) {
                    let t = d0 / (d0 - d1);
                    next.push((prev.0.lerp(curr.0, t), prev.1.lerp(curr.1, t)));
                }
                if d1 <= 0.0 {
                    next.push(curr);
                }
                prev = curr;
                d0 = d1;
            }
            std::mem::swap(&mut polygon, &mut next);
        }
    }
    let (_, first) = *polygon.first()?;
    Some(polygon.iter().fold((first, first), |(lo, hi), &(_, uv)| (lo.min(uv), hi.max(uv))))
}

fn covered_tiles(lo: Vec2, hi: Vec2, size: Vec2) -> impl Iterator<Item = (u32, u32)> {
    let lo = (lo - Vec2::ONE).floor().max(Vec2::ZERO).as_uvec2() / TILE;
    let hi = (hi + Vec2::ONE).ceil().min(size).max(Vec2::ZERO).as_uvec2();
    let end_y = hi.y.div_ceil(TILE);

    (lo.x..hi.x.div_ceil(TILE)).flat_map(move |x| (lo.y..end_y).map(move |y| (x, y)))
}

/// Zero `tiles` of a reused alpha map, so a new stroke starts with no coverage.
fn clear_tiles(queue: &wgpu::Queue, alpha: &wgpu::Texture, tiles: &Tiles) {
    let zeros = vec![0_u8; (TILE * TILE) as usize * size_of::<u16>()];
    let layout = wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(TILE * size_of::<u16>() as u32), rows_per_image: None };
    for &(x, y) in tiles {
        queue.write_texture(tile_copy(alpha, x * TILE, y * TILE), &zeros, layout, extent(TILE, TILE));
    }
}

fn extent(width: u32, height: u32) -> wgpu::Extent3d {
    wgpu::Extent3d { width, height, depth_or_array_layers: 1 }
}

fn texture(device: &wgpu::Device, size: [u32; 2], format: wgpu::TextureFormat) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("tc_brush_map"),
        size: extent(size[0], size[1]),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

fn buffer(device: &wgpu::Device, label: &str, size: u64, usage: wgpu::BufferUsages) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size, usage, mapped_at_creation: false })
}

fn storage<T: Pod>(device: &wgpu::Device, label: &str, data: &[T]) -> wgpu::Buffer {
    device.buffer_init(&wgpu::util::BufferInitDescriptor { label: Some(label), contents: bytemuck::cast_slice(data), usage: wgpu::BufferUsages::STORAGE })
}

fn tile_copy(texture: &wgpu::Texture, x: u32, y: u32) -> wgpu::TexelCopyTextureInfo<'_> {
    wgpu::TexelCopyTextureInfo { origin: wgpu::Origin3d { x, y, z: 0 }, ..texture.as_image_copy() }
}

fn buffer_copy(buffer: &wgpu::Buffer, slot: usize) -> wgpu::TexelCopyBufferInfo<'_> {
    wgpu::TexelCopyBufferInfo {
        buffer,
        layout: wgpu::TexelCopyBufferLayout { offset: slot as u64 * TILE_BYTES, bytes_per_row: Some(ROW_BYTES), rows_per_image: None },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::headless::Headless;
    use texturecraft_geom::{OrbitCamera, glam::Vec3, primitives};
    use texturecraft_paint::{RasterCtx, Shape, StampBlending, StrokeCanvas, rasterize, rasterize_uv};

    #[test]
    fn the_selected_brush_warms_and_a_cold_click_keeps_painting_on_the_gpu() {
        use crate::compile_queue::Priority;
        use std::{sync::mpsc, time::Duration};

        let Some(mut gpu) = Headless::for_required_tests() else { return };
        if !crate::gpu_composite::GpuCompositor::supports(&gpu.device) || gpu.device.limits().max_storage_buffers_per_shader_stage < 7 {
            return;
        }

        const WAIT_TIMEOUT: Duration = Duration::from_secs(60);
        const POLL_INTERVAL: Duration = Duration::from_millis(5);
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let uv = Arc::new(UvGBuffer::new(&mesh, 0, 64, 64).unwrap());
        let bvh = Arc::new(Bvh::new(&mesh));
        let input = |alpha| BrushInput {
            mesh: mesh.clone(),
            bvh: bvh.clone(),
            uv: uv.clone(),
            material: 0,
            depth: None,
            settings: BrushSettings { alpha, ..Default::default() },
            alpha_image: None,
            stencil: None,
            limit: None,
            clone: None,
            smudge: None,
        };
        let key = |alpha| BrushPipelineKey::from_settings(&input(alpha).settings, false, uv.shared_surfaces, false);
        gpu.renderer.set_asynchronous_compile(true);
        let compiles = gpu.renderer.pipeline_compiles();
        let queue = &compiles.device_pipelines().queue;
        let mut workers = queue.occupy_workers();
        let (release_speculation, queued_speculation) = mpsc::channel();
        queue
            .submit(Priority::Background, move || {
                let _ = queued_speculation.recv_timeout(WAIT_TIMEOUT);
            })
            .unwrap();

        assert!(!gpu.renderer.prewarm_gpu_brush(&gpu.device, key(BrushAlpha::Round), true));
        workers.pop().unwrap().send(()).unwrap();

        // The single available lane must take the selected brush ahead of speculative work
        let waiting_since = std::time::Instant::now();
        while !gpu.renderer.prewarm_gpu_brush(&gpu.device, key(BrushAlpha::Round), true) {
            assert!(waiting_since.elapsed() < WAIT_TIMEOUT, "the worker prepared the selected brush before queued warmup");
            std::thread::sleep(POLL_INTERVAL);
        }
        release_speculation.send(()).unwrap();
        for worker in workers {
            worker.send(()).expect("the other compile workers stayed occupied");
        }
        let warm = gpu.renderer.start_gpu_brush(&gpu.device, &gpu.queue, input(BrushAlpha::Round)).unwrap();
        let round = warm.pipeline.clone();
        drop(warm);

        let workers = queue.occupy_workers();
        assert!(!gpu.renderer.prewarm_gpu_brush(&gpu.device, key(BrushAlpha::Square), true));
        let mut stroke = gpu.renderer.start_gpu_brush(&gpu.device, &gpu.queue, input(BrushAlpha::Square)).unwrap();
        for worker in workers {
            worker.send(()).expect("the stroke claimed its compile before any worker gate expired");
        }
        assert!(stroke.pipeline != round, "changing the tip selects a different kernel");

        let dab = UvStamp { clip: None, center: Vec2::splat(0.5), radius: 0.2, angle: 0.0, flow: 0.5, hardness: 0.7, seed: 0, source: None };
        let tiles = stroke.append_uv(&[dab]).unwrap();
        assert!(stroke.read_alpha(&tiles).unwrap().get(32, 32)[0] > 0, "the first input painted on the GPU");
        let square = stroke.pipeline.clone();
        drop(stroke);
        let next = gpu.renderer.start_gpu_brush(&gpu.device, &gpu.queue, input(BrushAlpha::Square)).unwrap();
        assert!(next.pipeline == square, "the next stroke reuses the selected compiled handle");
    }

    #[test]
    fn gpu_projection_readback_matches_screen_stencil_sampling() {
        use texturecraft_geom::glam::Vec4;

        let Ok(mut gpu) = crate::headless::Headless::new() else { return };
        const SIZE: u32 = 128;
        let mesh = Arc::new(texturecraft_geom::primitives::plane(1.0, 1));
        let uv = Arc::new(UvGBuffer::new(&mesh, 0, SIZE, SIZE).unwrap());
        let bvh = Arc::new(Bvh::new(&mesh));
        for (tile, srgb) in [(false, true), (true, false)] {
            let stencil = Stencil {
                image: Arc::new(ImageRes::new(2, 2, vec![[0.3, 0.2, 0.1, 0.0], [0.0, 0.8, 1.4, 0.4], [0.9, 0.6, 0.1, 0.8], [0.04, 0.3, 0.5, 1.0]], srgb)),
                view_proj: Mat4::from_cols(Vec4::X, Vec4::Z, Vec4::Y, Vec4::W),
                center: [0.08, -0.025],
                half: [0.18, 0.23],
                rotation: 0.37,
                tile,
                colors: true,
                surface_samples: None,
            };
            let input = BrushInput {
                mesh: mesh.clone(),
                bvh: bvh.clone(),
                uv: uv.clone(),
                material: 0,
                depth: None,
                settings: BrushSettings::default(),
                alpha_image: None,
                stencil: Some(stencil.clone()),
                limit: None,
                clone: None,
                smudge: None,
            };
            let mut stroke = gpu.renderer.start_gpu_brush(&gpu.device, &gpu.queue, input).unwrap();
            let dab = UvStamp { clip: None, center: Vec2::splat(0.5), radius: 0.41, angle: 0.0, flow: 0.8, hardness: 0.7, seed: 5, source: None };
            let tiles = stroke.append_uv(&[dab]).unwrap();
            let coverage = stroke.read_alpha(&tiles).unwrap();
            let projected = stroke.read_projection(&tiles).unwrap();
            assert_eq!(projected.keys().copied().collect::<Tiles>(), tiles);
            let mut skipped = 0;
            let mut sampled = 0;
            let mut clipped = 0;
            for ((tx, ty), samples) in projected {
                for (i, gpu) in samples.into_iter().enumerate() {
                    let x = tx * TILE + (i as u32 % TILE);
                    let y = ty * TILE + (i as u32 / TILE);
                    if coverage.get(x, y)[0] == 0 {
                        assert_eq!(gpu, [0.0; 4]);
                        skipped += 1;
                        continue;
                    }

                    let cpu = uv.surface(&mesh, (y * SIZE + x) as usize).and_then(|surface| stencil.sample_world(surface.pos));
                    if let Some(([r, g, b], alpha)) = cpu.filter(|&(_, alpha)| alpha > 0.0) {
                        assert!(gpu.iter().zip([r, g, b, alpha]).all(|(gpu, cpu)| (gpu - cpu).abs() <= 1e-5), "{x}, {y}: {gpu:?} vs {cpu:?}");
                        sampled += 1;
                    } else {
                        assert_eq!(gpu, [0.0; 4], "{x}, {y}: projected outside the image");
                        clipped += 1;
                    }
                }
            }
            assert!(sampled > 0 && skipped > 0);
            assert!(tile || clipped > 0);
        }
    }

    #[test]
    fn brush_start_rejects_incomplete_uv_surfaces() {
        let Some(mut gpu) = Headless::for_required_tests() else { return };
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let grid = UvGBuffer::new(&mesh, 0, TILE, TILE).unwrap();
        let mut empty = grid.clone();
        empty.width = 0;
        let mut incomplete = grid.clone();
        incomplete.bary.pop();

        for invalid in [empty, incomplete] {
            let input = BrushInput {
                bvh: Arc::new(Bvh::new(&mesh)),
                mesh: mesh.clone(),
                uv: Arc::new(invalid),
                material: 0,
                depth: None,
                settings: BrushSettings::default(),
                alpha_image: None,
                stencil: None,
                limit: None,
                clone: None,
                smudge: None,
            };
            assert!(gpu.renderer.start_gpu_brush(&gpu.device, &gpu.queue, input).is_err());
        }
    }

    #[test]
    fn uv_brush_keeps_holes_across_packed_word_and_tile_boundaries() {
        let Some(mut gpu) = Headless::for_required_tests() else { return };
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let (width, height) = (2 * TILE, TILE);
        let mut grid = UvGBuffer::new(&mesh, 0, width, height).unwrap();
        for (i, triangle) in grid.tri.iter_mut().enumerate() {
            let (x, y) = (i as u32 % width, i as u32 / width);
            if (x + y) % 37 < 11 {
                *triangle = texturecraft_geom::NO_TRI;
            }
        }

        let uv = Arc::new(grid);

        // Clip at atlas seams even inside a GPU work tile
        for clip in [None, Some([0, 0, TILE - 3, height])] {
            let input = BrushInput {
                mesh: mesh.clone(),
                bvh: Arc::new(Bvh::new(&mesh)),
                uv: uv.clone(),
                material: 0,
                depth: None,
                settings: BrushSettings::default(),
                alpha_image: None,
                stencil: None,
                limit: None,
                clone: None,
                smudge: None,
            };
            let mut stroke = gpu.renderer.start_gpu_brush_for_view(&gpu.device, &gpu.queue, input, true).unwrap();
            let dab = UvStamp { clip, center: Vec2::splat(0.5), radius: 0.4, angle: 0.0, flow: 1.0, hardness: 1.0, seed: 0, source: None };
            let written = stroke.append_uv(&[dab]).unwrap();
            let actual = stroke.read_alpha(&written).unwrap();
            let mut cpu = StrokeCanvas::new(width, height);
            let shape = Shape::new(BrushAlpha::Round, None, None, BrushSettings::default().alpha_params);
            rasterize_uv(&mut cpu, &uv, shape, &[dab]);

            assert_coverage_matches(&cpu.alpha, &actual, "UV coverage with holes");
        }
    }

    #[test]
    fn readback_rejects_tiles_outside_a_rectangular_brush_surface() {
        let Some(mut gpu) = Headless::for_required_tests() else { return };
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let input = BrushInput {
            bvh: Arc::new(Bvh::new(&mesh)),
            uv: Arc::new(UvGBuffer::new(&mesh, 0, 2 * TILE, TILE).unwrap()),
            mesh,
            material: 0,
            depth: None,
            settings: BrushSettings::default(),
            alpha_image: None,
            stencil: None,
            limit: None,
            clone: None,
            smudge: None,
        };
        let stroke = gpu.renderer.start_gpu_brush(&gpu.device, &gpu.queue, input).unwrap();

        for outside in [(2, 0), (0, 1)] {
            let tiles = Tiles::from([(1, 0), outside]);
            assert!(stroke.read_alpha(&tiles).is_err());
        }

        assert!(stroke.read_alpha(&Tiles::from([(1, 0)])).is_ok());
    }

    #[test]
    fn a_new_stroke_reuses_the_alpha_map_without_the_old_coverage() {
        let Ok(mut gpu) = Headless::new() else { return };
        let size = 128;
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let bvh = Arc::new(Bvh::new(&mesh));
        let uv = Arc::new(UvGBuffer::new(&mesh, 0, size, size).unwrap());
        let input = || BrushInput {
            mesh: mesh.clone(),
            bvh: bvh.clone(),
            uv: uv.clone(),
            material: 0,
            depth: None,
            settings: BrushSettings::default(),
            alpha_image: None,
            stencil: None,
            limit: None,
            clone: None,
            smudge: None,
        };
        let dab = |center: Vec2| UvStamp { clip: None, center, radius: 0.1, angle: 0.0, flow: 0.9, hardness: 0.8, seed: 0, source: None };
        let mut first = gpu.renderer.start_gpu_brush(&gpu.device, &gpu.queue, input()).unwrap();
        let first_tiles = first.append_uv(&[dab(Vec2::splat(0.25))]).unwrap();
        let first_map = first.alpha.clone();
        drop(first);

        let mut second = gpu.renderer.start_gpu_brush(&gpu.device, &gpu.queue, input()).unwrap();
        let cleared = second.read_alpha(&first_tiles).unwrap();
        let second_dab = dab(Vec2::splat(0.7));
        let second_tiles = second.append_uv(&[second_dab]).unwrap();
        let actual = second.read_alpha(&second_tiles).unwrap();
        let mut cpu = StrokeCanvas::new(size, size);
        let shape = Shape::new(BrushAlpha::Round, None, None, BrushSettings::default().alpha_params);
        rasterize_uv(&mut cpu, &uv, shape, &[second_dab]);

        assert!(second.alpha == first_map, "the second stroke reuses the first one's map");
        assert_eq!(cleared.allocated().count(), 0, "the reused map starts without the old coverage");
        assert_alpha_pattern(&cpu.alpha, &actual, BrushAlpha::Round, "reused map");
    }

    #[test]
    fn a_brush_append_retries_scratch_allocation_after_releasing_inputs() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let Some(mut gpu) = Headless::for_required_tests() else { return };
        let size = 128;
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let uv = Arc::new(UvGBuffer::new(&mesh, 0, size, size).unwrap());
        let settings = BrushSettings::default();
        let mut stroke = gpu
            .renderer
            .start_gpu_brush(
                &gpu.device,
                &gpu.queue,
                BrushInput {
                    bvh: Arc::new(Bvh::new(&mesh)),
                    mesh,
                    uv: uv.clone(),
                    material: 0,
                    depth: None,
                    settings: settings.clone(),
                    alpha_image: None,
                    stencil: None,
                    limit: None,
                    clone: None,
                    smudge: None,
                },
            )
            .unwrap();
        let releases = Arc::new(AtomicUsize::new(0));
        stroke.set_release_inputs(Arc::new({
            let releases = releases.clone();
            move || {
                releases.fetch_add(1, Ordering::Relaxed);
            }
        }));
        let dab = UvStamp { clip: None, center: Vec2::splat(0.5), radius: 0.2, angle: 0.0, flow: 0.5, hardness: 0.7, seed: 0, source: None };
        stroke.failing_scratch_allocations = 1;

        let tiles = stroke.append_uv(&[dab]).unwrap();
        let actual = stroke.read_alpha(&tiles).unwrap();
        let mut cpu = StrokeCanvas::new(size, size);
        let shape = Shape::new(BrushAlpha::Round, None, None, settings.alpha_params);
        rasterize_uv(&mut cpu, &uv, shape, &[dab]);

        assert_eq!(releases.load(Ordering::Relaxed), 1);
        assert_alpha_pattern(&cpu.alpha, &actual, BrushAlpha::Round, "retried brush append");
    }

    #[test]
    fn procedural_alphas_keep_their_seeded_patterns_in_both_views() {
        let Ok(mut gpu) = Headless::new() else { return };
        let size = 128;
        let mesh = Arc::new(primitives::plane(1.0, 4));
        let bvh = Arc::new(Bvh::new(&mesh));
        let uv = Arc::new(UvGBuffer::new(&mesh, 0, size, size).unwrap());
        for alpha in [BrushAlpha::Spray, BrushAlpha::Grunge, BrushAlpha::Cloud, BrushAlpha::Star, BrushAlpha::Streaks] {
            for (seed, invert) in [(19, false), (37, true)] {
                let mut settings = BrushSettings { alpha, backface_culling: false, ..Default::default() };
                settings.alpha_params.size_x = 0.75;
                settings.alpha_params.size_y = 0.9;
                settings.alpha_params.contrast = 1.3;
                settings.alpha_params.rotation = -27.0;
                settings.alpha_params.invert = invert;
                let shape = Shape::new(alpha, None, None, settings.alpha_params);
                let input = || BrushInput {
                    mesh: mesh.clone(),
                    bvh: bvh.clone(),
                    uv: uv.clone(),
                    material: 0,
                    depth: None,
                    settings: settings.clone(),
                    alpha_image: None,
                    stencil: None,
                    limit: None,
                    clone: None,
                    smudge: None,
                };

                let uv_dab = UvStamp { clip: None, center: Vec2::splat(0.48), radius: 0.29, angle: 35.0, flow: 0.8, hardness: 0.6, seed, source: None };
                let mut cpu = StrokeCanvas::new(size, size);
                rasterize_uv(&mut cpu, &uv, shape, &[uv_dab]);
                let mut stroke = gpu.renderer.start_gpu_brush(&gpu.device, &gpu.queue, input()).unwrap();
                let tiles = stroke.append_uv(&[uv_dab]).unwrap();
                let actual = stroke.read_alpha(&tiles).unwrap();
                assert_alpha_pattern(&cpu.alpha, &actual, alpha, "2D");

                let world_dab = Stamp {
                    center: Vec3::new(-0.03, 0.0, 0.02),
                    normal: Vec3::Y,
                    tangent: Vec3::X,
                    bitangent: Vec3::Z,
                    radius: 0.29,
                    flow: 0.8,
                    hardness: 0.6,
                    depth: 1.0,
                    seed,
                    source: None,
                };
                let context = RasterCtx {
                    mesh: &mesh,
                    bvh: &bvh,
                    gbuf: &uv,
                    material: 0,
                    depth: None,
                    eye: Vec3::Y,
                    backface_culling: false,
                    angle_fade: settings.angle_fade,
                    shape,
                };
                let mut cpu = StrokeCanvas::new(size, size);
                rasterize(&mut cpu, &context, &[world_dab]);
                let mut stroke = gpu.renderer.start_gpu_brush(&gpu.device, &gpu.queue, input()).unwrap();
                let tiles = stroke.append_world(&[world_dab]).unwrap();
                let actual = stroke.read_alpha(&tiles).unwrap();
                assert_alpha_pattern(&cpu.alpha, &actual, alpha, "3D");
            }
        }
    }

    fn assert_alpha_pattern(cpu: &TileImage, gpu: &TileImage, alpha: BrushAlpha, view: &str) {
        let (mut covered, mut differing) = (0, 0);
        for y in 0..cpu.height() {
            for x in 0..cpu.width() {
                let expected = cpu.get(x, y)[0];
                let observed = gpu.get(x, y)[0];
                covered += usize::from(expected != 0 || observed != 0);
                differing += usize::from(expected.abs_diff(observed) > 128);
            }
        }
        assert!(covered > 0, "{alpha:?} must stamp in {view}");

        // Quantized barycentrics can move an edge texel across the spray threshold
        assert!(differing * 100 <= covered, "{alpha:?} in {view}: {differing}/{covered} alpha values differ");
    }

    fn world_brush_coverage(gpu: &mut Headless, mesh: Mesh, settings: BrushSettings, camera: Option<OrbitCamera>, dabs: &[Stamp]) -> (TileImage, TileImage) {
        world_tip_coverage(gpu, mesh, settings, None, camera, dabs)
    }

    /// [`world_brush_coverage`] with the settings' library alpha or an image tip on both sides
    fn world_tip_coverage(
        gpu: &mut Headless,
        mesh: Mesh,
        settings: BrushSettings,
        alpha_image: Option<Arc<ImageRes>>,
        camera: Option<OrbitCamera>,
        dabs: &[Stamp],
    ) -> (TileImage, TileImage) {
        let size = 128;
        let library = settings.library_alpha_image();
        let mesh = Arc::new(mesh);
        let bvh = Arc::new(Bvh::new(&mesh));
        let uv = Arc::new(UvGBuffer::new(&mesh, 0, size, size).unwrap());
        let depth = camera.map(|camera| Arc::new(EyeDepth::render(&mesh, &camera, size, size)));
        let context = RasterCtx {
            mesh: &mesh,
            bvh: &bvh,
            gbuf: &uv,
            material: 0,
            depth: depth.as_deref(),
            eye: depth.as_ref().map_or(Vec3::ZERO, |depth| depth.eye),
            backface_culling: settings.backface_culling,
            angle_fade: settings.angle_fade,
            shape: Shape::new(settings.alpha, alpha_image.as_deref(), library.as_deref(), settings.alpha_params),
        };
        let mut cpu = StrokeCanvas::new(size, size);
        rasterize(&mut cpu, &context, dabs);

        let input = BrushInput { mesh, bvh, uv, material: 0, depth, settings, alpha_image, stencil: None, limit: None, clone: None, smudge: None };
        let mut stroke = gpu.renderer.start_gpu_brush(&gpu.device, &gpu.queue, input).unwrap();
        let tiles = stroke.append_world(dabs).unwrap();
        (cpu.alpha, stroke.read_alpha(&tiles).unwrap())
    }

    #[test]
    fn tilted_world_dab_coverage_is_independent_of_uv_tile_placement() {
        let Ok(mut gpu) = Headless::new() else { return };
        let one_over_sqrt3 = 1.0 / 3.0_f32.sqrt();
        let one_over_sqrt6 = 1.0 / 6.0_f32.sqrt();
        let dab = Stamp {
            center: Vec3::ZERO,
            normal: Vec3::new(one_over_sqrt3, 2.0 * one_over_sqrt6, 0.0),
            tangent: Vec3::new(one_over_sqrt3, -one_over_sqrt6, std::f32::consts::FRAC_1_SQRT_2),
            bitangent: Vec3::new(one_over_sqrt3, -one_over_sqrt6, -std::f32::consts::FRAC_1_SQRT_2),
            radius: 1.0,
            flow: 1.0,
            hardness: 0.98,
            depth: 1.0,
            seed: 0,
            source: None,
        };

        // The second island fits in the rotated dab, but lies outside the old 1.42-radius world box
        let positions =
            [Vec3::ZERO, Vec3::X * 1.6].into_iter().flat_map(|center| [center, center + Vec3::X * 0.01, center + Vec3::Y * 0.01]).collect::<Vec<_>>();
        for far_island_x in [24, 88] {
            let uvs = [8.0, far_island_x as f32]
                .into_iter()
                .flat_map(|x| [Vec2::new(x, 8.0), Vec2::new(x + 8.0, 8.0), Vec2::new(x, 16.0)].map(|uv| uv / 128.0))
                .collect();
            let mesh = Mesh::from_parts(positions.clone(), Some(vec![dab.normal; 6]), uvs, vec![0, 1, 2, 3, 4, 5], "Tilted islands").unwrap();
            let settings = BrushSettings { alpha: BrushAlpha::Square, backface_culling: false, ..Default::default() };
            let (cpu, actual) = world_brush_coverage(&mut gpu, mesh, settings, None, &[dab]);
            let expected = cpu.get(far_island_x + 2, 10)[0];
            assert!(expected > 0, "the dab reaches the far island at UV x={far_island_x}");
            assert_eq!(actual.get(far_island_x + 2, 10)[0], expected, "GPU coverage at UV x={far_island_x}");
        }
    }

    #[test]
    fn cancelled_surface_normal_uses_each_dabs_normal() {
        let Ok(mut gpu) = Headless::new() else { return };
        let mesh = Mesh::from_parts(
            vec![Vec3::new(-0.25, -0.25, 0.0), Vec3::new(0.75, -0.25, 0.0), Vec3::new(-0.25, 0.75, 0.0)],
            Some(vec![Vec3::Z, Vec3::NEG_Z, Vec3::NEG_Z]),
            [Vec2::new(16.5, 16.5), Vec2::new(80.5, 16.5), Vec2::new(16.5, 80.5)].map(|uv| uv / 128.0).to_vec(),
            vec![0, 1, 2],
            "Opposing normals",
        )
        .unwrap();
        let front = Stamp {
            center: Vec3::ZERO,
            normal: Vec3::Z,
            tangent: Vec3::X,
            bitangent: Vec3::Y,
            radius: 1.0,
            flow: 0.5,
            hardness: 0.9,
            depth: 1.0,
            seed: 0,
            source: None,
        };
        let back = Stamp { normal: Vec3::NEG_Z, bitangent: Vec3::NEG_Y, ..front };
        let settings = BrushSettings { backface_culling: true, ..Default::default() };
        let camera = OrbitCamera { pitch: 0.0, ..OrbitCamera::default() };
        let (cpu, actual) = world_brush_coverage(&mut gpu, mesh, settings, Some(camera), &[back, front]);

        // Exact weights (1/2, 1/4, 1/4) cancel here. Only the front-facing dab should paint
        let expected = cpu.get(32, 32)[0];
        assert!(expected > 0 && expected < u16::MAX);
        assert_eq!(actual.get(32, 32)[0], expected);
    }

    /// Coverage within one 8-bit step, except visibility decisions flipped on at most 0.1 % of
    /// the covered texels.
    fn assert_coverage_matches(cpu: &TileImage, gpu: &TileImage, label: &str) {
        const EIGHT_BIT_STEP: u16 = 257;
        let (mut covered, mut differing) = (0, 0);
        for y in 0..cpu.height() {
            for x in 0..cpu.width() {
                let (expected, observed) = (cpu.get(x, y)[0], gpu.get(x, y)[0]);
                covered += usize::from(expected != 0 || observed != 0);
                differing += usize::from(expected.abs_diff(observed) > EIGHT_BIT_STEP);
            }
        }
        assert!(covered > 0, "{label}: nothing painted");
        assert!(differing * 1000 <= covered, "{label}: {differing}/{covered} texels differ");
    }

    #[test]
    fn symmetry_copies_see_the_texel_from_their_source_stamp() {
        use texturecraft_geom::glam::Mat3;
        use texturecraft_paint::StampSource;

        let Ok(mut gpu) = Headless::new() else { return };
        let camera = OrbitCamera { pitch: 1.2, ..OrbitCamera::default() };

        // A stroke and its copy across the X plane, with culling and the camera's visibility
        let mirror_x = StampSource { origin: Vec3::ZERO, to_source: Mat3::from_diagonal(Vec3::new(-1.0, 1.0, 1.0)) };
        let stroke = Stamp {
            center: Vec3::new(-0.25, 0.0, 0.1),
            normal: Vec3::Y,
            tangent: Vec3::X,
            bitangent: Vec3::Z,
            radius: 0.15,
            flow: 0.8,
            hardness: 0.7,
            depth: 1.0,
            seed: 3,
            source: None,
        };
        let copy = Stamp { center: Vec3::new(0.25, 0.0, 0.1), tangent: Vec3::NEG_X, bitangent: Vec3::Y.cross(Vec3::NEG_X), source: Some(mirror_x), ..stroke };
        let settings = BrushSettings { backface_culling: true, ..Default::default() };
        let (cpu, actual) = world_brush_coverage(&mut gpu, primitives::plane(1.0, 4), settings.clone(), Some(camera), &[stroke, copy]);
        assert_coverage_matches(&cpu, &actual, "mirrored plane");
        assert!(actual.get(96, 77)[0] > 0, "the copy paints across the plane");

        // A copy whose source faces away from the camera paints nothing, though its own texels face it
        let mirror_y = StampSource { origin: Vec3::ZERO, to_source: Mat3::from_diagonal(Vec3::new(1.0, -1.0, 1.0)) };
        let away = Stamp { center: Vec3::new(0.25, 0.0, 0.1), source: Some(mirror_y), ..stroke };
        let (cpu, actual) = world_brush_coverage(&mut gpu, primitives::plane(1.0, 4), settings.clone(), Some(camera), &[stroke, away]);
        assert_coverage_matches(&cpu, &actual, "copy of a back face");
        assert_eq!(actual.get(96, 77)[0], 0, "the copy sees the texel from its back-facing source");

        // A copy whose source point lies under another surface, inside the stamp depth
        let corners = [Vec3::new(-1.0, 0.03, -1.0), Vec3::new(1.0, 0.03, -1.0), Vec3::new(1.0, 0.03, 1.0), Vec3::new(-1.0, 0.03, 1.0)];
        let source_corners = corners.map(|point| Vec3::new(point.x, -0.02, point.z));
        let uvs = [Vec2::ZERO, Vec2::X, Vec2::ONE, Vec2::Y].into_iter().chain([Vec2::ZERO; 4]).collect();
        let indices = [0, 2, 1, 0, 3, 2, 4, 6, 5, 4, 7, 6].to_vec();
        let mesh = Mesh::from_parts(corners.into_iter().chain(source_corners).collect(), None, uvs, indices, "Asymmetric mirror").unwrap();
        let copy = Stamp { center: Vec3::new(0.0, 0.03, 0.0), radius: 0.3, flow: 1.0, hardness: 0.9, source: Some(mirror_y), ..stroke };
        let looking_down = OrbitCamera { pitch: 1.45, ..OrbitCamera::default() };
        let settings = BrushSettings { backface_culling: false, ..settings };
        let (cpu, actual) = world_brush_coverage(&mut gpu, mesh, settings, Some(looking_down), &[copy]);
        assert_coverage_matches(&cpu, &actual, "source behind its surface");
        assert!(actual.get(64, 64)[0] > 0, "the copy paints the visible texel");
    }

    /// A library alpha is generated on the GPU at the texture set's side (past the CPU image's
    /// 512 texels), not at a fixed size
    #[test]
    fn a_library_tip_is_generated_at_the_sets_side() {
        let Some(mut gpu) = Headless::for_required_tests() else { return };
        let size = 2048;
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let bvh = Arc::new(Bvh::new(&mesh));
        let uv = Arc::new(UvGBuffer::new(&mesh, 0, size, size).unwrap());
        let settings = BrushSettings { alpha_library: Some("scratches".into()), size: 0.5, ..Default::default() };
        let input = || BrushInput {
            mesh: mesh.clone(),
            bvh: bvh.clone(),
            uv: uv.clone(),
            material: 0,
            depth: None,
            settings: settings.clone(),
            alpha_image: None,
            stencil: None,
            limit: None,
            clone: None,
            smudge: None,
        };

        // A failed start keeps no tip its error may have left invalid: the retry generates it
        gpu.renderer.fail_next_gpu_attempts(1);
        assert!(gpu.renderer.start_gpu_brush(&gpu.device, &gpu.queue, input()).is_err());
        assert_eq!(gpu.renderer.library_tip_side(), None);
        gpu.renderer.start_gpu_brush(&gpu.device, &gpu.queue, input()).unwrap();

        assert_eq!(gpu.renderer.library_tip_side(), Some(size.min(gpu.device.limits().max_texture_dimension_2d)));
        assert_eq!(brush_pipeline::library_tip_side(0.05, (size, size), u32::MAX), 512, "a small brush keeps the CPU image's side");
        assert_eq!(brush_pipeline::library_tip_side(0.5, (8192, 4096), 4096), 4096, "the device's texture side bounds the tip");
    }

    /// A failed start drops the surface covers and the mesh buffers it allocated: the retry allocates them again
    #[test]
    fn a_failed_start_keeps_no_surface_covers_or_mesh_buffers() {
        let Some(mut gpu) = Headless::for_required_tests() else { return };
        let wall = |shift: f32| [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)].map(|(x, y)| Vec3::new(x + shift, y, 0.0));
        let uvs = [(0.1, 0.9), (0.9, 0.9), (0.1, 0.1), (0.9, 0.1)].map(|(u, v)| Vec2::new(u, v));
        let mesh = Arc::new(
            Mesh::from_parts(
                wall(0.0).into_iter().chain(wall(4.0)).collect(),
                None,
                uvs.into_iter().chain(uvs).collect(),
                vec![0, 1, 2, 2, 1, 3, 4, 5, 6, 6, 5, 7],
                "Walls",
            )
            .unwrap(),
        );
        let (bvh, uv) = (Arc::new(Bvh::new(&mesh)), Arc::new(UvGBuffer::new(&mesh, 0, 64, 64).unwrap()));
        assert!(uv.shared_surfaces);
        let input = || BrushInput {
            mesh: mesh.clone(),
            bvh: bvh.clone(),
            uv: uv.clone(),
            material: 0,
            depth: None,
            settings: BrushSettings::default(),
            alpha_image: None,
            stencil: None,
            limit: None,
            clone: None,
            smudge: None,
        };

        gpu.renderer.fail_next_gpu_attempts(1);
        assert!(gpu.renderer.start_gpu_brush(&gpu.device, &gpu.queue, input()).is_err());
        assert!(!gpu.renderer.has_brush_covers(), "the failed start's covers are dropped");
        assert!(!gpu.renderer.has_brush_rays(), "the failed start's mesh buffers are dropped");
        gpu.renderer.start_gpu_brush(&gpu.device, &gpu.queue, input()).unwrap();
        assert!(gpu.renderer.has_brush_covers(), "a started brush keeps its covers for the next stroke");
        assert!(gpu.renderer.has_brush_rays(), "a started brush keeps its mesh buffers for the next stroke");
    }

    #[test]
    fn symmetry_copies_paint_library_and_image_tips_like_the_cpu() {
        use texturecraft_geom::glam::Mat3;
        use texturecraft_paint::StampSource;

        let Ok(mut gpu) = Headless::new() else { return };
        let camera = OrbitCamera { pitch: 1.2, ..OrbitCamera::default() };
        let mirror_x = StampSource { origin: Vec3::ZERO, to_source: Mat3::from_diagonal(Vec3::new(-1.0, 1.0, 1.0)) };
        let stroke = Stamp {
            center: Vec3::new(-0.25, 0.0, 0.1),
            normal: Vec3::Y,
            tangent: Vec3::X,
            bitangent: Vec3::Z,
            radius: 0.2,
            flow: 0.8,
            hardness: 0.7,
            depth: 1.0,
            seed: 3,
            source: None,
        };
        let copy = Stamp { center: Vec3::new(0.25, 0.0, 0.1), tangent: Vec3::NEG_X, bitangent: Vec3::Y.cross(Vec3::NEG_X), source: Some(mirror_x), ..stroke };
        let letter = BrushSettings { alpha_library: Some("letter_f".into()), ..Default::default() };
        let (black, white) = ([0.0, 0.0, 0.0, 1.0], [1.0; 4]);
        let corner = Arc::new(ImageRes::new(2, 2, vec![black, white, white, white], false));

        let (cpu, actual) = world_tip_coverage(&mut gpu, primitives::plane(1.0, 4), letter, None, Some(camera), &[stroke, copy]);
        assert_coverage_matches(&cpu, &actual, "mirrored library tip");
        let (cpu, actual) = world_tip_coverage(&mut gpu, primitives::plane(1.0, 4), BrushSettings::default(), Some(corner), Some(camera), &[stroke, copy]);
        assert_coverage_matches(&cpu, &actual, "mirrored image tip");
    }

    /// Two walls 4 apart with the same UVs: a dab on either wall paints the texels it covers,
    /// whichever wall owns them in the G-buffer, as the CPU raster does.
    #[test]
    fn world_dabs_paint_every_surface_sharing_the_texels() {
        let Some(mut gpu) = Headless::for_required_tests() else { return };
        let wall = |shift: f32| [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)].map(|(x, y)| Vec3::new(x + shift, y, 0.0));
        let uvs = [(0.1, 0.9), (0.9, 0.9), (0.1, 0.1), (0.9, 0.1)].map(|(u, v)| Vec2::new(u, v));
        let mesh = Mesh::from_parts(
            wall(0.0).into_iter().chain(wall(4.0)).collect(),
            Some(vec![Vec3::Z; 8]),
            uvs.into_iter().chain(uvs).collect(),
            vec![0, 1, 2, 2, 1, 3, 4, 5, 6, 6, 5, 7],
            "Walls sharing UVs",
        )
        .unwrap();
        assert!(UvGBuffer::new(&mesh, 0, 128, 128).unwrap().shared_surfaces);

        let dab = |center: Vec3| Stamp {
            center,
            normal: Vec3::Z,
            tangent: Vec3::X,
            bitangent: Vec3::Y,
            radius: 0.3,
            flow: 0.8,
            hardness: 0.5,
            depth: 1.0,
            seed: 0,
            source: None,
        };
        let settings = BrushSettings { backface_culling: false, ..Default::default() };
        let (cpu, actual) = world_brush_coverage(&mut gpu, mesh, settings, None, &[dab(Vec3::new(-0.5, 0.3, 0.0)), dab(Vec3::new(4.5, -0.3, 0.0))]);

        // One of the two spots lies on texels the other wall owns
        for (x, y) in [(38, 48), (89, 79)] {
            let expected = cpu.get(x, y)[0];
            assert!(expected > 0, "the CPU paints the spot at texel ({x}, {y})");
            assert!(actual.get(x, y)[0].abs_diff(expected) <= 257, "GPU {} vs CPU {expected} at texel ({x}, {y})", actual.get(x, y)[0]);
        }
        assert_coverage_matches(&cpu, &actual, "walls sharing UVs");
    }

    #[test]
    fn world_stroke_stamp_blending_paints_both_sides_of_a_uv_seam() {
        let Ok(mut gpu) = Headless::new() else { return };
        let positions = vec![
            Vec3::new(-1.0, 0.0, -1.0),
            Vec3::new(0.0, 0.0, -1.0),
            Vec3::new(-1.0, 0.0, 1.0),
            Vec3::new(0.0, 0.0, 1.0),
            Vec3::new(0.0, 0.0, -1.0),
            Vec3::new(1.0, 0.0, -1.0),
            Vec3::new(0.0, 0.0, 1.0),
            Vec3::new(1.0, 0.0, 1.0),
        ];
        let uvs = [[0.05, 0.35], [0.65, 0.95]].into_iter().flat_map(|us| [0.1, 0.9].into_iter().flat_map(move |v| us.map(|u| Vec2::new(u, v)))).collect();
        let mesh = Arc::new(Mesh::from_parts(positions, Some(vec![Vec3::Y; 8]), uvs, vec![0, 2, 1, 1, 2, 3, 4, 6, 5, 5, 6, 7], "Seam").unwrap());
        let camera = OrbitCamera { pitch: 1.2, ..OrbitCamera::default() };
        let bvh = Arc::new(Bvh::new(&mesh));
        let uv = Arc::new(UvGBuffer::new(&mesh, 0, 128, 128).unwrap());
        let depth = Arc::new(EyeDepth::render(&mesh, &camera, 128, 128));
        let dab = Stamp {
            center: Vec3::ZERO,
            normal: Vec3::Y,
            tangent: Vec3::X,
            bitangent: Vec3::Z,
            radius: 0.2,
            flow: 0.5,
            hardness: 0.8,
            depth: 1.0,
            seed: 0,
            source: None,
        };
        let pixel_coverage = [StampBlending::Lighten, StampBlending::Normal, StampBlending::Add].map(|stamp_blending| {
            // Every mode sees the same stamp on each island across separate GPU dispatches
            let input = BrushInput {
                bvh: bvh.clone(),
                uv: uv.clone(),
                depth: Some(depth.clone()),
                mesh: mesh.clone(),
                material: 0,
                settings: BrushSettings { stamp_blending, ..BrushSettings::default() },
                alpha_image: None,
                stencil: None,
                limit: None,
                clone: None,
                smudge: None,
            };
            let mut stroke = gpu.renderer.start_gpu_brush(&gpu.device, &gpu.queue, input).unwrap();
            let tiles = stroke.append_world(&[dab]).unwrap();
            let first = stroke.read_alpha(&tiles).unwrap();
            stroke.append_world(&[dab]).unwrap();
            let second = stroke.read_alpha(&tiles).unwrap();
            for x in [42, 85] {
                let single = first.get(x, 64)[0];
                assert!(single > 0, "both islands receive the same dab");
                let a = texturecraft_texel::from_u16(single);
                let expected = texturecraft_texel::to_u16(stamp_blending.accumulate(a, dab.flow));
                let blended = second.get(x, 64)[0];
                assert!(blended.abs_diff(expected) <= 1, "GPU {stamp_blending:?}: {blended} differs from {expected}");
            }
            assert_eq!(second.get(64, 64)[0], 0, "the gap between islands stays clear");
            assert_eq!(second.get(20, 64)[0], 0, "paint stays near the seam on the surface");
            second.get(42, 64)[0]
        });
        let [lighten, normal, add] = pixel_coverage;
        assert!(lighten < normal && normal < add);
    }
}
