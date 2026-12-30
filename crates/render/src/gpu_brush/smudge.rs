//! Smudge on the GPU brush: one measure, resolve and deposit per stamp (smudge.wgsl), the source
//! and the carried values in 16-bit textures, a lane per symmetry copy.

use crate::buffer_init::BufferInit as _;
use std::collections::BTreeMap;

use texturecraft_core::Channel;
use texturecraft_paint::{SmudgeLane, SmudgeSource, StampSource};
use texturecraft_texel::{TILE, TILE_AREA, TileImage};

use super::{CHUNK, Dab, GpuBrushStroke, ROW_BYTES, TILE_BYTES, Tiles, buffer, extent, storage, tile_copy};
use crate::gpu_composite::{CarriedSlot, LiveCarried};

/// u32 words of one R16 tile (rows of 256 bytes) and of one RGBA16 tile (rows of 512 bytes)
const SCALAR_TILE_WORDS: u32 = TILE * ROW_BYTES / 4;
const COLOR_TILE_WORDS: u32 = TILE * TILE * 2;
const COLOR_ROW_BYTES: u32 = TILE * 8;
/// u32 words of one stamp's state (smudge.wgsl `stamp_state`) and of one lane's
const STAMP_WORDS: usize = 12;
const LANE_WORDS: u64 = 4;

mod smudge_pipelines;
pub(crate) use smudge_pipelines::SmudgePipelines;

mod smudge_uniform;
use smudge_uniform::SmudgeUniform;

mod lane;
use lane::Lane;

mod gpu_smudge;
pub(super) use gpu_smudge::GpuSmudge;

mod stamp_chunk;
use stamp_chunk::StampChunk;

fn array_texture(device: &wgpu::Device, size: [u32; 2], layers: u32, format: wgpu::TextureFormat) -> wgpu::Texture {
    // The shader needs both bindings, even for a stroke that carries only one channel family
    let size = if layers == 0 { [1, 1] } else { size };
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("tc_pickup_map"),
        size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: layers.max(1) },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

pub(super) fn array_view(texture: &wgpu::Texture) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default() })
}

pub(super) fn layer_copy(texture: &wgpu::Texture, (x, y): (u32, u32), layer: u32) -> wgpu::TexelCopyTextureInfo<'_> {
    wgpu::TexelCopyTextureInfo { origin: wgpu::Origin3d { x: x * TILE, y: y * TILE, z: layer }, ..texture.as_image_copy() }
}

pub(super) fn rows(buffer: &wgpu::Buffer, offset: u64, bytes_per_row: u32) -> wgpu::TexelCopyBufferInfo<'_> {
    wgpu::TexelCopyBufferInfo { buffer, layout: wgpu::TexelCopyBufferLayout { offset, bytes_per_row: Some(bytes_per_row), rows_per_image: None } }
}

/// Whether the adapter can run the smudge passes (one storage buffer more than the brush)
pub(crate) fn check_limits(device: &wgpu::Device) -> Result<(), String> {
    if device.limits().max_storage_buffers_per_shader_stage < 8 {
        return Err("adapter limits do not support the GPU smudge".into());
    }

    Ok(())
}

/// A smudge's or a clone's source values: scalar channels four per RGBA16 layer, channels of
/// three components one per RGBA16 layer
pub(crate) type SourceMaps = (wgpu::Texture, wgpu::Texture);

/// The carried channels of a source (`channels`, [`SmudgeSource::channels`]) with whether they
/// have three components and their layer (the index among the scalar or the color channels)
pub(crate) fn source_layout(device: &wgpu::Device, size: [u32; 2], source: &[(Channel, TileImage)]) -> Result<Vec<(Channel, bool, u32)>, String> {
    let mut channels = Vec::new();
    let (mut scalars, mut colors) = (0, 0);
    for (channel, image) in source {
        let color = match image.comps() {
            1 => false,
            3 => true,
            _ => return Err("The GPU brush carries one or three components per channel.".into()),
        };
        if [image.width(), image.height()] != size {
            return Err("The clone or smudge source does not match the GPU brush texture size.".into());
        }

        let layer = if color { &mut colors } else { &mut scalars };
        channels.push((*channel, color, *layer));
        *layer += 1;
    }
    if scalars.max(colors) > device.limits().max_texture_array_layers {
        return Err("The carried channels exceed the adapter's texture array layers.".into());
    }

    Ok(channels)
}

/// Source arrays for `layout` (zero)
pub(crate) fn source_maps(device: &wgpu::Device, size: [u32; 2], layout: &[(Channel, bool, u32)]) -> SourceMaps {
    source_maps_with(device, size, layout, false)
}

/// Source arrays for `layout`, with `coverage` the channels' coverages (four per RGBA16 layer, by
/// [`alpha_index`]) after the scalar layers
fn source_maps_with(device: &wgpu::Device, size: [u32; 2], layout: &[(Channel, bool, u32)], coverage: bool) -> SourceMaps {
    let colors = layout.iter().filter(|(_, color, _)| *color).count() as u32;
    let scalars = layout.len() as u32 - colors;
    let coverage_layers = if coverage { (layout.len() as u32).div_ceil(4) } else { 0 };
    (
        array_texture(device, size, scalars.div_ceil(4) + coverage_layers, wgpu::TextureFormat::Rgba16Uint),
        array_texture(device, size, colors, wgpu::TextureFormat::Rgba16Uint),
    )
}

/// A channel's index among the per-channel alphas and coverages: the scalar channels by layer,
/// then the color channels (smudge.wgsl `channel_stamp`)
fn alpha_index(scalars: u32, color: bool, layer: u32) -> u32 {
    if color { scalars + layer } else { layer }
}

/// Write `coverage` (one image per channel of `layout`) into the source's scalar map after its
/// value layers, four channels per layer
fn upload_coverage(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    uploads: &mut crate::gpu_memory::StagingBudget,
    maps: &SourceMaps,
    layout: &[(Channel, bool, u32)],
    coverage: &[TileImage],
) -> Result<(), String> {
    let scalars = layout.iter().filter(|(_, color, _)| !*color).count() as u32;
    let mut indexed: Vec<(u32, &TileImage)> =
        layout.iter().zip(coverage).map(|((_, color, layer), image)| (alpha_index(scalars, *color, *layer), image)).collect();
    indexed.sort_by_key(|(index, _)| *index);
    for group in indexed.chunks(4) {
        let tiles: std::collections::BTreeSet<(u32, u32)> = group.iter().flat_map(|(_, image)| image.allocated()).collect();
        for tile in tiles {
            let mut texels = vec![0u16; TILE_AREA * 4];
            for (index, image) in group {
                let Some(data) = image.tile(tile.0, tile.1) else { continue };
                for (texel, &value) in data.iter().enumerate().take(TILE_AREA) {
                    texels[texel * 4 + (*index % 4) as usize] = value;
                }
            }
            let layer = scalars.div_ceil(4) + group[0].0 / 4;
            uploads.before(device, queue, COLOR_ROW_BYTES as usize * TILE as usize)?;
            queue.write_texture(layer_copy(&maps.0, tile, layer), bytemuck::cast_slice(&texels), row_layout(COLOR_ROW_BYTES), extent(TILE, TILE));
        }
    }
    Ok(())
}

/// The source of a clone or smudge whose values the CPU evaluated (`source`, laid out as `layout`)
pub(super) fn upload_source(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    size: [u32; 2],
    source: &[(Channel, TileImage)],
    layout: &[(Channel, bool, u32)],
) -> Result<SourceMaps, String> {
    upload_source_with(device, queue, size, source, layout, None)
}

/// [`upload_source`] with the channels' `coverage` (see [`source_maps_with`])
fn upload_source_with(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    size: [u32; 2],
    source: &[(Channel, TileImage)],
    layout: &[(Channel, bool, u32)],
    coverage: Option<&[TileImage]>,
) -> Result<SourceMaps, String> {
    let mut uploads = crate::gpu_memory::StagingBudget::default();
    let maps = source_maps_with(device, size, layout, coverage.is_some());
    if let Some(coverage) = coverage {
        upload_coverage(device, queue, &mut uploads, &maps, layout, coverage)?;
    }
    let images: Vec<(bool, u32, &TileImage)> = layout.iter().zip(source).map(|((_, color, layer), (_, image))| (*color, *layer, image)).collect();
    for &(_, layer, image) in images.iter().filter(|(color, ..)| *color) {
        for tile in image.allocated() {
            let Some(data) = image.tile(tile.0, tile.1) else { continue };
            let bytes: Vec<u8> = data.as_chunks::<3>().0.iter().flat_map(|&[red, green, blue]| [red, green, blue, 0]).flat_map(u16::to_le_bytes).collect();
            uploads.before(device, queue, COLOR_ROW_BYTES as usize * TILE as usize)?;
            queue.write_texture(layer_copy(&maps.1, tile, layer), &bytes, row_layout(COLOR_ROW_BYTES), extent(TILE, TILE));
        }
    }

    // Four scalar channels share a layer: one texel holds a component of each
    let scalars: Vec<(u32, &TileImage)> = images.iter().filter(|(color, ..)| !*color).map(|&(_, layer, image)| (layer, image)).collect();
    for group in scalars.chunks(4) {
        let tiles: std::collections::BTreeSet<(u32, u32)> = group.iter().flat_map(|(_, image)| image.allocated()).collect();
        for tile in tiles {
            let mut texels = vec![0u16; TILE_AREA * 4];
            for (component, (_, image)) in group.iter().enumerate() {
                let Some(data) = image.tile(tile.0, tile.1) else { continue };
                for (texel, &value) in data.iter().enumerate().take(TILE_AREA) {
                    texels[texel * 4 + component] = value;
                }
            }
            uploads.before(device, queue, COLOR_ROW_BYTES as usize * TILE as usize)?;
            queue.write_texture(layer_copy(&maps.0, tile, group[0].0 / 4), bytemuck::cast_slice(&texels), row_layout(COLOR_ROW_BYTES), extent(TILE, TILE));
        }
    }
    Ok(maps)
}

fn row_layout(bytes_per_row: u32) -> wgpu::TexelCopyBufferLayout {
    wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(bytes_per_row), rows_per_image: None }
}

fn run(encoder: &mut wgpu::CommandEncoder, pipeline: &wgpu::ComputePipeline, groups: [&wgpu::BindGroup; 2], workgroups: [u32; 3]) {
    let mut pass = encoder.begin_compute_pass(&Default::default());
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, groups[0], &[]);
    pass.set_bind_group(1, groups[1], &[]);
    pass.dispatch_workgroups(workgroups[0], workgroups[1], workgroups[2]);
}

impl GpuBrushStroke {
    /// Paint smudge `stamps` (each dab with its tiles and symmetry copy) one after another.
    pub(super) fn smudge_stamps(&mut self, stamps: Vec<(Dab, Tiles, Option<StampSource>)>, uv: bool) -> Result<(), String> {
        let Some(mut smudge) = self.smudge.take() else { return Err("The stroke has no GPU smudge.".into()) };
        let device = self.device.clone();

        // Reserve before changing lane state so memory recovery can retry without depositing paint twice
        let reserve = |stroke: &mut Self, smudge: &mut GpuSmudge| {
            let reserved = crate::gpu_trace::scoped(&device, "GPU smudge buffers", || stroke.reserve_smudge(smudge, &stamps)).and_then(|result| result);
            if reserved.is_err() {
                // A failed allocation leaves an unusable buffer behind: the next one allocates anew
                stroke.scratch = None;
                smudge.outputs.clear();
            }
            reserved
        };
        let mut reserved = reserve(self, &mut smudge);
        if let Err(error) = &reserved
            && crate::gpu_memory::is_out_of_memory(error)
            && let Some(release) = self.release_inputs.clone()
        {
            log::warn!("GPU smudge ran out of memory, freeing cached GPU inputs and retrying: {error}");
            release();
            reserved = reserve(self, &mut smudge);
        }

        let result =
            reserved.and_then(|()| crate::gpu_trace::scoped(&device, "GPU smudge", || self.smudge_with(&mut smudge, stamps, uv)).and_then(|result| result));
        self.smudge = Some(smudge);
        result
    }

    /// Tiles per chunk of a smudge stamp, and the largest buffer binding
    fn smudge_chunking(&self, smudge: &GpuSmudge) -> Result<(usize, u64), String> {
        let limits = self.device.limits();
        let binding = limits.max_storage_buffer_binding_size.min(limits.max_buffer_size);

        // The scratch holds each tile's opacity and distance per texel
        let tile_bytes = (2 * TILE_BYTES).max(u64::from(smudge.tile_words) * 4);
        let per_chunk = ((binding / tile_bytes) as usize).min(limits.max_compute_workgroups_per_dimension as usize);
        #[cfg(test)]
        let per_chunk = per_chunk.min(smudge.chunk_limit.unwrap_or(usize::MAX));
        if per_chunk == 0 {
            return Err("One GPU smudge tile exceeds the adapter's buffer limits.".into());
        }

        Ok((per_chunk, binding))
    }

    /// Grow the scratch and the deposit outputs to what the largest of `stamps` needs (every
    /// smaller stamp fits in them as well)
    fn reserve_smudge(&mut self, smudge: &mut GpuSmudge, stamps: &[(Dab, Tiles, Option<StampSource>)]) -> Result<(), String> {
        let Some(most) = stamps.iter().map(|(_, tiles, _)| tiles.len()).max().filter(|&tiles| tiles > 0) else { return Ok(()) };
        let (per_chunk, binding) = self.smudge_chunking(smudge)?;
        self.reserve_scratch(2 * most.min(per_chunk) as u64 * TILE_BYTES, binding);
        smudge.reserve_outputs(&self.device, most, per_chunk, binding);
        Ok(())
    }

    fn reserve_scratch(&mut self, scratch_bytes: u64, binding: u64) {
        if self.scratch.as_ref().is_none_or(|scratch| scratch.size() < scratch_bytes) {
            let bytes = scratch_bytes.next_power_of_two().min(binding).max(scratch_bytes);
            self.scratch = Some(buffer(&self.device, "tc_brush_scratch", bytes, wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC));
        }
    }

    fn smudge_with(&mut self, smudge: &mut GpuSmudge, stamps: Vec<(Dab, Tiles, Option<StampSource>)>, uv: bool) -> Result<(), String> {
        let (device, queue) = (self.device.clone(), self.queue.clone());
        let size = [self.input.uv.width, self.input.uv.height];
        let (per_chunk, _) = self.smudge_chunking(smudge)?;

        let mut params = self.params;
        params.flags[0] = self.dab_mode(uv);
        let uniform = device.buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("tc_brush_parameters"),
            contents: bytemuck::bytes_of(&params),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("tc_smudge") });
        let maps = [&smudge.source.0, &smudge.source.1, &smudge.carried.0, &smudge.carried.1].map(array_view);
        let resolve_inputs = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("tc_smudge_resolve_inputs"),
            layout: &smudge.pipelines.resolve.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() }],
        });

        for (dab, tiles, source) in stamps {
            if tiles.is_empty() {
                continue;
            }

            self.written.extend(&tiles);
            let lane = smudge.lane(&device, &mut encoder, size, source);
            let mut state = [0_u32; STAMP_WORDS];
            state[..6].copy_from_slice(&[u32::MAX, u32::MAX, 0, 0, u32::MAX, u32::MAX]);
            state[9] = lane;
            state[10] = dab.center[0].to_bits();
            state[11] = dab.center[1].to_bits();
            let state = device.buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("tc_smudge_stamp"),
                contents: bytemuck::cast_slice(&state),
                usage: wgpu::BufferUsages::STORAGE,
            });
            let dabs = storage(&device, "tc_brush_dabs", &[dab]);
            let tiles: Vec<(u32, u32)> = tiles.into_iter().collect();
            let chunk_count = tiles.len().div_ceil(per_chunk);
            let outputs = &smudge.outputs[..chunk_count];
            let scratch = self.scratch.as_ref().ok_or("brush scratch buffer missing")?;
            let lane_textures = smudge.lanes.get(lane as usize).filter(|_| smudge.isolated).unwrap_or(&smudge.blank);
            let lane_views = (lane_textures.alpha.create_view(&Default::default()), array_view(&lane_textures.scalars), array_view(&lane_textures.colors));

            let stamp = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("tc_smudge_stamp"),
                layout: &smudge.pipelines.measure.get_bind_group_layout(1),
                entries: &[wgpu::BindGroupEntry { binding: 0, resource: state.as_entire_binding() }],
            });

            let chunks: Vec<StampChunk> = tiles
                .chunks(per_chunk)
                .zip(outputs)
                .map(|(chunk, output)| {
                    let mut cells = self.tile_cells(chunk.iter().map(|&tile| (tile, &[0_u32][..])));
                    for index in 0..chunk.len() {
                        cells[index * 6 + 5] = ((chunk.len() + index) * TILE_AREA) as u32;
                    }
                    let cells = storage(&device, "tc_brush_tiles", &cells);
                    let inputs = self.inputs_bind_group(&smudge.pipelines.measure.get_bind_group_layout(0), &uniform, &dabs, &cells, scratch);
                    let deposit_inputs = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("tc_smudge_deposit_inputs"),
                        layout: &smudge.pipelines.deposit.get_bind_group_layout(0),
                        entries: &[
                            wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
                            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&self.surface.0) },
                            wgpu::BindGroupEntry { binding: 12, resource: self.covers.entries.as_entire_binding() },
                            wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(&self.view) },
                            wgpu::BindGroupEntry { binding: 8, resource: cells.as_entire_binding() },
                            wgpu::BindGroupEntry { binding: 9, resource: scratch.as_entire_binding() },
                        ],
                    });
                    let view = wgpu::BindingResource::TextureView;
                    let deposit = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("tc_smudge_deposit"),
                        layout: &smudge.pipelines.deposit.get_bind_group_layout(1),
                        entries: &[
                            wgpu::BindGroupEntry { binding: 0, resource: state.as_entire_binding() },
                            wgpu::BindGroupEntry { binding: 2, resource: smudge.uniform.as_entire_binding() },
                            wgpu::BindGroupEntry { binding: 3, resource: view(&lane_views.0) },
                            wgpu::BindGroupEntry { binding: 4, resource: view(&maps[0]) },
                            wgpu::BindGroupEntry { binding: 5, resource: view(&maps[1]) },
                            wgpu::BindGroupEntry { binding: 6, resource: view(&maps[2]) },
                            wgpu::BindGroupEntry { binding: 7, resource: view(&maps[3]) },
                            wgpu::BindGroupEntry { binding: 8, resource: view(&lane_views.1) },
                            wgpu::BindGroupEntry { binding: 9, resource: view(&lane_views.2) },
                            wgpu::BindGroupEntry { binding: 10, resource: output.as_entire_binding() },
                        ],
                    });
                    StampChunk { tiles: chunk, inputs, deposit: (deposit_inputs, deposit), output }
                })
                .collect();
            let resolve_state = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("tc_smudge_resolve"),
                layout: &smudge.pipelines.resolve.get_bind_group_layout(1),
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: state.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: smudge.lane_state.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 2, resource: smudge.uniform.as_entire_binding() },
                ],
            });

            // Measure the whole stamp before it resolves; reads see the state before the stamp
            let groups = |chunk: &StampChunk| [TILE / 16, TILE / 8, chunk.tiles.len() as u32];
            for chunk in &chunks {
                run(&mut encoder, &smudge.pipelines.measure, [&chunk.inputs, &stamp], groups(chunk));
            }
            if !uv {
                for chunk in &chunks {
                    // The scratch holds the last chunk's distances: measure again when there are several
                    if chunks.len() > 1 {
                        run(&mut encoder, &smudge.pipelines.measure, [&chunk.inputs, &stamp], groups(chunk));
                    }
                    run(&mut encoder, &smudge.pipelines.center, [&chunk.inputs, &stamp], groups(chunk));
                }
            }
            run(&mut encoder, &smudge.pipelines.resolve, [&resolve_inputs, &resolve_state], [1, 1, 1]);
            for chunk in &chunks {
                // The scratch holds the last chunk's opacity: measure again when there are several
                if chunks.len() > 1 {
                    run(&mut encoder, &smudge.pipelines.measure, [&chunk.inputs, &stamp], groups(chunk));
                }
                run(&mut encoder, &smudge.pipelines.deposit, [&chunk.deposit.0, &chunk.deposit.1], groups(chunk));
            }
            for chunk in &chunks {
                let output = chunk.output;
                for (index, &tile) in chunk.tiles.iter().enumerate() {
                    let mut offset = index as u64 * u64::from(smudge.tile_words) * 4;
                    let mut copy = |encoder: &mut wgpu::CommandEncoder, texture: &wgpu::Texture, layer: u32, color: bool| {
                        let (row, words) = if color { (COLOR_ROW_BYTES, COLOR_TILE_WORDS) } else { (ROW_BYTES, SCALAR_TILE_WORDS) };
                        encoder.copy_buffer_to_texture(rows(output, offset, row), layer_copy(texture, tile, layer), extent(TILE, TILE));
                        offset += u64::from(words) * 4;
                    };
                    copy(&mut encoder, &self.alpha, 0, false);
                    let lane_maps = smudge.lanes.get(lane as usize).filter(|_| smudge.isolated);
                    if let Some(lane_maps) = lane_maps {
                        copy(&mut encoder, &lane_maps.alpha, 0, false);
                    }
                    for color in [false, true] {
                        for (_, _, layer) in smudge.channels.iter().filter(|(_, is_color, _)| *is_color == color) {
                            copy(&mut encoder, if color { &smudge.carried.1 } else { &smudge.carried.0 }, *layer, color);
                            if let Some(lane_maps) = lane_maps {
                                copy(&mut encoder, if color { &lane_maps.colors } else { &lane_maps.scalars }, *layer, color);
                            }
                        }
                    }

                    // Then each channel's own alpha, in alpha index order
                    let scalars = smudge.layers().0;
                    for index in 0..smudge.alpha_layers() {
                        copy(&mut encoder, &smudge.carried.0, scalars + index, false);
                        if let Some(lane_maps) = lane_maps {
                            copy(&mut encoder, &lane_maps.scalars, scalars + index, false);
                        }
                    }
                }
            }
        }
        queue.submit([encoder.finish()]);
        Ok(())
    }

    /// The stroke alpha and a clone's or smudge's carried values (straight, encoded) of `tiles`.
    pub fn read_carried(&self, tiles: &Tiles) -> Result<(TileImage, BTreeMap<Channel, TileImage>), String> {
        if let Some(clone) = &self.clone_source {
            return self.read_clone(clone, tiles);
        }

        let Some(smudge) = &self.smudge else { return Err("The stroke carries no values on the GPU.".into()) };
        self.read_maps(smudge, (&self.alpha, &smudge.carried.0, &smudge.carried.1), tiles)
    }

    /// Each carried channel's own stroke alpha of `tiles` (a source with per-channel coverage;
    /// empty otherwise)
    pub fn read_channel_alphas(&self, tiles: &Tiles) -> Result<BTreeMap<Channel, TileImage>, String> {
        match &self.smudge {
            Some(smudge) => self.read_alphas_of(smudge, &smudge.carried.0, tiles),
            None => Ok(BTreeMap::new()),
        }
    }

    /// The per-channel alphas (R16 layers after the scalar values of `scalars`) of `tiles`
    fn read_alphas_of(&self, smudge: &GpuSmudge, scalars: &wgpu::Texture, tiles: &Tiles) -> Result<BTreeMap<Channel, TileImage>, String> {
        if !smudge.channel_alphas {
            return Ok(BTreeMap::new());
        }

        self.validate_readback_tiles(tiles)?;
        let (width, height) = (self.input.uv.width, self.input.uv.height);
        let layers: Vec<(Channel, u32)> =
            smudge.channels.iter().filter_map(|&(channel, color, layer)| Some((channel, smudge.alpha_layer(color, layer)?))).collect();
        let mut alphas: BTreeMap<Channel, TileImage> = layers.iter().map(|(channel, _)| (*channel, TileImage::new(width, height, 1))).collect();
        if tiles.is_empty() || layers.is_empty() {
            return Ok(alphas);
        }

        let tile_bytes = u64::from(SCALAR_TILE_WORDS) * 4 * layers.len() as u64;
        let per_chunk = ((self.device.limits().max_buffer_size / tile_bytes) as usize).clamp(1, CHUNK);
        let (device, queue) = (&self.device, &self.queue);
        let coordinates: Vec<_> = tiles.iter().copied().collect();
        for chunk in coordinates.chunks(per_chunk) {
            let bytes = chunk.len() as u64 * tile_bytes;
            let read = crate::gpu_trace::scoped(device, "GPU smudge alpha readback buffer", || {
                buffer(device, "tc_smudge_read_alphas", bytes, wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ)
            })?;
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("tc_smudge_read_alphas") });
            for (index, &tile) in chunk.iter().enumerate() {
                for (k, (_, layer)) in layers.iter().enumerate() {
                    let offset = index as u64 * tile_bytes + k as u64 * u64::from(SCALAR_TILE_WORDS) * 4;
                    encoder.copy_texture_to_buffer(layer_copy(scalars, tile, *layer), rows(&read, offset, ROW_BYTES), extent(TILE, TILE));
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
                for (index, &(x, y)) in chunk.iter().enumerate() {
                    for (k, (channel, _)) in layers.iter().enumerate() {
                        let at = index * (tile_bytes / 2) as usize + k * SCALAR_TILE_WORDS as usize * 2;
                        let data: Vec<u16> = (0..TILE as usize).flat_map(|row| words[at + row * 128..][..TILE as usize].iter().copied()).collect();
                        if data.iter().any(|&a| a != 0)
                            && let Some(image) = alphas.get_mut(channel)
                        {
                            image.set_tile(x, y, Some(std::sync::Arc::new(data)));
                        }
                    }
                }
            }
            read.unmap();
        }
        Ok(alphas)
    }

    /// Every lane of a smudge so far, for a CPU stroke that continues it: its symmetry copy, its
    /// previous center and, when copies drag their own trails, its alpha and values of `tiles`.
    pub fn read_smudge_lanes(&self, tiles: &Tiles) -> Result<Vec<SmudgeLane>, String> {
        let Some(smudge) = &self.smudge else { return Err("The stroke carries no values on the GPU.".into()) };
        if smudge.sources.is_empty() {
            return Ok(Vec::new());
        }

        let (device, queue) = (&self.device, &self.queue);
        let bytes = smudge.sources.len() as u64 * LANE_WORDS * 4;
        let read = crate::gpu_trace::scoped(device, "GPU smudge lane readback buffer", || {
            buffer(device, "tc_smudge_read_lanes", bytes, wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ)
        })?;
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("tc_smudge_read_lanes") });
        encoder.copy_buffer_to_buffer(&smudge.lane_state, 0, &read, 0, Some(bytes));
        let submitted = queue.submit([encoder.finish()]);
        let (send, receive) = std::sync::mpsc::channel();
        read.slice(..).map_async(wgpu::MapMode::Read, move |result| {
            let _ = send.send(result);
        });
        device.poll(wgpu::PollType::Wait { submission_index: Some(submitted), timeout: None }).map_err(|e| e.to_string())?;
        receive.recv().map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
        let state: Vec<u32> = bytemuck::try_cast_slice(&read.slice(..).get_mapped_range().map_err(|e| e.to_string())?).map_err(|e| e.to_string())?.to_vec();
        read.unmap();
        let mut lanes = Vec::new();
        for (index, (source, words)) in smudge.sources.iter().zip(state.as_chunks::<{ LANE_WORDS as usize }>().0).enumerate() {
            let previous = (words[0] != 0).then(|| [f32::from_bits(words[1]), f32::from_bits(words[2])]);
            let (carried, alphas) = match smudge.lanes.get(index).filter(|_| smudge.isolated) {
                Some(lane) => {
                    (Some(self.read_maps(smudge, (&lane.alpha, &lane.scalars, &lane.colors), tiles)?), self.read_alphas_of(smudge, &lane.scalars, tiles)?)
                }
                None => (None, BTreeMap::new()),
            };
            lanes.push(SmudgeLane { source: *source, previous, carried, alphas });
        }
        Ok(lanes)
    }

    /// An alpha map and carried values (scalar and color layers) of `tiles`
    fn read_maps(
        &self,
        smudge: &GpuSmudge,
        maps: (&wgpu::Texture, &wgpu::Texture, &wgpu::Texture),
        tiles: &Tiles,
    ) -> Result<(TileImage, BTreeMap<Channel, TileImage>), String> {
        self.validate_readback_tiles(tiles)?;
        let (width, height) = (self.input.uv.width, self.input.uv.height);
        let mut alpha = TileImage::new(width, height, 1);
        let mut values: BTreeMap<Channel, TileImage> =
            smudge.channels.iter().map(|(channel, color, _)| (*channel, TileImage::new(width, height, if *color { 3 } else { 1 }))).collect();
        if tiles.is_empty() {
            return Ok((alpha, values));
        }

        let (scalars, colors) = smudge.layers();
        let tile_bytes = u64::from(SCALAR_TILE_WORDS * (1 + scalars) + COLOR_TILE_WORDS * colors) * 4;
        let limits = self.device.limits();

        // One readback of the whole stroke at its end: chunked as the alpha readback is
        let per_chunk = ((limits.max_buffer_size / tile_bytes) as usize).clamp(1, CHUNK);
        let (device, queue) = (&self.device, &self.queue);
        let coordinates: Vec<_> = tiles.iter().copied().collect();
        for chunk in coordinates.chunks(per_chunk) {
            let bytes = chunk.len() as u64 * tile_bytes;
            let read = crate::gpu_trace::scoped(device, "GPU smudge readback buffer", || {
                buffer(device, "tc_smudge_read", bytes, wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ)
            })?;
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("tc_smudge_read") });
            for (index, &tile) in chunk.iter().enumerate() {
                let mut offset = index as u64 * tile_bytes;
                encoder.copy_texture_to_buffer(tile_copy(maps.0, tile.0 * TILE, tile.1 * TILE), rows(&read, offset, ROW_BYTES), extent(TILE, TILE));
                offset += u64::from(SCALAR_TILE_WORDS) * 4;
                for (_, color, layer) in &smudge.channels {
                    let (texture, row, words) = if *color { (maps.2, COLOR_ROW_BYTES, COLOR_TILE_WORDS) } else { (maps.1, ROW_BYTES, SCALAR_TILE_WORDS) };
                    encoder.copy_texture_to_buffer(layer_copy(texture, tile, *layer), rows(&read, offset, row), extent(TILE, TILE));
                    offset += u64::from(words) * 4;
                }
            }
            let submitted = queue.submit([encoder.finish()]);
            let slice = read.slice(..);
            let (send, receive) = std::sync::mpsc::channel();
            slice.map_async(wgpu::MapMode::Read, move |result| {
                let _ = send.send(result);
            });
            device.poll(wgpu::PollType::Wait { submission_index: Some(submitted), timeout: None }).map_err(|e| e.to_string())?;
            receive.recv().map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
            {
                let mapped = read.slice(..).get_mapped_range().map_err(|e| e.to_string())?;
                let words: &[u16] = bytemuck::try_cast_slice(&mapped).map_err(|e| e.to_string())?;
                for (index, &(x, y)) in chunk.iter().enumerate() {
                    let mut at = index * (tile_bytes / 2) as usize;
                    let scalar =
                        |at: usize| -> Vec<u16> { (0..TILE as usize).flat_map(|row| words[at + row * 128..][..TILE as usize].iter().copied()).collect() };
                    let tile_alpha = scalar(at);
                    at += SCALAR_TILE_WORDS as usize * 2;
                    if tile_alpha.iter().any(|a| *a != 0) {
                        alpha.set_tile(x, y, Some(std::sync::Arc::new(tile_alpha)));
                    }
                    for (channel, color, _) in &smudge.channels {
                        let data: Vec<u16> = if *color {
                            words[at..][..(COLOR_TILE_WORDS * 2) as usize]
                                .as_chunks::<4>()
                                .0
                                .iter()
                                .flat_map(|&[red, green, blue, _]| [red, green, blue])
                                .collect()
                        } else {
                            scalar(at)
                        };
                        at += if *color { COLOR_TILE_WORDS as usize * 2 } else { SCALAR_TILE_WORDS as usize * 2 };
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
    use texturecraft_geom::glam::{Mat3, Vec2, Vec3};
    use texturecraft_geom::{Bvh, UvGBuffer, primitives};
    use texturecraft_paint::{
        BrushAlpha, BrushSettings, Pickup, PickupMode, RasterCtx, Shape, Stamp, StampSource, StrokeCanvas, UvStamp, rasterize, rasterize_uv,
    };
    use texturecraft_texel::{TILE, TileImage, to_u16};

    use crate::gpu_brush::BrushInput;
    use crate::headless::Headless;

    const SIZE: u32 = 128;

    /// Five scalar channels (two source layers, a signed one among them) and base color with an
    /// edge at x 48 to drag across
    const CHANNELS: [Channel; 6] = [Channel::Roughness, Channel::Metallic, Channel::Height, Channel::Opacity, Channel::AmbientOcclusion, Channel::BaseColor];

    fn source() -> Composite {
        let mut composite = Composite::with_size(&CHANNELS, SIZE, SIZE);
        for y in 0..SIZE {
            for x in 0..SIZE {
                let left = x < 48;
                for (index, channel) in CHANNELS[..5].iter().enumerate() {
                    let value = if left { 0.9 - 0.1 * index as f32 } else { 0.1 + 0.05 * index as f32 };
                    composite.channels.get_mut(channel).unwrap().set(x, y, &[to_u16(value)]);
                }
                let color = if left { [0.8, 0.2, 0.1] } else { [0.1, 0.3, 0.7] };
                composite.channels.get_mut(&Channel::BaseColor).unwrap().set(x, y, &color.map(to_u16));
            }
        }
        composite
    }

    /// Texels whose 16-bit values differ by more than `step`, and the texels either side covers
    fn differing(cpu: &TileImage, gpu: &TileImage, alpha: &TileImage, step: u16) -> (usize, usize) {
        let (mut differ, mut covered) = (0, 0);
        for y in 0..SIZE {
            for x in 0..SIZE {
                if alpha.get(x, y)[0] == 0 {
                    continue;
                }

                covered += 1;
                differ += usize::from(cpu.get(x, y).iter().zip(gpu.get(x, y)).any(|(a, b)| a.abs_diff(b) > step));
            }
        }
        (differ, covered)
    }

    /// Texels the GPU paints (alpha above `step`) where the CPU leaves the stroke clear
    fn extra_paint(cpu: &TileImage, gpu: &TileImage, step: u16) -> usize {
        (0..SIZE).flat_map(|y| (0..SIZE).map(move |x| (x, y))).filter(|&(x, y)| cpu.get(x, y)[0] == 0 && gpu.get(x, y)[0] > step).count()
    }

    /// Smudge stamps drag the source on the GPU as `Pickup::stamp` does: the first stamp only
    /// picks up, a drag carries the edge along, a jump drags nothing, in the 2D and the 3D view,
    /// and with symmetry each copy drags its own trail.
    #[test]
    fn smudge_drags_values_on_the_gpu_as_on_the_cpu() {
        let Some(mut gpu) = Headless::for_required_tests() else { return };
        let mesh = Arc::new(primitives::plane(2.0, 4));
        let bvh = Arc::new(Bvh::new(&mesh));
        let uv = Arc::new(UvGBuffer::new(&mesh, 0, SIZE, SIZE).unwrap());
        let settings = BrushSettings { alpha: BrushAlpha::Round, backface_culling: false, ..Default::default() };
        let copy = |x: f32| Some(StampSource { origin: Vec3::ZERO, to_source: Mat3::from_diagonal(Vec3::new(x, 1.0, 1.0)) });

        // Dab centers in UV: a drag right across the edge, a jump, then a drag up; mirrored copies drag left
        let mut path: Vec<Vec2> = (0..24).map(|i| Vec2::new(0.3 + i as f32 * 0.012, 0.5)).collect();
        path.extend((0..8).map(|i| Vec2::new(0.75, 0.6 - i as f32 * 0.01)));

        // Single-tile chunks must all read the pre-stamp state and pick the center in their own 3D view
        for (world, isolated, one_tile_chunks) in
            [(false, false, false), (true, false, false), (false, true, false), (true, true, false), (false, false, true), (true, false, true)]
        {
            let case = format!("3D view {world}, copies {isolated}, one tile per chunk {one_tile_chunks}");
            let mut sources = vec![None];
            if isolated {
                sources = vec![copy(1.0), copy(-1.0)];
            }
            let centers: Vec<(Vec2, Option<StampSource>)> = path
                .iter()
                .flat_map(|center| {
                    sources.iter().map(move |source| (if *source == copy(-1.0) { Vec2::new(1.0 - center.x, center.y) } else { *center }, *source))
                })
                .collect();
            let pickup = || {
                let mut pickup = Pickup::new(PickupMode::Smudge { strength: 0.8 }, source(), uv.clone(), CHANNELS);
                if isolated {
                    pickup.isolate_copies();
                }
                pickup
            };
            let mut cpu = StrokeCanvas::new(SIZE, SIZE);
            cpu.pickup = Some(pickup());
            let input = BrushInput {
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
                smudge: pickup().smudge_source(),
            };
            let mut stroke = gpu.renderer.start_gpu_brush(&gpu.device, &gpu.queue, input).unwrap();
            if one_tile_chunks {
                stroke.smudge.as_mut().unwrap().chunk_limit = Some(1);
            }
            let shape = Shape::new(settings.alpha, None, None, settings.alpha_params);
            let mut tiles = super::Tiles::new();
            if world {
                let stamps: Vec<Stamp> = centers
                    .iter()
                    .map(|(center, source)| Stamp {
                        center: Vec3::new((center.x - 0.5) * 2.0, 0.0, (center.y - 0.5) * 2.0),
                        normal: Vec3::Y,
                        tangent: Vec3::X,
                        bitangent: Vec3::Z,
                        radius: 0.08,
                        flow: 0.9,
                        hardness: 0.6,
                        depth: 1.0,
                        seed: 0,
                        source: *source,
                    })
                    .collect();
                let context = RasterCtx {
                    mesh: &mesh,
                    bvh: &bvh,
                    gbuf: &uv,
                    material: 0,
                    depth: None,
                    eye: Vec3::Y * 4.0,
                    backface_culling: false,
                    angle_fade: settings.angle_fade,
                    shape,
                };

                // Two batches: the lanes and the previous centers carry over between appends
                for batch in stamps.chunks(stamps.len() / 2 + 1) {
                    rasterize(&mut cpu, &context, batch);
                    tiles.extend(stroke.append_world(batch).unwrap());
                }
            } else {
                let stamps: Vec<UvStamp> = centers
                    .iter()
                    .map(|(center, source)| UvStamp {
                        clip: None,
                        center: *center,
                        radius: 0.04,
                        angle: 0.0,
                        flow: 0.9,
                        hardness: 0.6,
                        seed: 0,
                        source: *source,
                    })
                    .collect();
                for batch in stamps.chunks(stamps.len() / 2 + 1) {
                    rasterize_uv(&mut cpu, &uv, shape, batch);
                    tiles.extend(stroke.append_uv(batch).unwrap());
                }
            }
            if one_tile_chunks {
                // Stamps reuse the deposit outputs of their chunk positions
                let smudge = stroke.smudge.as_ref().unwrap();
                assert_eq!(smudge.output_allocations, smudge.outputs.len(), "{case}: one output per chunk position");
            }
            let (alpha, values) = stroke.read_carried(&tiles).unwrap();
            let carried = &cpu.pickup.as_ref().unwrap().values;
            let (alpha_differ, covered) = differing(&cpu.alpha, &alpha, &cpu.alpha, 64);
            let alpha_differ = alpha_differ + extra_paint(&cpu.alpha, &alpha, 64);
            assert!(covered > 500, "{case}: the stroke deposits ({covered} texels)");
            assert!(alpha_differ * 200 <= covered, "{case}: {alpha_differ}/{covered} alpha texels differ");
            for channel in CHANNELS {
                let (differ, _) = differing(&carried[&channel], &values[&channel], &cpu.alpha, 64);
                assert!(differ * 200 <= covered, "{case}: {differ}/{covered} {channel:?} texels differ");
            }

            // The drag carried the edge's left value right of it (the oracle must see a smudge)
            let dragged = (52..80).any(|x| carried[&Channel::Roughness].get(x, SIZE / 2)[0] > to_u16(0.3));
            assert!(dragged, "{case}: the CPU smudge drags the edge");
            assert_eq!(tiles.iter().filter(|tile| tile.0 * TILE >= SIZE).count(), 0);
        }
    }

    /// Pickups with per-channel coverage paint each channel's own alpha on the GPU as the CPU
    /// does: a smudge of a layer's own paint (channels painted in different places, one partly
    /// covered), with mirrored copies dragging their own trails, and a clone of a layer whose
    /// channels differ in coverage, stamp by stamp
    #[test]
    fn per_channel_pickups_match_the_cpu() {
        use std::collections::BTreeMap;

        let Some(mut gpu) = Headless::for_required_tests() else { return };
        let mesh = Arc::new(primitives::plane(2.0, 4));
        let bvh = Arc::new(Bvh::new(&mesh));
        let uv = Arc::new(UvGBuffer::new(&mesh, 0, SIZE, SIZE).unwrap());
        let settings = BrushSettings { alpha: BrushAlpha::Round, backface_culling: false, ..Default::default() };
        let channels = [Channel::Roughness, Channel::Metallic, Channel::BaseColor];

        // Vary channel coverage independently across both axes
        let paint: BTreeMap<Channel, TileImage> = channels
            .iter()
            .map(|&channel| {
                let components = channel.components();
                let mut image = TileImage::new(SIZE, SIZE, components + 1);
                for y in 0..SIZE {
                    for x in 0..SIZE {
                        let (value, coverage) = match channel {
                            Channel::Roughness if x < 48 => (0.8, 1.0),
                            Channel::Metallic if y < 70 => (0.6 - x as f32 / 400.0, 0.5),
                            Channel::BaseColor if (40..90).contains(&x) => (0.3 + y as f32 / 300.0, 0.9),
                            _ => continue,
                        };
                        let mut texel = vec![to_u16(value * coverage); components];
                        texel.push(to_u16(coverage));
                        image.set(x, y, &texel);
                    }
                }
                (channel, image)
            })
            .collect();
        let flat: Vec<(Channel, (u32, u32), Vec<u16>)> = paint
            .iter()
            .flat_map(|(channel, image)| image.allocated().filter_map(|tile| Some((*channel, tile, image.tile(tile.0, tile.1)?.to_vec()))).collect::<Vec<_>>())
            .collect();
        let copy = |x: f32| Some(StampSource { origin: Vec3::ZERO, to_source: Mat3::from_diagonal(Vec3::new(x, 1.0, 1.0)) });
        let path: Vec<Vec2> = (0..20).map(|i| Vec2::new(0.25 + i as f32 * 0.015, 0.5)).collect();

        for case in ["own paint smudge", "own paint smudge with copies", "layer clone"] {
            let isolated = case.ends_with("copies");
            let pickup = || {
                let mut pickup = if case == "layer clone" {
                    Pickup::from_layer(PickupMode::Clone { offset: [-20, -9] }, &flat, (SIZE, SIZE), uv.clone(), channels)
                } else {
                    Pickup::from_paint(PickupMode::Smudge { strength: 0.8 }, paint.clone(), uv.clone(), channels)
                };
                if isolated {
                    pickup.isolate_copies();
                }
                pickup
            };
            let source = pickup().smudge_source().expect("a source with per-channel coverage");
            assert!(source.coverage.is_some(), "{case}");
            let sources = if isolated { vec![copy(1.0), copy(-1.0)] } else { vec![None] };
            let stamps: Vec<UvStamp> = path
                .iter()
                .flat_map(|center| {
                    sources.iter().map(move |source| {
                        let center = if *source == copy(-1.0) { Vec2::new(1.0 - center.x, center.y) } else { *center };
                        UvStamp { clip: None, center, radius: 0.05, angle: 0.0, flow: 0.9, hardness: 0.6, seed: 0, source: *source }
                    })
                })
                .collect();

            let mut cpu = StrokeCanvas::new(SIZE, SIZE);
            cpu.pickup = Some(pickup());
            let shape = Shape::new(settings.alpha, None, None, settings.alpha_params);
            let input = BrushInput {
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
                smudge: Some(source),
            };
            let mut stroke = gpu.renderer.start_gpu_brush(&gpu.device, &gpu.queue, input).unwrap();
            let mut tiles = super::Tiles::new();
            for batch in stamps.chunks(stamps.len() / 2 + 1) {
                rasterize_uv(&mut cpu, &uv, shape, batch);
                tiles.extend(stroke.append_uv(batch).unwrap());
            }
            let (alpha, values) = stroke.read_carried(&tiles).unwrap();
            let alphas = stroke.read_channel_alphas(&tiles).unwrap();
            let pickup = cpu.pickup.as_ref().unwrap();
            let cpu_alphas = pickup.channel_alphas().expect("the CPU keeps an alpha per channel");

            let (alpha_differ, covered) = differing(&cpu.alpha, &alpha, &cpu.alpha, 64);
            let alpha_differ = alpha_differ + extra_paint(&cpu.alpha, &alpha, 64);
            assert!(covered > 300, "{case}: the stroke deposits ({covered} texels)");
            assert!(alpha_differ * 200 <= covered, "{case}: {alpha_differ}/{covered} stroke alpha texels differ");
            for channel in channels {
                let (expected, actual) = (&cpu_alphas[&channel], &alphas[&channel]);
                let (differ, painted) = differing(expected, actual, expected, 64);
                let differ = differ + extra_paint(expected, actual, 64);
                assert!(differ * 200 <= covered, "{case}: {differ}/{painted} {channel:?} alpha texels differ");
                let (differ, _) = differing(&pickup.values[&channel], &values[&channel], expected, 64);
                assert!(differ * 200 <= covered, "{case}: {differ}/{painted} {channel:?} texels differ");
            }

            // The channels' alphas differ: Metallic is half covered where Roughness is full
            let (roughness, metallic) = (&cpu_alphas[&Channel::Roughness], &cpu_alphas[&Channel::Metallic]);
            let unequal = (0..SIZE).flat_map(|y| (0..SIZE).map(move |x| (x, y))).any(|(x, y)| roughness.get(x, y)[0].abs_diff(metallic.get(x, y)[0]) > 4096);
            assert!(unequal, "{case}: the channels deposit by their own coverage");
        }
    }

    /// Two walls 4 apart sharing their UVs, a smudge dragged on the wall that does not own the
    /// texels in the G-buffer, exactly along a texel edge: every stamp's center is a tie between
    /// two rows, and the GPU picks the same center as the CPU (the first row-major of the tied
    /// texels, distances of the surface each texel's dab reaches)
    #[test]
    fn tied_smudge_centers_on_shared_uvs_match_the_cpu() {
        let Some(mut gpu) = Headless::for_required_tests() else { return };
        let wall = |shift: f32| [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)].map(|(x, y)| Vec3::new(x + shift, y, 0.0));
        let uvs = [(0.1, 0.9), (0.9, 0.9), (0.1, 0.1), (0.9, 0.1)].map(|(u, v)| Vec2::new(u, v));
        let mesh = texturecraft_geom::Mesh::from_parts(
            wall(0.0).into_iter().chain(wall(4.0)).collect(),
            Some(vec![Vec3::Z; 8]),
            uvs.into_iter().chain(uvs).collect(),
            vec![0, 1, 2, 2, 1, 3, 4, 5, 6, 6, 5, 7],
            "Walls sharing UVs",
        )
        .unwrap();
        let mesh = Arc::new(mesh);
        let bvh = Arc::new(Bvh::new(&mesh));
        let uv = Arc::new(UvGBuffer::new(&mesh, 0, SIZE, SIZE).unwrap());
        assert!(uv.shared_surfaces);
        let settings = BrushSettings { alpha: BrushAlpha::Round, backface_culling: false, ..Default::default() };
        let shape = Shape::new(settings.alpha, None, None, settings.alpha_params);

        // y 0 is v 0.5, the edge between texel rows 63 and 64; x -0.6 to 0.4 crosses the source's edge
        let stamps: Vec<Stamp> = (0..24)
            .map(|i| Stamp {
                center: Vec3::new(-0.6 + i as f32 * 0.044, 0.0, 0.0),
                normal: Vec3::Z,
                tangent: Vec3::X,
                bitangent: Vec3::Y,
                radius: 0.12,
                flow: 0.9,
                hardness: 0.6,
                depth: 1.0,
                seed: 0,
                source: None,
            })
            .collect();
        let pickup = || Pickup::new(PickupMode::Smudge { strength: 0.8 }, source(), uv.clone(), CHANNELS);
        let mut cpu = StrokeCanvas::new(SIZE, SIZE);
        cpu.pickup = Some(pickup());
        let input = BrushInput {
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
            smudge: pickup().smudge_source(),
        };
        let mut stroke = gpu.renderer.start_gpu_brush(&gpu.device, &gpu.queue, input).unwrap();
        let context = RasterCtx {
            mesh: &mesh,
            bvh: &bvh,
            gbuf: &uv,
            material: 0,
            depth: None,
            eye: Vec3::new(0.0, 0.0, 4.0),
            backface_culling: false,
            angle_fade: settings.angle_fade,
            shape,
        };
        rasterize(&mut cpu, &context, &stamps);
        let tiles = stroke.append_world(&stamps).unwrap();
        let (alpha, values) = stroke.read_carried(&tiles).unwrap();
        let carried = &cpu.pickup.as_ref().unwrap().values;
        let (alpha_differ, covered) = differing(&cpu.alpha, &alpha, &cpu.alpha, 64);
        let alpha_differ = alpha_differ + extra_paint(&cpu.alpha, &alpha, 64);
        assert!(covered > 300 && alpha_differ == 0, "{alpha_differ}/{covered} alpha texels differ");
        for channel in CHANNELS {
            let (differ, _) = differing(&carried[&channel], &values[&channel], &cpu.alpha, 64);
            assert_eq!(differ, 0, "{channel:?}: {differ}/{covered} texels differ");
        }
        let dragged = (52..80).any(|x| carried[&Channel::Roughness].get(x, SIZE / 2)[0] > to_u16(0.3));
        assert!(dragged, "the CPU smudge drags the edge");
    }
}
