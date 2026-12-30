//! A smudge's or a clone's source composited on the GPU compositor straight into the brush's
//! source arrays: the CPU neither composites nor uploads it.

use std::sync::Arc;

use texturecraft_compose::PaintTarget;
use texturecraft_core::Channel;
use texturecraft_paint::PICKUP_SOURCE_REFUSED;
use texturecraft_paint::pickup::PickupSnapshot;

use super::smudge::{SourceMaps, source_layout, source_maps};
use super::{BrushInput, extent, texture};
use crate::gpu_composite::{CompositeProgram, GpuCompositor};

/// The compositor's cache key for a brush material's own one-set document: no texture set index
/// reaches it, nor its micro captures' key (`usize::MAX - key`), so a pattern stroke leaves the
/// document's cached inputs alone
const BRUSH_MATERIAL_INPUTS: usize = usize::MAX / 2;

/// The source maps of `input`'s smudge or clone when the GPU composites it (the document's
/// composite, a mask's values or the brush material's fill, [`texturecraft_paint::SmudgeSource::composited`]
/// and [`texturecraft_paint::CloneSource::composited`]):
/// one pass per color channel and per four scalar channels. None for a source the CPU supplies. A
/// material the compositor refuses is refused with [`PICKUP_SOURCE_REFUSED`] first (the CPU then
/// evaluates the source); adapter limits the smudge itself needs are refused before compositing
/// anything.
pub(crate) fn composite_pickup_source(
    compositor: &mut GpuCompositor,
    gpu: (&wgpu::Device, &wgpu::Queue),
    input: &BrushInput,
) -> Result<Option<SourceMaps>, String> {
    let (channels, snapshot) = match (&input.smudge, &input.clone) {
        (Some(source), _) => {
            super::smudge::check_limits(gpu.0)?;
            (&source.channels, source.composited.as_ref())
        }
        (None, Some(clone)) => (&clone.channels, clone.composited.as_ref()),
        (None, None) => return Ok(None),
    };
    let Some(snapshot) = snapshot else { return Ok(None) };
    let size = [input.uv.width, input.uv.height];
    let layout = source_layout(gpu.0, size, channels)?;
    compose_source(compositor, gpu, input, snapshot, &layout).map(Some).map_err(|error| {
        if crate::gpu_memory::is_device_error(&error) || crate::gpu_memory::is_out_of_memory(&error) {
            error
        } else {
            format!("{PICKUP_SOURCE_REFUSED}{error}")
        }
    })
}

fn compose_source(
    compositor: &mut GpuCompositor,
    (device, queue): (&wgpu::Device, &wgpu::Queue),
    input: &BrushInput,
    snapshot: &Arc<PickupSnapshot>,
    layout: &[(Channel, bool, u32)],
) -> Result<SourceMaps, String> {
    let size = [input.uv.width, input.uv.height];
    let maps = source_maps(device, size, layout);
    let scalars: Vec<Channel> = layout.iter().filter(|(_, color, _)| !*color).map(|(channel, ..)| *channel).collect();
    let passes = scalars
        .chunks(4)
        .enumerate()
        .map(|(layer, channels)| (channels.to_vec(), &maps.0, layer as u32))
        .chain(layout.iter().filter(|(_, color, _)| *color).map(|&(channel, _, layer)| (vec![channel], &maps.1, layer)));

    // The brush material's own document keeps its cached inputs apart from the document's set
    let key = match snapshot.target {
        Some(PaintTarget::Layer(_)) => BRUSH_MATERIAL_INPUTS,
        None | Some(PaintTarget::Mask(_)) => snapshot.ts,
    };
    let target = texture(device, size, wgpu::TextureFormat::Rgba16Uint);
    for (channels, maps, layer) in passes {
        let first = *channels.first().ok_or("A pickup source pass has no channel.")?;
        let mut program = match snapshot.target {
            // A layer pickup composites the brush fill alone with full coverage wherever it reaches
            None | Some(PaintTarget::Layer(_)) => CompositeProgram::try_compile_thumbnail(&snapshot.project, &snapshot.pixels, snapshot.ts, first, false),
            Some(PaintTarget::Mask(owner)) => CompositeProgram::try_compile_mask_preview(&snapshot.project, &snapshot.pixels, snapshot.ts, owner, None, None),
        }?;
        program.set_pickup_output(&channels)?;
        program.set_surface_inputs(&input.mesh, &input.uv, Some(&snapshot.baked))?;
        program.set_tile_images(&snapshot.images);

        // The output is the Normal map's slot (`set_pickup_output`)
        compositor.make_room(key);
        compositor.compose_now((device, queue), &program, (key, (size[0], size[1])), &[&target, &target, &target])?;
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("tc_pickup_source") });
        encoder.copy_texture_to_texture(
            target.as_image_copy(),
            wgpu::TexelCopyTextureInfo { origin: wgpu::Origin3d { x: 0, y: 0, z: layer }, ..maps.as_image_copy() },
            extent(size[0], size[1]),
        );
        queue.submit([encoder.finish()]);
    }
    compositor.make_room(key);
    Ok(maps)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::Arc;

    use texturecraft_compose::{Composite, Inputs, PaintTarget, all_tiles, composite_tiles};
    use texturecraft_core::{
        Channel, ChannelFormat, Effect, EffectKind, Fill, Layer, LayerKind, Mask, MaskBackground, Procedural, ProceduralKind, Project, Source, TextureSet,
    };
    use texturecraft_geom::{Bvh, UvGBuffer, primitives};
    use texturecraft_paint::pickup::PickupSnapshot;
    use texturecraft_paint::{BrushSettings, SmudgeSource};
    use texturecraft_texel::{TILE, TileImage};

    use super::*;
    use crate::gpu_composite::GpuCompositor;
    use crate::headless::Headless;
    use crate::readback::Readback;

    const SIZE: u32 = 2 * TILE;

    fn clouds(scale: f32, high: [f32; 3]) -> Source {
        Source::Procedural { pattern: Procedural { scale, ..Procedural::new(ProceduralKind::Clouds) }, low: [0.1, -0.4, 0.2], high, ramp: Vec::new() }
    }

    /// Layer `layer` of `maps` (RGBA16) as 16-bit values per texel
    fn read_layer(gpu: &Headless, maps: &wgpu::Texture, layer: u32) -> Vec<[u16; 4]> {
        let flat = texture(&gpu.device, [SIZE, SIZE], wgpu::TextureFormat::Rgba16Uint);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo { origin: wgpu::Origin3d { x: 0, y: 0, z: layer }, ..maps.as_image_copy() },
            flat.as_image_copy(),
            extent(SIZE, SIZE),
        );
        gpu.queue.submit([encoder.finish()]);
        let (_, _, bytes) = Readback::blocking(&gpu.device, &gpu.queue, &flat).unwrap();
        bytemuck::cast_slice::<u8, u16>(&bytes).as_chunks::<4>().0.to_vec()
    }

    /// The GPU compositor writes a smudge's source as the CPU composites it: the document's color
    /// and scalar channels (signed ones included, four scalars per layer) and a mask's values
    #[test]
    fn smudge_sources_composite_on_the_gpu_as_on_the_cpu() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        let mut project = Project::new("source", "builtin:plane");
        let mut set = TextureSet::new("set", 0, SIZE);
        set.channels.extend([Channel::Opacity, Channel::AmbientOcclusion].map(|channel| (channel, ChannelFormat::default_for(channel))));
        project.texture_sets.push(set);
        let channels = [Channel::BaseColor, Channel::Roughness, Channel::Metallic, Channel::Height, Channel::Opacity, Channel::AmbientOcclusion];
        let mut fill = Fill::default();
        for (index, channel) in channels.into_iter().enumerate() {
            fill.sources.insert(channel, clouds(2.0 + index as f32, [0.9, 0.7 - 0.1 * index as f32, 0.4]));
        }
        let id = project.alloc_id();
        let mut layer = Layer::new(id, "clouds", LayerKind::Fill(fill), &channels);
        let mut mask = Mask::new(MaskBackground::Black);
        let effect =
            Effect::new(project.alloc_id(), EffectKind::Fill { source: clouds(3.0, [0.8; 3]), projection: Default::default(), sampling: Default::default() });
        mask.effects.push(effect);
        layer.mask = Some(mask);
        project.insert_layer(0, layer, None, false).unwrap();

        let mesh = Arc::new(primitives::plane(2.0, 4));
        let uv = Arc::new(UvGBuffer::new(&mesh, 0, SIZE, SIZE).unwrap());
        let snapshot = |target| PickupSnapshot {
            project: project.clone(),
            ts: 0,
            target,
            mesh: mesh.clone(),
            bounds: mesh.bounds(),
            pixels: Default::default(),
            baked: Default::default(),
            images: Default::default(),
        };
        let cpu_snapshot = snapshot(None);
        let inputs = Inputs {
            project: &project,
            ts: 0,
            mesh: &mesh,
            gbuf: &uv,
            pixels: &cpu_snapshot.pixels,
            baked: &cpu_snapshot.baked,
            block_scales: project.texture_sets[0].block_scales(),
            preview: None,
            images: &cpu_snapshot.images,
            bounds: mesh.bounds(),
        };
        let mut cpu = Composite::with_size(&channels, SIZE, SIZE);
        composite_tiles(&inputs, &mut cpu, &all_tiles(SIZE, SIZE));
        let mut mask_values = TileImage::new(SIZE, SIZE, 1);
        texturecraft_compose::eval::mask_values_into(&inputs, id, &all_tiles(SIZE, SIZE), &mut mask_values);
        let mask_channel = texturecraft_compose::MASK_CHANNEL;

        let mut compositor = GpuCompositor::new(&gpu.device);
        for (target, expected) in
            [(None, channels.map(|channel| (channel, &cpu.channels[&channel])).to_vec()), (Some(PaintTarget::Mask(id)), vec![(mask_channel, &mask_values)])]
        {
            let source_channels = expected.iter().map(|(channel, _)| (*channel, TileImage::new(SIZE, SIZE, channel.components()))).collect();
            let source = SmudgeSource {
                strength: 1.0,
                isolated: false,
                channels: source_channels,
                composited: Some(Arc::new(snapshot(target))),
                coverage: None,
                clone_offset: None,
            };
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
                smudge: Some(source),
            };
            let maps = composite_pickup_source(&mut compositor, (&gpu.device, &gpu.queue), &input).unwrap().unwrap();

            // Scalars four per layer in their order, colors one per layer
            let (mut scalars, mut colors) = (0, 0);
            for (channel, image) in expected {
                let components = channel.components();
                let (layer, offset) = if components == 3 { (colors, 0) } else { (scalars / 4, scalars % 4) };
                let texels = read_layer(&gpu, if components == 3 { &maps.1 } else { &maps.0 }, layer);
                if components == 3 {
                    colors += 1
                } else {
                    scalars += 1
                }
                let mut differ = 0;
                for (index, texel) in texels.iter().enumerate() {
                    let (x, y) = (index as u32 % SIZE, index as u32 / SIZE);
                    if !uv.covered(index) {
                        continue;
                    }

                    let gpu_value = &texel[offset as usize..offset as usize + components];
                    differ += usize::from(image.get(x, y).iter().zip(gpu_value).any(|(cpu, gpu)| cpu.abs_diff(*gpu) > 64));
                }
                assert!(differ == 0, "{target:?} {channel:?}: {differ} texels differ");
            }
        }
    }

    /// A brush material's source composites under its own cache key: the document's cached
    /// inputs of the same texture set index (its baked maps here) survive a pattern stroke start
    #[test]
    fn a_brush_material_source_keeps_the_documents_cached_inputs() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        let mut project = Project::new("source", "builtin:plane");
        project.texture_sets.push(TextureSet::new("set", 0, SIZE));
        let mut fill = Fill::default();
        fill.sources.insert(Channel::BaseColor, clouds(2.0, [0.9, 0.7, 0.4]));
        let id = project.alloc_id();
        project.insert_layer(0, Layer::new(id, "clouds", LayerKind::Fill(fill), &[Channel::BaseColor]), None, false).unwrap();
        let mesh = Arc::new(primitives::plane(2.0, 4));
        let uv = Arc::new(UvGBuffer::new(&mesh, 0, SIZE, SIZE).unwrap());
        let occlusion = Arc::new(vec![0.5; (SIZE * SIZE) as usize]);
        let document_baked = texturecraft_compose::BakedMaps {
            resolution: SIZE,
            maps: std::collections::BTreeMap::from([(texturecraft_core::BakedMap::AmbientOcclusion, occlusion.clone())]),
        };
        let mut compositor = GpuCompositor::new(&gpu.device);
        for (target, baked) in [(None, document_baked), (Some(PaintTarget::Layer(id)), Default::default())] {
            let snapshot = PickupSnapshot {
                project: project.clone(),
                ts: 0,
                target,
                mesh: mesh.clone(),
                bounds: mesh.bounds(),
                pixels: Default::default(),
                baked,
                images: Default::default(),
            };
            let clone = texturecraft_paint::CloneSource {
                offset: [0; 2],
                coverage: None,
                channels: vec![(Channel::BaseColor, TileImage::new(SIZE, SIZE, 3))],
                composited: Some(Arc::new(snapshot)),
            };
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
                clone: Some(clone),
                smudge: None,
            };
            composite_pickup_source(&mut compositor, (&gpu.device, &gpu.queue), &input).unwrap().unwrap();
            assert!(compositor.caches_baked_map(0, &occlusion), "{target:?}: the document's baked inputs stay cached");
        }
    }
}
