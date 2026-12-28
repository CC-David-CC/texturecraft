//! P7, brush and live stroke (plan section 2.6), the compositor side. Owned by the P7 agent; no
//! other package edits this file or `shaders/composite_brush.wgsl`.
//!
//! On the GPU brush: Paint, the Eraser on layers and masks (the ordinary eraser, flagged with
//! `BRUSH_ERASE`), the Projection tool in both views, symmetry copies in both views, path curves,
//! and one device stroke feeding every texture set of its size that draws the layer. A stencil
//! stroke feeds only its own set, because the stencil is sampled at that set's surface. Pickup
//! strokes (Smudge, Clone, Paint with a material pattern) paint their carried values live from
//! the device's textures (`LiveCarried`, `carried_value`). A mask stroke painting an image's gray reads it per
//! texel (`BRUSH_MASK_IMAGE`). Still on the CPU: particle strokes, strokes with a brush alpha
//! image or a library tip, and Polygon Fill, which fills whole triangles into the document
//! pixels in one step with no live stroke to preview or composite.
//!
//! P7 also owns `gpu_brush.rs`, `shaders/brush.wgsl`, crates/engine/src/painting.rs,
//! crates/engine/src/brush_device.rs, `LiveBrush` and `content_paint` in gpu_composite.rs, and
//! the stroke part of `SetCompositor::plan` (the lines before `view_project`).
//!
//! How: a paint operation with a live stroke mode sets `op.ext[2] & BRUSH_OP_BITS`;
//! `painted()` in composite.wgsl then calls `live_brush_paint` (this WGSL file) instead of the
//! premultiplied over. Keep [`uses_shader`] true for every such program.
//!
//! Tables: [`LIBRARY_STILL_ON_CPU`] (no library filter is P7's). The brush cases live in
//! crates/engine and crates/ui-egui tests (see `gpu.rs` mask image stroke test); every port gets
//! a GPU-versus-CPU stroke test during the stroke and after release.

use super::CompositeProgram;
use super::packages::BRUSH_OP_BITS;

/// Library filter ids P7 still leaves on the CPU (see `gpu_composite_packages.rs`).
pub(crate) const LIBRARY_STILL_ON_CPU: &[&str] = &[];

/// The `ext[2]` bit (one of [`BRUSH_OP_BITS`]) of a live paint operation whose stroke erases;
/// `BRUSH_ERASE` in WGSL.
const BRUSH_ERASE: u32 = 0x0100_0000;

/// The `ext[2]` bit of a live mask paint operation that paints an image's gray per texel, read
/// through the side-table word at `ext[0]`; `BRUSH_MASK_IMAGE` in WGSL.
const BRUSH_MASK_IMAGE: u32 = 0x0200_0000;

/// The P7 bits of a live paint operation's `ext[2]`: zero leaves the premultiplied over of
/// `painted()` in composite.wgsl.
pub(super) fn live_paint_bits(erase: bool, mask_image: bool) -> u32 {
    if erase {
        BRUSH_ERASE
    } else if mask_image {
        BRUSH_MASK_IMAGE
    } else {
        0
    }
}

pub(super) const WGSL: &str = include_str!("shaders/composite_brush.wgsl");
/// The same functions without P7's code, for programs that do not use it.
pub(super) const WGSL_STUB: &str = "fn live_brush_paint(layer: Operation, stored: vec4<f32>, m: f32, projected: ProjectedBrush, pixel: vec2<u32>, uv: vec2<f32>) -> vec4<f32> { return stored; }
     fn carried_value(layer: Operation, pixel: vec2<u32>) -> vec4<f32> { return vec4(0.0); }";

/// Whether a program needs the full `composite_brush.wgsl`.
pub(super) fn uses_shader(program: &CompositeProgram) -> bool {
    program.brush_carried.is_some() || program.operations.iter().any(|op| op.ext[2] & BRUSH_OP_BITS != 0)
}

/// P7's vec4 of the band uniform (`params.packages[6]`): a live clone's offset in texels.
pub(super) fn band_uniform(program: &CompositeProgram) -> [u32; 4] {
    let [x, y] = program.brush_carried.as_ref().map_or([0; 2], |carried| carried.offset);
    [x.cast_unsigned(), y.cast_unsigned(), 0, 0]
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::super::oracle::headless;
    use super::super::*;
    use crate::{headless::Headless, readback::Readback};
    use texturecraft_compose::{Composite, Inputs, MaskGray, PaintTarget, StrokePreview, composite_tiles, tile_bytes};
    use texturecraft_core::{Layer, TextureSet};
    use texturecraft_geom::primitives;
    use texturecraft_texel::{to_u16, to_u16_signed};

    /// The live Eraser against the CPU's preview of the same erase, over the whole set and in a
    /// partial update: Base Color under a non-Normal blend and the signed Height of a paint
    /// layer (Height listed only), a content paint effect, and a mask paint effect.
    #[test]
    fn a_live_erase_matches_the_cpu_on_layers_and_masks() {
        let Some(mut gpu) = headless() else { return };
        const SIZE: u32 = TILE;
        let size = (SIZE, SIZE);
        let channels = [Channel::BaseColor, Channel::Height];
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let gbuf = Arc::new(UvGBuffer::new(&mesh, 0, SIZE, SIZE).unwrap());
        let mut project = Project::new("Live erase", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, SIZE));
        let layer_id = project.alloc_id();
        let mut layer = Layer::new(layer_id, "Painted layer", LayerKind::Paint, &channels);
        let base_color = layer.channels.get_mut(&Channel::BaseColor).unwrap();
        base_color.mode = BlendMode::Screen;
        base_color.opacity = 0.7;
        let mut content_paint = Effect::new(project.alloc_id(), EffectKind::Paint);
        content_paint.opacity = 0.75;
        let content_id = content_paint.id;
        layer.content_effects.push(content_paint);
        let mut mask = Mask::new(MaskBackground::White);
        let mask_paint = Effect::new(project.alloc_id(), EffectKind::Paint);
        let mask_id = mask_paint.id;
        mask.effects.push(mask_paint);
        layer.mask = Some(mask);
        project.insert_layer(0, layer, None, false).unwrap();

        let mut pixels = PixelStore::default();
        let color = pixels.layer_mut(layer_id, Channel::BaseColor, size);
        for y in 10..50 {
            for x in 12..54 {
                color.set(x, y, &[to_u16(0.31), to_u16(0.12), to_u16(0.5), to_u16(0.82)]);
            }
        }
        let height = pixels.layer_mut(layer_id, Channel::Height, size);
        for y in 20..60 {
            for x in 6..40 {
                height.set(x, y, &[to_u16_signed(-0.27), to_u16(0.66)]);
            }
        }
        let content_color = pixels.layer_mut(content_id, Channel::BaseColor, size);
        for y in 4..36 {
            for x in 24..62 {
                content_color.set(x, y, &[to_u16(0.05), to_u16(0.4), to_u16(0.3), to_u16(0.6)]);
            }
        }
        let painted_mask = pixels.mask_mut(mask_id, size);
        for y in 30..64 {
            for x in 30..64 {
                painted_mask.set(x, y, &[to_u16(0.2), to_u16(0.9)]);
            }
        }
        let alpha = input_texture(&gpu.device, "test erase stroke", size, 1, wgpu::TextureFormat::R16Uint);
        let mut stroke_alpha = TileImage::new(SIZE, SIZE, 1);
        let mut dense_alpha = vec![0; (SIZE * SIZE) as usize];
        for y in 16..56 {
            for x in 18..58 {
                let value = to_u16(0.15 + 0.02 * (x - 18) as f32);
                stroke_alpha.set(x, y, &[value]);
                dense_alpha[(y * SIZE + x) as usize] = value;
            }
        }
        write_input(&gpu.queue, &alpha, size, (0, 0), &dense_alpha);
        gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[(size, 0)], 1);
        let baked = BakedMaps::default();
        let images = ImageStore::default();
        let partial = CompositeRegion { min: [16, 20], max: [40, 48] };
        let read = |gpu: &Headless, kind: DisplayKind| {
            let texture = gpu.renderer.display_textures()[0][kind as usize];
            Readback::blocking_level(&gpu.device, &gpu.queue, texture, 0).unwrap().2
        };

        // The layer erases its Height only; the content effect every channel it painted
        let height_only = BTreeMap::from([(Channel::Height, [0.0; 3])]);
        for (target, values) in
            [(PaintTarget::Layer(layer_id), height_only), (PaintTarget::Layer(content_id), BTreeMap::new()), (PaintTarget::Mask(mask_id), BTreeMap::new())]
        {
            let preview = StrokePreview {
                target,
                alpha: stroke_alpha.clone(),
                opacity: 0.85,
                erase: true,
                values: values.clone(),
                mask_gray: MaskGray::Value(1.0),
                stencil: None,
                carried: BTreeMap::new(),
                carried_alpha: BTreeMap::new(),
                carried_mask: None,
            };
            let inputs = Inputs {
                project: &project,
                ts: 0,
                mesh: &mesh,
                gbuf: &gbuf,
                pixels: &pixels,
                baked: &baked,
                block_scales: project.texture_sets[0].block_scales(),
                preview: Some(&preview),
                images: &images,
                bounds: mesh.bounds(),
            };
            let mut cpu = Composite::new(&channels, SIZE);
            composite_tiles(&inputs, &mut cpu, &[(0, 0)]);

            let live_target = match target {
                PaintTarget::Layer(layer) => {
                    let erased = texturecraft_paint::commit::commit_channels(&pixels, layer, &values, true);
                    LiveBrushTarget::Layer { layer, values: erased.into_iter().map(|channel| (channel, [0.0; 3])).collect() }
                }
                PaintTarget::Mask(effect) => LiveBrushTarget::Mask { effect, value: 1.0, image: None },
            };
            let live = LiveBrush {
                target: live_target,
                opacity: preview.opacity,
                erase: true,
                alpha: alpha.create_view(&Default::default()),
                stencil: None,
                carried: Default::default(),
            };
            let mut program = CompositeProgram::try_compile_with_brush(&project, &pixels, 0, None, Some(live)).unwrap();
            program.set_surface_inputs(&mesh, &gbuf, None).unwrap();
            program.set_tile_images(&images);
            gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &program).unwrap();
            let full = Vec::from([DisplayKind::BaseColor, DisplayKind::Height].map(|kind| read(&gpu, kind)));
            program.region = Some(partial);
            gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &program).unwrap();

            for (kind, actual) in [DisplayKind::BaseColor, DisplayKind::Height].into_iter().zip(&full) {
                let expected = tile_bytes(&cpu, &baked, texturecraft_core::AoMixing::Multiply, kind, 0, 0);
                assert_eq!(actual.len(), expected.len());
                if kind == DisplayKind::Height {
                    for (actual, expected) in actual.as_chunks::<2>().0.iter().zip(expected.as_chunks::<2>().0) {
                        let actual = half::f16::from_le_bytes(*actual).to_f32();
                        let expected = half::f16::from_le_bytes(*expected).to_f32();
                        assert!((actual - expected).abs() <= 0.001, "{target:?}: GPU height {actual}, CPU {expected}");
                    }
                } else {
                    assert!(actual.iter().zip(&expected).all(|(a, b)| a.abs_diff(*b) <= 1), "{target:?}: GPU color differs from CPU");
                }
                assert_eq!(&read(&gpu, kind), actual, "{target:?} {kind:?}: the partial update keeps the full result");
            }
        }
    }

    /// A live clone and a live smudge read their carried values on the device as the CPU paints
    /// the same values: scalars packed four per source layer (clone) or one per layer (smudge),
    /// the signed Height, Base Color, and a clone offset whose stroke reaches up to the set's edge;
    /// a smudge of the layer's own paint deposits each channel by its own alpha
    #[test]
    fn a_live_pickup_reads_its_carried_values_on_the_device() {
        use texturecraft_paint::{BrushAlpha, BrushSettings, Pickup, PickupMode, UvStamp};

        let Some(mut gpu) = headless() else { return };
        const SIZE: u32 = TILE;
        const OFFSET: [i64; 2] = [-21, 17];
        let size = (SIZE, SIZE);
        let channels = [Channel::BaseColor, Channel::Height, Channel::Roughness, Channel::Metallic];
        let mesh = Arc::new(primitives::plane(2.0, 4));
        let gbuf = Arc::new(UvGBuffer::new(&mesh, 0, SIZE, SIZE).unwrap());
        let mut project = Project::new("Live pickup", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, SIZE));
        let layer_id = project.alloc_id();
        project.insert_layer(0, Layer::new(layer_id, "Painted layer", LayerKind::Paint, &channels), None, false).unwrap();
        let mut pixels = PixelStore::default();
        let roughness = pixels.layer_mut(layer_id, Channel::Roughness, size);
        for y in 0..40 {
            for x in 10..50 {
                roughness.set(x, y, &[to_u16(0.7), to_u16(0.8)]);
            }
        }

        // Metallic less covered there: its own alpha stays below the stroke's
        let metallic = pixels.layer_mut(layer_id, Channel::Metallic, size);
        for y in 0..40 {
            for x in 10..50 {
                metallic.set(x, y, &[to_u16(0.2), to_u16(0.3)]);
            }
        }
        let mut source = Composite::with_size(&channels, SIZE, SIZE);
        for y in 0..SIZE {
            for x in 0..SIZE {
                for (index, channel) in channels[1..].iter().enumerate() {
                    let value = ((x * 3 + y * 5 + index as u32 * 17) % 61) as f32 / 60.0;
                    source.channels.get_mut(channel).unwrap().set(x, y, &[to_u16(value)]);
                }
                let color = [x as f32 / SIZE as f32, y as f32 / SIZE as f32, 0.5];
                source.channels.get_mut(&Channel::BaseColor).unwrap().set(x, y, &color.map(to_u16));
            }
        }
        let settings = BrushSettings { alpha: BrushAlpha::Round, backface_culling: false, ..Default::default() };
        let stamps: Vec<UvStamp> = (0..14)
            .map(|i| UvStamp {
                clip: None,
                center: texturecraft_geom::glam::Vec2::new(0.15 + i as f32 * 0.05, 0.35 + i as f32 * 0.04),
                radius: 0.1,
                angle: 0.0,
                flow: 0.9,
                hardness: 0.6,
                seed: 0,
                source: None,
            })
            .collect();
        gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[(size, 0)], 1);
        let (baked, images) = (BakedMaps::default(), ImageStore::default());
        let read = |gpu: &Headless, kind: DisplayKind| {
            let texture = gpu.renderer.display_textures()[0][kind as usize];
            Readback::blocking_level(&gpu.device, &gpu.queue, texture, 0).unwrap().2
        };
        let values =
            BTreeMap::from([(Channel::BaseColor, [0.9, 0.1, 0.1]), (Channel::Height, [0.0; 3]), (Channel::Roughness, [0.0; 3]), (Channel::Metallic, [1.0; 3])]);
        let paint: BTreeMap<Channel, TileImage> = channels.iter().filter_map(|&channel| Some((channel, pixels.layer(layer_id, channel)?.clone()))).collect();
        for (mode, own) in
            [(PickupMode::Clone { offset: OFFSET }, false), (PickupMode::Smudge { strength: 0.8 }, false), (PickupMode::Smudge { strength: 0.8 }, true)]
        {
            let pickup =
                if own { Pickup::from_paint(mode, paint.clone(), gbuf.clone(), channels) } else { Pickup::new(mode, source.clone(), gbuf.clone(), channels) };
            let input = crate::gpu_brush::BrushInput {
                mesh: mesh.clone(),
                bvh: Arc::new(texturecraft_geom::Bvh::new(&mesh)),
                uv: gbuf.clone(),
                material: 0,
                depth: None,
                settings: settings.clone(),
                alpha_image: None,
                stencil: None,
                limit: None,
                clone: pickup.clone_source(),
                smudge: pickup.smudge_source(),
            };
            let mut stroke = gpu.renderer.start_gpu_brush(&gpu.device, &gpu.queue, input).unwrap();
            let tiles = stroke.append_uv(&stamps).unwrap();
            let (alpha, carried) = stroke.read_carried(&tiles).unwrap();
            let carried_alpha = stroke.read_channel_alphas(&tiles).unwrap();
            assert_eq!(carried_alpha.is_empty(), !own, "{mode:?}: only the own paint keeps an alpha per channel");
            let covered: Vec<(u32, u32)> = (0..SIZE).flat_map(|y| (0..SIZE).map(move |x| (x, y))).filter(|&(x, y)| alpha.get(x, y)[0] != 0).collect();
            let edge = own || covered.iter().any(|&(_, y)| i64::from(y) + OFFSET[1] >= i64::from(SIZE) - 3);
            assert!(covered.len() > 200 && edge, "{mode:?}: the stroke covers {} texels, up to the clone's edge: {edge}", covered.len());

            let preview = StrokePreview {
                target: PaintTarget::Layer(layer_id),
                alpha,
                opacity: 0.85,
                erase: false,
                values: values.clone(),
                mask_gray: MaskGray::Value(1.0),
                stencil: None,
                carried,
                carried_alpha,
                carried_mask: None,
            };
            let inputs = Inputs {
                project: &project,
                ts: 0,
                mesh: &mesh,
                gbuf: &gbuf,
                pixels: &pixels,
                baked: &baked,
                block_scales: project.texture_sets[0].block_scales(),
                preview: Some(&preview),
                images: &images,
                bounds: mesh.bounds(),
            };
            let mut cpu = Composite::new(&channels, SIZE);
            composite_tiles(&inputs, &mut cpu, &[(0, 0)]);

            let live = LiveBrush {
                target: LiveBrushTarget::Layer { layer: layer_id, values: values.clone() },
                opacity: preview.opacity,
                erase: false,
                alpha: stroke.view(),
                stencil: None,
                carried: stroke.carried(),
            };
            let mut program = CompositeProgram::try_compile_with_brush(&project, &pixels, 0, None, Some(live)).unwrap();
            program.set_surface_inputs(&mesh, &gbuf, None).unwrap();
            program.set_tile_images(&images);
            gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &program).unwrap();
            for kind in [DisplayKind::BaseColor, DisplayKind::Orm, DisplayKind::Height] {
                let (actual, expected) = (read(&gpu, kind), tile_bytes(&cpu, &baked, texturecraft_core::AoMixing::Multiply, kind, 0, 0));
                assert_eq!(actual.len(), expected.len());
                if kind == DisplayKind::Height {
                    for (actual, expected) in actual.as_chunks::<2>().0.iter().zip(expected.as_chunks::<2>().0) {
                        let actual = half::f16::from_le_bytes(*actual).to_f32();
                        let expected = half::f16::from_le_bytes(*expected).to_f32();
                        assert!((actual - expected).abs() <= 0.001, "{mode:?}: GPU height {actual}, CPU {expected}");
                    }
                } else {
                    let worst = actual.iter().zip(&expected).map(|(a, b)| a.abs_diff(*b)).max();
                    assert!(worst <= Some(1), "{mode:?} {kind:?}: GPU differs from the CPU by {worst:?}");
                }
            }
        }
    }

    /// A live mask stroke painting an image's gray against the CPU's preview of it, over the
    /// whole set and in a partial update.
    #[test]
    fn a_live_mask_image_stroke_matches_the_cpu() {
        let Some(mut gpu) = headless() else { return };
        const SIZE: u32 = TILE;
        let size = (SIZE, SIZE);
        let channels = [Channel::BaseColor];
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let gbuf = Arc::new(UvGBuffer::new(&mesh, 0, SIZE, SIZE).unwrap());
        let mut project = Project::new("Live mask image", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, SIZE));
        let layer_id = project.alloc_id();
        let mut layer = Layer::new(layer_id, "Masked layer", LayerKind::Paint, &channels);
        let mut mask = Mask::new(MaskBackground::Black);
        let mask_paint = Effect::new(project.alloc_id(), EffectKind::Paint);
        let mask_id = mask_paint.id;
        mask.effects.push(mask_paint);
        layer.mask = Some(mask);
        project.insert_layer(0, layer, None, false).unwrap();

        let mut pixels = PixelStore::default();
        let color = pixels.layer_mut(layer_id, Channel::BaseColor, size);
        for y in 0..SIZE {
            for x in 0..SIZE {
                color.set(x, y, &[to_u16(0.7), to_u16(0.2), to_u16(0.1), to_u16(1.0)]);
            }
        }
        let painted_mask = pixels.mask_mut(mask_id, size);
        for y in 30..64 {
            for x in 30..64 {
                painted_mask.set(x, y, &[to_u16(0.2), to_u16(0.4)]);
            }
        }
        let name = "Mask gray".to_string();
        let image = Arc::new(texturecraft_compose::ImageRes::new(
            3,
            2,
            vec![[0.1, 0.2, 0.3, 1.0], [0.9, 0.8, 0.7, 1.0], [0.4; 4], [0.6, 0.1, 0.9, 1.0], [0.05; 4], [1.0; 4]],
            false,
        ));
        let images = ImageStore::from([(name.clone(), image.clone())]);
        let alpha = input_texture(&gpu.device, "test mask image stroke", size, 1, wgpu::TextureFormat::R16Uint);
        let mut stroke_alpha = TileImage::new(SIZE, SIZE, 1);
        let mut dense_alpha = vec![0; (SIZE * SIZE) as usize];
        for y in 8..60 {
            for x in 4..58 {
                let value = to_u16(0.2 + 0.01 * (y - 8) as f32);
                stroke_alpha.set(x, y, &[value]);
                dense_alpha[(y * SIZE + x) as usize] = value;
            }
        }
        write_input(&gpu.queue, &alpha, size, (0, 0), &dense_alpha);
        gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[(size, 0)], 1);
        let baked = BakedMaps::default();
        let preview = StrokePreview {
            target: PaintTarget::Mask(mask_id),
            alpha: stroke_alpha,
            opacity: 0.9,
            erase: false,
            values: BTreeMap::new(),
            mask_gray: MaskGray::Image { name: name.clone(), image },
            stencil: None,
            carried: BTreeMap::new(),
            carried_alpha: BTreeMap::new(),
            carried_mask: None,
        };
        let inputs = Inputs {
            project: &project,
            ts: 0,
            mesh: &mesh,
            gbuf: &gbuf,
            pixels: &pixels,
            baked: &baked,
            block_scales: project.texture_sets[0].block_scales(),
            preview: Some(&preview),
            images: &images,
            bounds: mesh.bounds(),
        };
        let mut cpu = Composite::new(&channels, SIZE);
        composite_tiles(&inputs, &mut cpu, &[(0, 0)]);

        let target = LiveBrushTarget::Mask { effect: mask_id, value: 0.0, image: Some(name) };
        let live = LiveBrush {
            target,
            opacity: preview.opacity,
            erase: false,
            alpha: alpha.create_view(&Default::default()),
            stencil: None,
            carried: Default::default(),
        };
        let mut program = CompositeProgram::try_compile_with_brush(&project, &pixels, 0, None, Some(live)).unwrap();
        program.set_surface_inputs(&mesh, &gbuf, None).unwrap();
        program.set_tile_images(&images);
        gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &program).unwrap();
        let read = |gpu: &Headless| {
            Readback::blocking_level(&gpu.device, &gpu.queue, gpu.renderer.display_textures()[0][DisplayKind::BaseColor as usize], 0).unwrap().2
        };
        let full = read(&gpu);
        program.region = Some(CompositeRegion { min: [16, 20], max: [40, 48] });
        gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &program).unwrap();

        let expected = tile_bytes(&cpu, &baked, texturecraft_core::AoMixing::Multiply, DisplayKind::BaseColor, 0, 0);
        assert_eq!(full.len(), expected.len());
        assert!(full.iter().zip(&expected).all(|(a, b)| a.abs_diff(*b) <= 1), "the GPU paints another gray than the CPU");
        assert_eq!(read(&gpu), full, "the partial update keeps the full result");
    }
}
