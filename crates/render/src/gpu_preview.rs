//! Small material pictures (shelf and orb previews, layer thumbnails, the material overview)
//! composited on the GPU by a renderer of their own, so they never touch the viewport's texture
//! sets.
//!
//! A preview is prepared first ([`PreparedPreview`]: the layer program compiled on the CPU, no
//! renderer needed) and then run on the preview renderer ([`PreviewCompositor::run`]). An
//! asynchronous compositor compiles new pipelines on worker threads and answers "not yet" until
//! they are ready, so a caller sharing the compositor behind a lock holds it only while it
//! composites, never while the CPU compiles the program or the GPU compiles pipelines.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use texturecraft_compose::{BakedMaps, DisplayKind, ImageStore, PixelStore, ThumbOutput};
use texturecraft_core::Project;
use texturecraft_geom::{Mesh, UvGBuffer};

use crate::gpu_composite::{CompositeProgram, GPU_PIPELINES_PENDING};
use crate::renderer::Renderer;

mod histogram;
mod preview_inputs;
pub use preview_inputs::PreviewInputs;

mod preview_failure;
pub use preview_failure::PreviewFailure;

mod output;
use output::Output;

mod prepared_preview;
pub use prepared_preview::PreparedPreview;

mod preview_result;
pub use preview_result::PreviewResult;

mod preview_compositor;
pub use preview_compositor::PreviewCompositor;

mod preview_copies;
use preview_copies::PreviewCopies;

/// The display maps' size and each map's bytes
pub type DisplayMaps = ((u32, u32), Vec<Vec<u8>>);

/// Run `prepared` until its pipelines are ready: `run` composites once (taking the caller's
/// lock only for that) and answers None while the pipelines still compile. Once `cancel` is
/// set, it stops before the next composite.
pub fn run_until_ready(
    prepared: &PreparedPreview,
    cancel: Option<&AtomicBool>,
    mut run: impl FnMut(&PreparedPreview) -> Result<Option<PreviewResult>, PreviewFailure>,
) -> Result<PreviewResult, PreviewFailure> {
    loop {
        if cancel.is_some_and(|cancel| cancel.load(Ordering::Acquire)) {
            return Err(PreviewFailure::Cancelled);
        }

        if let Some(result) = run(prepared)? {
            return Ok(result);
        }

        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

fn refused(reason: &str) -> PreviewFailure {
    PreviewFailure::Refused(reason.to_string())
}

#[cfg(test)]
thread_local! {
    /// Tests: the next preview renderer setup fails on the device
    static FAIL_SETUP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use texturecraft_compose::{Composite, Inputs, all_tiles, composite_tiles, tile_bytes};
    use texturecraft_compose::{ThumbPlan, ThumbTarget, thumb};
    use texturecraft_core::{
        AoMixing, Channel, Effect, EffectKind, Fill, Filter, Layer, LayerKind, Mask, MaskBackground, Procedural, ProceduralKind, Source, TextureSet,
    };
    use texturecraft_geom::primitives;
    use texturecraft_texel::TILE;

    use super::*;

    /// A procedural fill with a blur over it, the kind of material the shelf previews show
    pub(super) fn material(size: u32) -> Project {
        let mut project = Project::new("preview", "");
        project.texture_sets.push(TextureSet::new("preview", 0, size));
        let mut fill = Fill::default();
        let clouds = Source::Procedural {
            pattern: Procedural { scale: 2.0, ..Procedural::new(ProceduralKind::Clouds) },
            low: [0.1; 3],
            high: [0.9, 0.5, 0.2],
            ramp: Vec::new(),
        };
        fill.sources.insert(Channel::BaseColor, clouds);
        let channels = [Channel::BaseColor, Channel::Metallic, Channel::Roughness, Channel::Height];
        let mut layer = Layer::new(project.alloc_id(), "sample", LayerKind::Fill(fill), &channels);
        layer.content_effects.push(Effect::new(project.alloc_id(), EffectKind::Filter(Filter::Invert)));
        project.insert_layer(0, layer, None, false).unwrap();
        project
    }

    #[test]
    fn interleaved_overviews_and_thumbnails_finish_under_a_shared_surface_budget() {
        let Some(gpu) = crate::headless::Headless::for_required_tests() else { return };
        let size = 2048;
        let plane = primitives::plane(1.0, 1);
        let mut mesh = plane.clone();
        mesh.append(&plane).unwrap();
        let mesh = Arc::new(mesh);
        let mut project = Project::new("Previews", "");
        let colors = [[0.9, 0.1, 0.1], [0.1, 0.1, 0.9]];
        for (ts, color) in colors.into_iter().enumerate() {
            project.texture_sets.push(TextureSet::new("Plane", ts, size));
            let checker = Source::Procedural { pattern: Procedural::new(ProceduralKind::Checker), low: color.map(|v| v * 0.5), high: color, ramp: Vec::new() };
            let projection = texturecraft_core::Projection::Triplanar {
                scale: 1.0,
                sharpness: 6.0,
                offset: [0.0; 3],
                uv: Default::default(),
                projector: Default::default(),
            };
            let mut fill = Fill { projection, ..Fill::default() };
            fill.sources.insert(Channel::BaseColor, checker);
            let layer = Layer::new(project.alloc_id(), "Checker", LayerKind::Fill(fill), &[Channel::BaseColor]);
            project.insert_layer(ts, layer, None, false).unwrap();
        }

        let grids = [0, 1].map(|ts| Arc::new(UvGBuffer::new(&mesh, ts, size, size).unwrap()));
        let (pixels, baked, images) = (PixelStore::default(), BakedMaps::default(), ImageStore::default());
        let inputs = |ts: usize, shift| PreviewInputs {
            project: &project,
            ts,
            pixels: &pixels,
            mesh: &mesh,
            gbuf: &grids[ts],
            baked: &baked,
            images: &images,
            shift,
            padding: None,
        };
        let mut compositor = PreviewCompositor::asynchronous();
        compositor.set_memory_budget(crate::gpu_memory::GpuMemoryBudget::from_megabytes(16));
        let overview = PreparedPreview::maps(&inputs(0, 4), &[DisplayKind::BaseColor]).unwrap();
        let bytes = |result| match result {
            PreviewResult::Maps((_, mut maps)) => maps.remove(0),
            PreviewResult::Thumbnail(_, _, rgba) => rgba,
            PreviewResult::Histogram(_) => panic!("these jobs make display maps and thumbnails"),
        };

        for shift in [4, 5] {
            let thumb = PreparedPreview::thumbnail(&inputs(1, shift), ThumbOutput::Composite(Channel::BaseColor)).unwrap();
            let jobs = [&overview, &thumb];
            let expected = jobs.map(|job| bytes(run_until_ready(job, None, |job| compositor.run(&gpu.device, &gpu.queue, job)).unwrap()));
            assert!(expected[0] != expected[1]);
            compositor.renderer.as_mut().unwrap().release_all_composite_inputs();

            let mut results = [None, None];
            let slices = (size as usize * size as usize * 8).div_ceil(crate::gpu_memory::StagingBudget::BYTES);
            for _ in 0..jobs.len() * (slices + 1) {
                gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                for (job, result) in jobs.iter().zip(&mut results) {
                    if result.is_none() {
                        *result = compositor.run(&gpu.device, &gpu.queue, job).unwrap().map(bytes);
                    }
                }
                if results.iter().all(Option::is_some) {
                    break;
                }
            }

            assert!(results == expected.map(Some), "overlapping previews must reach the pixels they produced in isolation at shift {shift}");
        }
    }

    /// The GPU preview's display maps match the CPU composite the previews used before
    #[test]
    fn a_preview_composites_on_the_gpu_as_the_cpu_does() {
        let Some(gpu) = crate::headless::Headless::for_required_tests() else { return };
        let size = 2 * TILE;
        let project = material(size);
        let mesh = Arc::new(primitives::sphere(1.0, 32, 16));
        let gbuf = Arc::new(UvGBuffer::new(&mesh, 0, size, size).unwrap());
        let (pixels, baked, images) = (PixelStore::default(), BakedMaps::default(), ImageStore::default());
        let inputs =
            PreviewInputs { project: &project, ts: 0, pixels: &pixels, mesh: &mesh, gbuf: &gbuf, baked: &baked, images: &images, shift: 0, padding: None };
        let kinds = [DisplayKind::BaseColor, DisplayKind::Orm, DisplayKind::Height];

        let mut compositor = PreviewCompositor::default();
        let (_, maps) = compositor.display_maps(&gpu.device, &gpu.queue, &inputs, &kinds).unwrap();

        let cpu_inputs = Inputs {
            project: &project,
            ts: 0,
            mesh: &mesh,
            gbuf: &gbuf,
            pixels: &pixels,
            baked: &baked,
            block_scales: project.texture_sets[0].block_scales(),
            preview: None,
            images: &images,
            bounds: mesh.bounds(),
        };
        let channels: Vec<Channel> = project.texture_sets[0].channels.iter().map(|&(channel, _)| channel).collect();
        let mut cpu = Composite::new(&channels, size);
        let tiles = all_tiles(size, size);
        composite_tiles(&cpu_inputs, &mut cpu, &tiles);
        for (&kind, gpu_map) in kinds.iter().zip(&maps) {
            let bytes = kind.bytes_per_texel();
            assert_eq!(gpu_map.len(), (size * size) as usize * bytes, "{kind:?}");
            let mut differing = 0;
            for &(tx, ty) in &tiles {
                let tile = tile_bytes(&cpu, &baked, AoMixing::Multiply, kind, tx, ty);
                for (y, row) in tile.chunks_exact(TILE as usize * bytes).enumerate() {
                    let start = ((ty * TILE + y as u32) * size + tx * TILE) as usize * bytes;
                    let near = |(g, c): (&u8, &u8)| g.abs_diff(*c) <= 2;
                    differing += usize::from(bytes == 4 && !gpu_map[start..start + row.len()].iter().zip(row).all(near));
                    if bytes == 8 {
                        let half = |b: &[u8]| -> Vec<f32> { b.as_chunks::<2>().0.iter().map(|&h| half::f16::from_le_bytes(h).to_f32()).collect() };
                        let (g, c) = (half(&gpu_map[start..start + row.len()]), half(row));
                        assert!(g.iter().zip(&c).all(|(g, c)| (g - c).abs() <= 1e-2), "{kind:?} row {y} of tile {tx},{ty}");
                    }
                }
            }
            assert!(differing * 200 <= tiles.len() * TILE as usize, "{kind:?}: {differing} rows differ");
        }
    }

    /// Layer thumbnails on the GPU at half the set's size match the CPU thumbnails evaluated on
    /// the set's G-buffer at the texels the GPU reads: a paint layer's content with its coverage
    /// (color and scalar), its painted mask, a folder composited over the channel defaults and a
    /// fill of the channel's default value (opaque)
    #[test]
    fn layer_thumbnails_composite_on_the_gpu_as_the_cpu_does() {
        let Some(gpu) = crate::headless::Headless::for_required_tests() else { return };
        let size = 2 * TILE;
        let channels = [Channel::BaseColor, Channel::Roughness];
        let mut project = Project::new("thumbnails", "");
        project.texture_sets.push(TextureSet::new("thumbnails", 0, size));
        let paint = project.alloc_id();
        let mut layer = Layer::new(paint, "Paint", LayerKind::Paint, &channels);
        let mut mask = Mask::new(MaskBackground::Black);
        let mask_paint = project.alloc_id();
        mask.effects.push(Effect::new(mask_paint, EffectKind::Paint));
        layer.mask = Some(mask);
        project.insert_layer(0, layer, None, false).unwrap();
        let folder = project.alloc_id();
        project.insert_layer(0, Layer::new(folder, "Folder", LayerKind::folder(), &channels), None, false).unwrap();
        let mut fill = Fill::default();
        let clouds = Source::Procedural { pattern: Procedural::new(ProceduralKind::Clouds), low: [0.1; 3], high: [0.9, 0.5, 0.2], ramp: Vec::new() };
        fill.sources.insert(Channel::BaseColor, clouds);
        let filled = project.alloc_id();
        project.insert_layer(0, Layer::new(filled, "Fill", LayerKind::Fill(fill), &channels), Some(folder), true).unwrap();
        let neutral = project.alloc_id();
        project.insert_layer(0, Layer::new(neutral, "Default fill", LayerKind::Fill(Fill::default()), &channels), None, false).unwrap();

        // Paint whose coverage ramps across the set, a mask painted on its left half
        let mut pixels = PixelStore::default();
        let unit = |value: f32| (value.clamp(0.0, 1.0) * 65535.0).round() as u16;
        for y in 0..size {
            for x in 0..size {
                let coverage = x as f32 / size as f32;
                pixels.layer_mut(paint, Channel::BaseColor, (size, size)).set(x, y, &[0.8, 0.3, 0.1, 1.0].map(|v| unit(v * coverage)));
                pixels.layer_mut(paint, Channel::Roughness, (size, size)).set(x, y, &[unit(0.6 * coverage), unit(coverage)]);
                if x < size / 2 {
                    pixels.mask_mut(mask_paint, (size, size)).set(x, y, &[unit(y as f32 / size as f32), u16::MAX]);
                }
            }
        }
        let mesh = Arc::new(primitives::sphere(1.0, 32, 16));
        let gbuf = Arc::new(UvGBuffer::new(&mesh, 0, size, size).unwrap());
        let (baked, images) = (BakedMaps::default(), ImageStore::default());
        let cpu_inputs = Inputs {
            project: &project,
            ts: 0,
            mesh: &mesh,
            gbuf: &gbuf,
            pixels: &pixels,
            baked: &baked,
            block_scales: project.texture_sets[0].block_scales(),
            preview: None,
            images: &images,
            bounds: mesh.bounds(),
        };

        let mut compositor = PreviewCompositor::default();
        let targets = [
            ThumbTarget::Content { layer: paint, channel: Channel::BaseColor },
            ThumbTarget::Content { layer: paint, channel: Channel::Roughness },
            ThumbTarget::Mask { layer: paint },
            ThumbTarget::Content { layer: folder, channel: Channel::BaseColor },
            ThumbTarget::Content { layer: neutral, channel: Channel::Roughness },
        ];
        // Every 2nd texel, and one texel per tile (a 4K set's thumbnail): sampled paint windows
        for (shift, target) in [1, 6].into_iter().flat_map(|shift| targets.map(|target| (shift, target))) {
            let plan = ThumbPlan::new(&project, 0, target).unwrap();
            let inputs = PreviewInputs {
                project: &plan.project,
                ts: 0,
                pixels: &pixels,
                mesh: &mesh,
                gbuf: &gbuf,
                baked: &baked,
                images: &images,
                shift,
                padding: None,
            };
            let (width, height, rgba) = compositor.thumbnail(&gpu.device, &gpu.queue, &inputs, plan.output).unwrap();
            let cpu = thumb::render(&cpu_inputs, target).unwrap();

            assert_eq!((width, height), (size >> shift, size >> shift), "{target:?}");
            let mut differing = 0;
            let mut partly_covered = 0;
            for y in 0..height {
                for x in 0..width {
                    let gpu_texel = &rgba[((y * width + x) * 4) as usize..][..4];
                    let cpu_texel = &cpu.rgba[(((y * size + x) << shift) * 4) as usize..][..4];
                    let same =
                        gpu_texel[3].abs_diff(cpu_texel[3]) <= 2 && (cpu_texel[3] == 0 || gpu_texel.iter().zip(cpu_texel).all(|(g, c)| g.abs_diff(*c) <= 2));
                    differing += usize::from(!same);
                    partly_covered += usize::from(gpu_texel[3] > 0 && gpu_texel[3] < 255);
                }
            }
            assert!(differing * 100 <= (width * height) as usize, "{target:?} at shift {shift}: {differing} texels differ");
            let paint_content = matches!(target, ThumbTarget::Content { layer, .. } if layer == paint);
            assert_eq!(partly_covered > 0, paint_content, "{target:?}: coverage is the paint's alpha");
            assert!(paint_content || rgba.as_chunks::<4>().0.iter().any(|texel| texel[3] == 255), "{target:?}: opaque where covered");
        }
    }

    /// A padding coverage of another size than the set is refused, as a surface of another size
    /// is (banded rows would slice past the grid's end)
    #[test]
    fn a_padding_coverage_of_another_size_is_refused() {
        let project = material(2 * TILE);
        let mesh = Arc::new(primitives::sphere(1.0, 16, 8));
        let gbuf = Arc::new(UvGBuffer::new(&mesh, 0, 2 * TILE, 2 * TILE).unwrap());
        let short = Arc::new(UvGBuffer::new(&mesh, 0, 2 * TILE, TILE).unwrap());
        let (pixels, baked, images) = (PixelStore::default(), BakedMaps::default(), ImageStore::default());
        let inputs =
            |padding| PreviewInputs { project: &project, ts: 0, pixels: &pixels, mesh: &mesh, gbuf: &gbuf, baked: &baked, images: &images, shift: 0, padding };

        let refusal = PreparedPreview::maps(&inputs(Some((&short, 4))), &[DisplayKind::BaseColor]).err();
        assert!(matches!(refusal, Some(PreviewFailure::Refused(reason)) if reason.contains("padding")), "a short coverage grid is refused");
        assert!(PreparedPreview::maps(&inputs(Some((&gbuf, 4))), &[DisplayKind::BaseColor]).is_ok(), "a coverage of the set's size is taken");
    }

    /// A composite that runs out of GPU memory twice is a device error, not a refusal
    #[test]
    fn a_preview_out_of_gpu_memory_is_a_device_error() {
        let Some(gpu) = crate::headless::Headless::for_required_tests() else { return };
        let size = TILE;
        let project = material(size);
        let mesh = Arc::new(primitives::sphere(1.0, 16, 8));
        let gbuf = Arc::new(UvGBuffer::new(&mesh, 0, size, size).unwrap());
        let (pixels, baked, images) = (PixelStore::default(), BakedMaps::default(), ImageStore::default());
        let inputs =
            PreviewInputs { project: &project, ts: 0, pixels: &pixels, mesh: &mesh, gbuf: &gbuf, baked: &baked, images: &images, shift: 0, padding: None };

        let mut compositor = PreviewCompositor::default();
        compositor.fail_next_gpu_attempts(&gpu.device, &gpu.queue, 2);
        let failure = compositor.display_maps(&gpu.device, &gpu.queue, &inputs, &[DisplayKind::BaseColor]).unwrap_err();

        assert!(matches!(failure, PreviewFailure::Device(_)), "{failure:?}");
    }

    /// A renderer setup the GPU fails is a device error, and the next preview starts a new
    /// renderer instead of compositing on the failed one
    #[test]
    fn a_failed_preview_renderer_setup_is_a_device_error() {
        let Some(gpu) = crate::headless::Headless::for_required_tests() else { return };
        let size = TILE;
        let project = material(size);
        let mesh = Arc::new(primitives::sphere(1.0, 16, 8));
        let gbuf = Arc::new(UvGBuffer::new(&mesh, 0, size, size).unwrap());
        let (pixels, baked, images) = (PixelStore::default(), BakedMaps::default(), ImageStore::default());
        let inputs =
            PreviewInputs { project: &project, ts: 0, pixels: &pixels, mesh: &mesh, gbuf: &gbuf, baked: &baked, images: &images, shift: 0, padding: None };

        let mut compositor = PreviewCompositor::default();
        FAIL_SETUP.set(true);
        let failure = compositor.display_maps(&gpu.device, &gpu.queue, &inputs, &[DisplayKind::BaseColor]);
        assert!(matches!(failure, Err(PreviewFailure::Device(_))), "{:?}", failure.map(|_| ()));
        assert!(compositor.renderer.is_none(), "the failed renderer is dropped");
        assert!(compositor.display_maps(&gpu.device, &gpu.queue, &inputs, &[DisplayKind::BaseColor]).is_ok(), "the next preview composites");
    }
}
