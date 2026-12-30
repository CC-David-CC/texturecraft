//! Pack the document's exact scalar channels and its baked occlusion into RGB8 for export.

use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicU64, Ordering},
};
use texturecraft_compose::orm_export::{OrmExport, OrmExportDevice, OrmSources};
use texturecraft_texel::{TILE, TILE_AREA, TileImage};

use crate::cached_pipelines::CachedPipelines;
use crate::gpu_memory::StagingBudget;
use crate::gpu_trace::scoped;

mod resident_inputs;
use resident_inputs::ResidentInputs;

const CHANNEL_COUNT: usize = 3;
const COVERAGE_WORD_TEXELS: usize = u32::BITS as usize;

// Dispatch and bindings must match export_orm.wgsl
const WORKGROUP_THREADS: u32 = 64;
const TEXELS_PER_THREAD: u32 = 4;
const STORAGE_BINDINGS: u32 = 4;
const UNIFORM_BYTES: u64 = size_of::<[u32; 4]>() as u64;

pub struct GpuOrmExport {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: OnceLock<wgpu::ComputePipeline>,
    inputs: Mutex<Option<ResidentInputs>>,
    budget: AtomicU64,
}

impl GpuOrmExport {
    pub fn new(device: wgpu::Device, queue: wgpu::Queue) -> Self {
        Self { device, queue, pipeline: OnceLock::new(), inputs: Mutex::default(), budget: AtomicU64::new(u64::MAX) }
    }

    fn upload_inputs(&self, input: &OrmExport<'_>, limit_bytes: u64) -> Option<ResidentInputs> {
        let cols = input.width.div_ceil(TILE);
        let rows = input.height.div_ceil(TILE);
        let slots = usize::try_from(u64::from(cols) * u64::from(rows)).ok()?;
        let table_words = slots.checked_mul(CHANNEL_COUNT)?;
        let limit_words = usize::try_from(limit_bytes / size_of::<u32>() as u64).ok()?;
        if table_words > limit_words {
            return None;
        }

        let mut table = Vec::new();
        table.try_reserve_exact(table_words).ok()?;
        table.resize(table_words, 0u32);
        let mut tiles = Vec::new();
        let mut words = table.len();

        for tile_y in 0..rows {
            for tile_x in 0..cols {
                let first = ((tile_y * cols + tile_x) as usize) * CHANNEL_COUNT;
                for (channel, image) in input.channels.iter().enumerate() {
                    if let Some(data) = image.and_then(|image| image.tile(tile_x, tile_y)) {
                        if data.len() != TILE_AREA {
                            return None;
                        }

                        table[first + channel] = u32::try_from(words).ok()?;
                        words = words.checked_add(TILE_AREA / 2)?;
                        if words > limit_words {
                            return None;
                        }

                        tiles.push(data);
                    }
                }
            }
        }

        let byte_count = words.checked_mul(size_of::<u32>())?;
        let usage = wgpu::BufferUsages::STORAGE;
        let bake = input.baked_ao.map_or(&[1.0][..], |plane| plane.as_slice());
        let (tiles, occlusion) = StagingBudget::default()
            .upload_mesh(&self.device, &self.queue, "ORM export inputs", |staging| {
                let tile_buffer = StagingBudget::mesh_buffer(&self.device, "tc_orm_tiles", byte_count as u64, usage);

                // Native tiles follow the offset table without a second packed copy on the CPU
                let mut pieces = std::iter::once(bytemuck::cast_slice(&table)).chain(tiles.into_iter().map(bytemuck::cast_slice));
                let mut remaining = &[][..];
                staging.write_buffer_with(&self.device, &self.queue, &tile_buffer, 0, byte_count, |_, mut view| {
                    while !view.is_empty() {
                        if remaining.is_empty() {
                            remaining = pieces.next().ok_or("Missing tile data in ORM export upload")?;
                        }

                        let copy_bytes = remaining.len().min(view.len());
                        let (mut destination, tail) = view.split_at(copy_bytes);
                        destination.copy_from_slice(&remaining[..copy_bytes]);
                        remaining = &remaining[copy_bytes..];
                        view = tail;
                    }

                    Ok(())
                })?;

                let occlusion = staging.upload_buffer(&self.device, &self.queue, "tc_orm_bake", bytemuck::cast_slice(bake), usage)?;
                Ok((tile_buffer, occlusion))
            })
            .ok()?;

        Some(ResidentInputs {
            size: (input.width, input.height),
            channels: input.channels.map(|image| image.map(TileImage::identity)),
            bake: input.baked_ao.map(Arc::downgrade),
            tiles,
            occlusion,
        })
    }

    fn upload_sources(&self, staging: &mut StagingBudget, sources: OrmSources<'_>, source_bytes: u64) -> Result<wgpu::Buffer, String> {
        let usage = wgpu::BufferUsages::STORAGE;
        if let OrmSources::Padding { flat, crossed: [] } = sources {
            return staging.upload_buffer(&self.device, &self.queue, "tc_orm_sources", bytemuck::cast_slice(flat), usage);
        }

        let buffer = StagingBudget::mesh_buffer(&self.device, "tc_orm_sources", source_bytes, usage);
        let source_bytes = usize::try_from(source_bytes).map_err(|error| error.to_string())?;
        let word_bytes = size_of::<u32>();

        staging.write_buffer_with(&self.device, &self.queue, &buffer, 0, source_bytes, |start, mut view| {
            let first_word = start / word_bytes;
            match sources {
                OrmSources::Coverage(mask) => {
                    let remaining = &mask[first_word * COVERAGE_WORD_TEXELS..];
                    let words = view.len() / word_bytes;
                    for (word, texels) in remaining.chunks(COVERAGE_WORD_TEXELS).take(words).enumerate() {
                        let bits = texels.iter().enumerate().fold(0, |bits, (index, &covered)| bits | (u32::from(covered) << index));
                        let offset = word * word_bytes;
                        view.slice(offset..offset + word_bytes).copy_from_slice(&bits.to_ne_bytes());
                    }
                }
                OrmSources::Padding { flat, crossed } => {
                    let end_word = first_word + view.len() / word_bytes;
                    view.copy_from_slice(bytemuck::cast_slice(&flat[first_word..end_word]));

                    // Patch just the seam overrides that fall in this staging window
                    let first = crossed.partition_point(|&(texel, _)| (texel as usize) < first_word);
                    for &(texel, source) in &crossed[first..] {
                        if texel as usize >= end_word {
                            break;
                        }

                        if flat[texel as usize] != u32::MAX && flat[texel as usize] != texel {
                            let offset = (texel as usize - first_word) * word_bytes;
                            view.slice(offset..offset + word_bytes).copy_from_slice(&source.to_ne_bytes());
                        }
                    }
                }
            }

            Ok(())
        })?;

        Ok(buffer)
    }

    fn pipeline(&self) -> Option<&wgpu::ComputePipeline> {
        if self.pipeline.get().is_none() {
            let pipeline = scoped(&self.device, "ORM export pipeline", || {
                let shader = self.device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("tc_export_orm"),
                    source: wgpu::ShaderSource::Wgsl(include_str!("shaders/export_orm.wgsl").into()),
                });

                self.device.cached_compute_pipeline(wgpu::ComputePipelineDescriptor {
                    label: Some("tc_export_orm"),
                    layout: None,
                    module: &shader,
                    entry_point: Some("pack"),
                    compilation_options: Default::default(),
                    cache: None,
                })
            })
            .ok()?;
            let _ = self.pipeline.set(pipeline);
        }

        self.pipeline.get()
    }
}

impl OrmExportDevice for GpuOrmExport {
    fn set_memory_budget(&self, bytes: u64) {
        if bytes < self.budget.swap(bytes, Ordering::Relaxed)
            && let Ok(mut cache) = self.inputs.lock()
        {
            *cache = None;
        }
    }

    fn pack_orm(&self, input: OrmExport<'_>) -> Option<Vec<u8>> {
        let pixels = u64::from(input.width) * u64::from(input.height);

        // Four consecutive texels form three tightly packed u32 output words
        if pixels == 0 || !pixels.is_multiple_of(u64::from(TEXELS_PER_THREAD)) || pixels > u64::from(u32::MAX) {
            return None;
        }

        let limits = self.device.limits();
        let limit = limits.max_storage_buffer_binding_size.min(limits.max_buffer_size);
        let (source_texels, source_words, masked) = match input.sources {
            OrmSources::Coverage(mask) => (mask.len(), pixels.div_ceil(COVERAGE_WORD_TEXELS as u64), true),
            OrmSources::Padding { flat, crossed } => {
                if crossed.last().is_some_and(|&(texel, _)| u64::from(texel) >= pixels) || !crossed.windows(2).all(|pair| pair[0].0 < pair[1].0) {
                    return None;
                }

                (flat.len(), pixels, false)
            }
        };
        let source_bytes = source_words * size_of::<u32>() as u64;
        let output_bytes = pixels * CHANNEL_COUNT as u64;
        let bake_bytes = input.baked_ao.map_or(1, |_| pixels) * size_of::<f32>() as u64;

        if source_texels as u64 != pixels
            || input.baked_ao.is_some_and(|plane| plane.len() as u64 != pixels)
            || source_bytes > limit
            || output_bytes > limit
            || bake_bytes > limit
            || limits.max_storage_buffers_per_shader_stage < STORAGE_BINDINGS
            || limits.max_compute_invocations_per_workgroup < WORKGROUP_THREADS
            || limits.max_compute_workgroup_size_x < WORKGROUP_THREADS
            || input.channels.iter().flatten().any(|img| img.width() != input.width || img.height() != input.height || img.comps() != 1)
        {
            return None;
        }

        let max_groups = limits.max_compute_workgroups_per_dimension;
        let groups = u32::try_from(pixels.div_ceil(u64::from(WORKGROUP_THREADS * TEXELS_PER_THREAD))).ok()?;
        let cols = groups.min(max_groups);
        if cols == 0 || groups.div_ceil(cols) > max_groups {
            return None;
        }

        // Count both RGB buffers and one window of pending writes before caching any input
        let mut cache = self.inputs.lock().ok()?;
        let tile_budget =
            self.budget.load(Ordering::Relaxed).checked_sub(source_bytes + 2 * output_bytes + bake_bytes + UNIFORM_BYTES + StagingBudget::BYTES as u64)?;

        let pipeline = self.pipeline()?;
        if !cache.as_ref().is_some_and(|resident| resident.matches(&input)) {
            *cache = None;
            *cache = self.upload_inputs(&input, tile_budget.min(limit));
        }

        let resident = cache.as_ref()?;
        if resident.tiles.size() > tile_budget {
            return None;
        }

        // Stage coverage bits or seam-adjusted indices without a full intermediate image
        let flags = u32::from(input.baked_ao.is_some()) | (u32::from(masked) << 1);
        let (sources, params) = StagingBudget::for_frame()
            .upload_mesh(&self.device, &self.queue, "ORM export parameters", |staging| {
                let sources = self.upload_sources(staging, input.sources, source_bytes)?;
                let params = staging.upload_buffer(
                    &self.device,
                    &self.queue,
                    "tc_orm_params",
                    bytemuck::cast_slice(&[input.width, input.height, input.background, flags]),
                    wgpu::BufferUsages::UNIFORM,
                )?;
                Ok((sources, params))
            })
            .ok()?;

        let (staging, submission) = scoped(&self.device, "ORM export", || {
            let buffer =
                |label, usage| self.device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size: output_bytes, usage, mapped_at_creation: false });
            let output = buffer("tc_orm_rgb", wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC);
            let staging = buffer("tc_orm_readback", wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ);

            let buffers = [&params, &resident.tiles, &resident.occlusion, &sources, &output];
            let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("tc_export_orm"),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &std::array::from_fn::<_, 5, _>(|i| wgpu::BindGroupEntry { binding: i as u32, resource: buffers[i].as_entire_binding() }),
            });

            let mut encoder = self.device.create_command_encoder(&Default::default());
            {
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, &group, &[]);
                pass.dispatch_workgroups(cols, groups.div_ceil(cols), 1);
            }
            encoder.copy_buffer_to_buffer(&output, 0, &staging, 0, output_bytes);
            let index = self.queue.submit([encoder.finish()]);
            (staging, index)
        })
        .ok()?;

        let mut bytes = Vec::new();
        bytes.try_reserve_exact(usize::try_from(output_bytes).ok()?).ok()?;

        let (sender, receiver) = std::sync::mpsc::channel();
        staging.slice(..).map_async(wgpu::MapMode::Read, move |result| {
            let _ = sender.send(result);
        });
        self.device.poll(wgpu::PollType::Wait { submission_index: Some(submission), timeout: None }).ok()?;
        receiver.recv().ok()?.ok()?;

        bytes.extend_from_slice(&staging.slice(..).get_mapped_range().ok()?);
        staging.unmap();

        Some(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use texturecraft_texel::from_u16;

    #[test]
    fn orm_export_packs_native_tiles_defaults_bake_and_updated_inputs() {
        let Some(gpu) = crate::headless::Headless::for_required_tests() else { return };
        let device = GpuOrmExport::new(gpu.device.clone(), gpu.queue.clone());

        // Only the first tile has painted values
        let width = TILE * 2;
        let mut ao = TileImage::new(width, 1, 1);
        let mut roughness = TileImage::new(width, 1, 1);
        for x in 0..TILE {
            ao.set(x, 0, &[(x * 997 + 47) as u16]);
            roughness.set(x, 0, &[(x * 853 + 97) as u16]);
        }

        let mut bake = Arc::new((0..width).map(|x| (x as f32 + 1.0) / width as f32).collect::<Vec<_>>());
        let unpainted = TILE + 1;
        let mut sources: Vec<_> = (0..width).collect();
        sources[0] = u32::MAX;
        sources[1] = unpainted;
        sources[width as usize - 1] = 3;

        let check = |ao: &TileImage, bake: &Arc<Vec<f32>>| {
            let input = OrmExport {
                width,
                height: 1,
                channels: [Some(ao), Some(&roughness), None],
                baked_ao: Some(bake),
                sources: OrmSources::Padding { flat: &sources, crossed: &[] },
                background: 0x0080ff,
            };
            let quantize = |v: f32| (v * 255.0 + 0.5) as u8;
            let expected: Vec<_> = sources
                .iter()
                .flat_map(|&source| {
                    if source == u32::MAX {
                        return [255, 128, 0];
                    }

                    let paint = if source < TILE { from_u16(ao.get(source, 0)[0]) } else { 1.0 };
                    let rough = if source < TILE { from_u16(roughness.get(source, 0)[0]) } else { 0.5 };
                    [quantize(paint * bake[source as usize]), quantize(rough), 0]
                })
                .collect();

            let pixels = device.pack_orm(input).expect("GPU should handle this export");

            assert_eq!(pixels, expected);
        };

        check(&ao, &bake);
        check(&ao, &bake);

        ao.set(TILE / 2, 0, &[u16::MAX]);
        check(&ao, &bake);

        Arc::make_mut(&mut bake)[unpainted as usize] = 0.0;
        check(&ao, &bake);

        device.set_memory_budget(1);
        assert!(device.inputs.lock().unwrap().is_none());
    }
}

#[cfg(test)]
mod counting_orm_export_device;
#[cfg(test)]
mod export_tests;
