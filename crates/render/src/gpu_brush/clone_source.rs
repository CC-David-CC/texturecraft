//! A clone's source on the GPU: the source maps (composited by the GPU compositor, or uploaded
//! once from a cloned layer's CPU flattening) whose values at the clone offset are the stroke's
//! carried values. The CPU evaluates no source tile while the stroke paints.

use std::collections::BTreeMap;

use texturecraft_core::Channel;
use texturecraft_paint::CloneSource;
use texturecraft_texel::{TILE, TileImage};

use super::smudge::{SourceMaps, layer_copy, rows, source_layout, upload_source};
use super::{CHUNK, GpuBrushStroke, ROW_BYTES, Tiles, buffer, extent, tile_copy};
use crate::gpu_composite::{CarriedSlot, LiveCarried};

/// Bytes of one tile of a source layer (RGBA16 rows)
const LAYER_ROW_BYTES: u32 = TILE * 8;
const LAYER_TILE_BYTES: u64 = (TILE * LAYER_ROW_BYTES) as u64;
const ALPHA_TILE_BYTES: u64 = (TILE * ROW_BYTES) as u64;

mod gpu_clone;
pub(super) use gpu_clone::GpuClone;

impl GpuBrushStroke {
    /// The stroke alpha and a clone's carried values of `tiles`: the source's values at the clone
    /// offset (what `Pickup::stamp` reads; texels whose source lies beyond the set hold 0, the
    /// stroke has no alpha there)
    pub(super) fn read_clone(&self, clone: &GpuClone, tiles: &Tiles) -> Result<(TileImage, BTreeMap<Channel, TileImage>), String> {
        self.validate_readback_tiles(tiles)?;
        let (width, height) = (self.input.uv.width, self.input.uv.height);
        let mut alpha = TileImage::new(width, height, 1);
        let mut values: BTreeMap<Channel, TileImage> =
            clone.channels.iter().map(|(channel, color, _)| (*channel, TileImage::new(width, height, if *color { 3 } else { 1 }))).collect();
        if tiles.is_empty() {
            return Ok((alpha, values));
        }

        let layers = clone.layers();
        let tile_bytes = ALPHA_TILE_BYTES + LAYER_TILE_BYTES * layers.len() as u64;
        // One readback of the whole stroke at its end: chunked as the alpha readback is
        let per_chunk = ((self.device.limits().max_buffer_size / tile_bytes) as usize).clamp(1, CHUNK);
        let offset = self.params.clone_offset.map(i64::from);
        let scalar_layers = clone.channels.iter().filter(|(_, color, _)| !*color).count().div_ceil(4);
        let (device, queue) = (&self.device, &self.queue);
        let coordinates: Vec<_> = tiles.iter().copied().collect();
        for chunk in coordinates.chunks(per_chunk) {
            let bytes = chunk.len() as u64 * tile_bytes;
            let read = crate::gpu_trace::scoped(device, "GPU clone readback buffer", || {
                buffer(device, "tc_clone_read", bytes, wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ)
            })?;
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("tc_clone_read") });
            for (index, &tile) in chunk.iter().enumerate() {
                let base = index as u64 * tile_bytes;
                encoder.copy_texture_to_buffer(tile_copy(&self.alpha, tile.0 * TILE, tile.1 * TILE), rows(&read, base, ROW_BYTES), extent(TILE, TILE));

                // The source under the tile, clipped to the set (the rest stays 0)
                let origin = [i64::from(tile.0 * TILE) + offset[0], i64::from(tile.1 * TILE) + offset[1]];
                let low = [origin[0].max(0), origin[1].max(0)];
                let high = [(origin[0] + i64::from(TILE)).min(i64::from(width)), (origin[1] + i64::from(TILE)).min(i64::from(height))];
                if high[0] <= low[0] || high[1] <= low[1] {
                    continue;
                }

                let inside = (low[1] - origin[1]) as u64 * u64::from(LAYER_ROW_BYTES) + (low[0] - origin[0]) as u64 * 8;
                for (k, &(texture, layer)) in layers.iter().enumerate() {
                    let at = base + ALPHA_TILE_BYTES + k as u64 * LAYER_TILE_BYTES + inside;
                    let source = wgpu::TexelCopyTextureInfo {
                        origin: wgpu::Origin3d { x: low[0] as u32, y: low[1] as u32, z: layer },
                        ..layer_copy(texture, (0, 0), layer)
                    };
                    encoder.copy_texture_to_buffer(source, rows(&read, at, LAYER_ROW_BYTES), extent((high[0] - low[0]) as u32, (high[1] - low[1]) as u32));
                }
            }
            let submitted = queue.submit([encoder.finish()]);
            let (send, receive) = std::sync::mpsc::channel();
            read.slice(..).map_async(wgpu::MapMode::Read, move |result| {
                let _ = send.send(result);
            });
            device.poll(wgpu::PollType::Wait { submission_index: Some(submitted), timeout: None }).map_err(|e| e.to_string())?;
            receive.recv().map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
            {
                let mapped = read.slice(..).get_mapped_range().map_err(|e| e.to_string())?;
                let words: &[u16] = bytemuck::try_cast_slice(&mapped).map_err(|e| e.to_string())?;
                let row_words = (ROW_BYTES / 2) as usize;
                for (index, &(x, y)) in chunk.iter().enumerate() {
                    let at = index * (tile_bytes / 2) as usize;
                    let tile_alpha: Vec<u16> = (0..TILE as usize).flat_map(|row| words[at + row * row_words..][..TILE as usize].iter().copied()).collect();
                    if tile_alpha.iter().any(|a| *a != 0) {
                        alpha.set_tile(x, y, Some(std::sync::Arc::new(tile_alpha)));
                    }

                    // Four words per texel in every layer
                    let layer_at = |k: usize| at + ((ALPHA_TILE_BYTES + k as u64 * LAYER_TILE_BYTES) / 2) as usize;
                    for (channel, color, layer) in &clone.channels {
                        let data: Vec<u16> = if *color {
                            let texels = &words[layer_at(scalar_layers + *layer as usize)..][..(LAYER_TILE_BYTES / 2) as usize];
                            texels.as_chunks::<4>().0.iter().flat_map(|&[red, green, blue, _]| [red, green, blue]).collect()
                        } else {
                            let texels = &words[layer_at(*layer as usize / 4)..][..(LAYER_TILE_BYTES / 2) as usize];
                            texels.as_chunks::<4>().0.iter().map(|texel| texel[*layer as usize % 4]).collect()
                        };
                        if let Some(image) = values.get_mut(channel) {
                            image.set_tile(x, y, Some(std::sync::Arc::new(data)));
                        }
                    }
                }
            }
            read.unmap();
        }
        Ok((alpha, values))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use texturecraft_compose::eval::Composite;
    use texturecraft_core::Channel;
    use texturecraft_geom::glam::Vec2;
    use texturecraft_geom::{Bvh, UvGBuffer, primitives};
    use texturecraft_paint::{BrushAlpha, BrushSettings, Pickup, PickupMode, Shape, StrokeCanvas, UvStamp, rasterize_uv};
    use texturecraft_texel::to_u16;

    use crate::gpu_brush::BrushInput;
    use crate::headless::Headless;

    const SIZE: u32 = 128;

    /// Five scalar channels (two packed source layers, a signed one among them) and base color
    const CHANNELS: [Channel; 6] = [Channel::Roughness, Channel::Metallic, Channel::Height, Channel::Opacity, Channel::AmbientOcclusion, Channel::BaseColor];

    /// A clone's carried values read back from the GPU source at the offset are the CPU clone's,
    /// for every channel, also where the source runs past the set's edge
    #[test]
    fn clone_values_read_back_at_the_offset_as_the_cpu_clones() {
        let Some(mut gpu) = Headless::for_required_tests() else { return };
        let mesh = Arc::new(primitives::plane(2.0, 4));
        let uv = Arc::new(UvGBuffer::new(&mesh, 0, SIZE, SIZE).unwrap());
        let mut source = Composite::with_size(&CHANNELS, SIZE, SIZE);
        for y in 0..SIZE {
            for x in 0..SIZE {
                for (index, channel) in CHANNELS[..5].iter().enumerate() {
                    let value = ((x * 3 + y * 5 + index as u32 * 17) % 97) as f32 / 96.0;
                    source.channels.get_mut(channel).unwrap().set(x, y, &[to_u16(value)]);
                }
                let color = [x as f32 / SIZE as f32, y as f32 / SIZE as f32, 0.5];
                source.channels.get_mut(&Channel::BaseColor).unwrap().set(x, y, &color.map(to_u16));
            }
        }
        let settings = BrushSettings { alpha: BrushAlpha::Round, backface_culling: false, ..Default::default() };
        let shape = Shape::new(settings.alpha, None, None, settings.alpha_params);
        let stamps: Vec<UvStamp> = (0..12)
            .map(|i| UvStamp {
                clip: None,
                center: Vec2::new(0.1 + i as f32 * 0.07, 0.3 + i as f32 * 0.04),
                radius: 0.06,
                angle: 0.0,
                flow: 0.9,
                hardness: 0.6,
                seed: 0,
                source: None,
            })
            .collect();
        let pickup = Pickup::new(PickupMode::Clone { offset: [-37, 30] }, source, uv.clone(), CHANNELS);
        let input = BrushInput {
            mesh: mesh.clone(),
            bvh: Arc::new(Bvh::new(&mesh)),
            uv: uv.clone(),
            material: 0,
            depth: None,
            settings,
            alpha_image: None,
            stencil: None,
            limit: None,
            clone: pickup.clone_source(),
            smudge: None,
        };
        let mut cpu = StrokeCanvas::new(SIZE, SIZE);
        cpu.pickup = Some(pickup);
        rasterize_uv(&mut cpu, &uv, shape, &stamps);
        let mut stroke = gpu.renderer.start_gpu_brush(&gpu.device, &gpu.queue, input).unwrap();
        let tiles = stroke.append_uv(&stamps).unwrap();
        let (alpha, values) = stroke.read_carried(&tiles).unwrap();
        let carried = &cpu.pickup.as_ref().unwrap().values;
        let (mut covered, mut edge, mut alpha_differ) = (0, false, 0);
        for y in 0..SIZE {
            for x in 0..SIZE {
                // Coverage first: a texel only one of them paints is a difference, not skipped
                let (expected, actual) = (cpu.alpha.get(x, y)[0], alpha.get(x, y)[0]);
                alpha_differ += usize::from(expected.abs_diff(actual) > 64);
                if expected == 0 || actual == 0 {
                    continue;
                }

                covered += 1;
                edge |= y + 30 >= SIZE - 4;
                for channel in CHANNELS {
                    assert_eq!(values[&channel].get(x, y), carried[&channel].get(x, y), "{channel:?} at ({x}, {y})");
                }
            }
        }
        assert!(covered > 500 && edge, "the stroke clones ({covered} texels) up to the set's edge");
        assert!(alpha_differ * 200 <= covered, "{alpha_differ}/{covered} alpha texels differ");
    }
}
