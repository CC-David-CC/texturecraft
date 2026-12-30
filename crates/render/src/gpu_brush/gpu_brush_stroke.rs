use super::dab_batch::DabBatch;
use super::{
    Arc, BTreeMap, BrushInput, CHUNK, Dab, GpuStencil, PROJECTION_READBACK_TILES, PROJECTION_TILE_BYTES, Parameters, ProjectedTiles, ROW_BYTES, SpareAlpha,
    Stamp, SurfaceCovers, TILE, TILE_BYTES, TileDabs, TileImage, Tiles, UvStamp, Vec2, Visibility, buffer, buffer_copy, covered_tiles, extent, footprint,
    storage, tile_copy,
};
use crate::buffer_init::BufferInit as _;

pub struct GpuBrushStroke {
    pub(super) input: BrushInput,
    pub(super) pipeline: wgpu::ComputePipeline,
    pub(super) device: wgpu::Device,
    pub(super) queue: wgpu::Queue,
    pub(super) surface: (wgpu::TextureView, wgpu::Buffer),
    pub(super) visibility: Visibility,
    pub(super) alpha: wgpu::Texture,
    pub(super) view: wgpu::TextureView,
    pub(super) tip: wgpu::TextureView,
    pub(super) params: Parameters,
    pub(super) scratch: Option<wgpu::Buffer>,
    #[cfg(test)]
    pub(super) failing_scratch_allocations: u8,
    pub(super) projection: Option<(GpuStencil, wgpu::ComputePipeline)>,
    pub(super) uv_coverage_only: bool,
    /// The other surfaces sharing a texel's UVs (an empty list on most meshes)
    pub(super) covers: SurfaceCovers,
    /// The alpha tiles the stroke wrote, cleared when the next stroke reuses its map
    pub(super) written: Tiles,
    pub(super) spare_alpha: SpareAlpha,
    /// A smudge stroke's source, carried values and lanes
    pub(super) smudge: Option<super::smudge::GpuSmudge>,
    /// A clone stroke's source, read at the clone offset
    pub(super) clone_source: Option<super::clone_source::GpuClone>,
    /// Frees the compositor's cached GPU inputs before an append's one retry after running out of
    /// GPU memory (`set_release_inputs`)
    pub(super) release_inputs: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
}

impl Drop for GpuBrushStroke {
    fn drop(&mut self) {
        if let Ok(mut spare) = self.spare_alpha.lock() {
            *spare = Some((self.alpha.clone(), std::mem::take(&mut self.written)));
        }
    }
}

impl GpuBrushStroke {
    /// What frees the compositor's cached GPU inputs when an append runs out of GPU memory
    pub fn set_release_inputs(&mut self, release: std::sync::Arc<dyn Fn() + Send + Sync>) {
        self.release_inputs = Some(release);
    }

    pub fn view(&self) -> wgpu::TextureView {
        self.view.clone()
    }

    pub fn stencil(&self) -> Option<GpuStencil> {
        self.projection.as_ref().map(|(stencil, _)| stencil.clone())
    }

    /// A clone's or smudge's carried values where the live compositor reads them (no readback)
    pub fn carried(&self) -> Option<crate::gpu_composite::LiveCarried> {
        if let Some(clone) = &self.clone_source {
            return Some(clone.live(self.params.clone_offset));
        }

        self.smudge.as_ref().map(super::smudge::GpuSmudge::live)
    }

    pub fn append_world(&mut self, stamps: &[Stamp]) -> Result<Tiles, String> {
        self.append_world_with(stamps, true)
    }

    /// World dabs; without `use_view` they skip the camera's visibility test and backface
    /// culling, as the CPU paints a 3D path's surface samples
    pub fn append_world_with(&mut self, stamps: &[Stamp], use_view: bool) -> Result<Tiles, String> {
        if self.uv_coverage_only {
            return Err("World dabs require a stroke with surface geometry.".into());
        }

        let mut batch = DabBatch::new(self.smudge.is_some());
        let input = &self.input;
        let size = Vec2::new(input.uv.width as f32, input.uv.height as f32);
        for stamp in stamps {
            if !stamp.radius.is_finite() || stamp.radius <= 0.0 || !stamp.center.is_finite() {
                continue;
            }

            let (source, to_source) = match stamp.source {
                Some(source) => (source.origin.extend(1.0).to_array(), source.to_source.to_cols_array_2d().map(|[x, y, z]| [x, y, z, 0.0])),
                None => ([0.0; 4], [[0.0; 4]; 3]),
            };
            let dab = Dab {
                center: stamp.center.extend(stamp.radius).to_array(),
                normal: stamp.normal.extend(stamp.depth).to_array(),
                tangent: stamp.tangent.extend(stamp.flow).to_array(),
                bitangent: stamp.bitangent.extend(stamp.hardness).to_array(),
                seed: stamp.seed,
                padding: [0; 3],
                source,
                to_source,
            };
            let extent = stamp.world_extent();
            let mut touched = Tiles::new();
            input.bvh.query_box(stamp.center - extent, stamp.center + extent, |triangle| {
                if input.mesh.material_of(triangle as usize) == Some(input.material)
                    && let Some((lo, hi)) = footprint(&input.mesh, triangle, stamp)
                {
                    touched.extend(covered_tiles(lo * size, hi * size, size));
                }
            });
            batch.push(dab, touched, stamp.source);
        }
        let viewed = self.params;
        if !use_view {
            self.params.flags[1] = 0;
            self.params.view_scale[3] = 0.0;
        }
        let painted = batch.paint(self, false);
        self.params = viewed;
        painted
    }

    pub fn append_uv(&mut self, stamps: &[UvStamp]) -> Result<Tiles, String> {
        let mut batch = DabBatch::new(self.smudge.is_some());
        let size = Vec2::new(self.input.uv.width as f32, self.input.uv.height as f32);
        for stamp in stamps {
            if !stamp.radius.is_finite() || stamp.radius <= 0.0 || !stamp.center.is_finite() {
                continue;
            }

            let center = stamp.center * size;
            let radius = stamp.radius * size.x;
            let (sin, cos) = stamp.angle.to_radians().sin_cos();
            let clip = stamp.clip.unwrap_or([0, 0, self.input.uv.width, self.input.uv.height]).map(|v| v as f32);
            let dab = Dab {
                center: [center.x, center.y, 0.0, radius],
                // UV dabs reuse the normal's slots for tile bounds
                normal: clip,
                tangent: [cos, sin, 0.0, stamp.flow],
                bitangent: [0.0, 0.0, 0.0, stamp.hardness],
                seed: stamp.seed,
                padding: [0; 3],
                source: [0.0; 4],
                to_source: [[0.0; 4]; 3],
            };
            let reach = Vec2::splat(radius * Stamp::PLANAR_RADIUS_SCALE);
            let lower = (center - reach).max(Vec2::new(clip[0], clip[1]));
            let upper = (center + reach).min(Vec2::new(clip[2], clip[3]));
            let touched: Tiles = covered_tiles(lower, upper, size).collect();
            batch.push(dab, touched, stamp.source);
        }

        batch.paint(self, true)
    }

    /// The brush shader uses 0 for world dabs, 1 for UV with geometry and 2 for packed UV coverage.
    pub(super) fn dab_mode(&self, uv: bool) -> u32 {
        u32::from(uv) + u32::from(self.uv_coverage_only)
    }

    pub(super) fn dispatch(&mut self, tiles: &TileDabs, dabs: &[Dab], uv: bool) -> Result<(), String> {
        if tiles.is_empty() || dabs.is_empty() {
            return Ok(());
        }

        let bytes = tiles.len().min(CHUNK) as u64 * TILE_BYTES;
        if self.scratch.as_ref().is_none_or(|buffer| buffer.size() < bytes) {
            let mut scratch = self.allocate_dispatch_scratch(bytes);
            if let Err(error) = &scratch
                && crate::gpu_memory::is_out_of_memory(error)
                && let Some(release) = self.release_inputs.clone()
            {
                // Retry before any dab writes coverage
                self.scratch = None;
                log::warn!("GPU brush ran out of memory, freeing cached GPU inputs and retrying: {error}");
                release();
                scratch = self.allocate_dispatch_scratch(bytes);
            }

            self.scratch = Some(scratch?);
        }

        let scratch = self.scratch.as_ref().ok_or("brush scratch buffer missing")?;
        let mut params = self.params;
        params.flags[0] = self.dab_mode(uv);
        self.written.extend(tiles.keys());
        let coordinates: Vec<_> = tiles.iter().collect();
        let (device, queue) = (&self.device.clone(), &self.queue.clone());
        crate::gpu_trace::scoped(device, "GPU brush dispatch", || {
            let uniform = device.buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("tc_brush_parameters"),
                contents: bytemuck::bytes_of(&params),
                usage: wgpu::BufferUsages::UNIFORM,
            });
            let dabs = storage(device, "tc_brush_dabs", dabs);
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("tc_brush") });
            for chunk in coordinates.chunks(CHUNK) {
                let cells = self.tile_cells(chunk.iter().map(|&(&tile, indices)| (tile, indices.as_slice())));
                let cells = storage(device, "tc_brush_tiles", &cells);
                let bind = self.inputs_bind_group(&self.pipeline.get_bind_group_layout(0), &uniform, &dabs, &cells, scratch);
                {
                    let mut pass = encoder.begin_compute_pass(&Default::default());
                    pass.set_pipeline(&self.pipeline);
                    pass.set_bind_group(0, &bind, &[]);
                    pass.dispatch_workgroups(TILE / 16, TILE / 8, chunk.len() as u32);
                }
                for (i, (&(x, y), _)) in chunk.iter().copied().enumerate() {
                    encoder.copy_buffer_to_texture(buffer_copy(scratch, i), tile_copy(&self.alpha, x * TILE, y * TILE), extent(TILE, TILE));
                }
            }
            queue.submit([encoder.finish()]);
            Ok::<_, String>(())
        })?
    }

    fn allocate_dispatch_scratch(&mut self, bytes: u64) -> Result<wgpu::Buffer, String> {
        #[cfg(test)]
        if let Some(remaining) = self.failing_scratch_allocations.checked_sub(1) {
            self.failing_scratch_allocations = remaining;
            return Err(crate::gpu_memory::out_of_memory_error("GPU brush scratch buffer", "simulated"));
        }

        crate::gpu_trace::scoped(&self.device, "GPU brush scratch buffer", || {
            buffer(&self.device, "tc_brush_scratch", bytes.next_power_of_two(), wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC)
        })
    }

    /// The kernel's tile list: per tile its origin, dab offset and count, quick-mask and
    /// clone-coverage offsets (0: none), then the dab indices and packed coverage tiles
    pub(super) fn tile_cells<'a>(&self, tiles: impl ExactSizeIterator<Item = ((u32, u32), &'a [u32])>) -> Vec<u32> {
        let mut cells = vec![0; tiles.len() * 6];
        for (tile, ((x, y), indices)) in tiles.enumerate() {
            let first = cells.len() as u32;
            cells.extend(indices);
            let mask = self.input.limit.as_ref().and_then(|(mask, _)| mask.tile(x, y));
            let limit = mask.map_or(0, |mask| {
                let offset = cells.len() as u32;
                cells.extend(mask.as_chunks::<2>().0.iter().map(|&[lo, hi]| u32::from(lo) | (u32::from(hi) << 16)));
                offset
            });
            let source = self.input.clone.as_ref().and_then(|clone| Some((clone.offset, clone.coverage.as_ref()?))).map_or(0, |(offset, coverage)| {
                let offset_words = cells.len() as u32;
                cells.extend(shifted_coverage(coverage, (x, y), offset).as_chunks::<2>().0.iter().map(|&[lo, hi]| u32::from(lo) | (u32::from(hi) << 16)));
                offset_words
            });
            cells[tile * 6..tile * 6 + 6].copy_from_slice(&[x * TILE, y * TILE, first, indices.len() as u32, limit, source]);
        }
        cells
    }

    /// The brush kernel's inputs (group 0) for `layout`
    pub(super) fn inputs_bind_group(
        &self,
        layout: &wgpu::BindGroupLayout,
        uniform: &wgpu::Buffer,
        dabs: &wgpu::Buffer,
        cells: &wgpu::Buffer,
        scratch: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("tc_brush_inputs"),
            layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: self.visibility.nodes.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: self.visibility.triangles.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&self.surface.0) },
                wgpu::BindGroupEntry { binding: 4, resource: self.surface.1.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(&self.view) },
                wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(&self.visibility.depth) },
                wgpu::BindGroupEntry { binding: 7, resource: dabs.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 8, resource: cells.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 9, resource: scratch.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 10, resource: wgpu::BindingResource::TextureView(&self.tip) },
                wgpu::BindGroupEntry { binding: 11, resource: wgpu::BindingResource::TextureView(&self.covers.first) },
                wgpu::BindGroupEntry { binding: 12, resource: self.covers.entries.as_entire_binding() },
            ],
        })
    }

    pub(super) fn validate_readback_tiles(&self, tiles: &Tiles) -> Result<(), String> {
        let width = self.input.uv.width / TILE;
        let height = self.input.uv.height / TILE;
        if tiles.iter().any(|&(x, y)| x >= width || y >= height) {
            return Err("A GPU brush readback tile is outside the texture set.".into());
        }

        Ok(())
    }

    pub fn read_alpha(&self, tiles: &Tiles) -> Result<TileImage, String> {
        self.read_alpha_batches(tiles, |_, _| {})
    }

    /// Hand each copied block to the document worker before reusing its transfer buffer.
    pub fn read_alpha_batches(&self, tiles: &Tiles, mut copied: impl FnMut(&TileImage, &[(u32, u32)])) -> Result<TileImage, String> {
        self.validate_readback_tiles(tiles)?;
        let mut alpha = TileImage::new(self.input.uv.width, self.input.uv.height, 1);
        if tiles.is_empty() {
            return Ok(alpha);
        }

        let (device, queue) = (&self.device, &self.queue);
        let read = crate::gpu_trace::scoped(device, "GPU brush readback buffer", || {
            buffer(device, "tc_brush_read_alpha", tiles.len().min(CHUNK) as u64 * TILE_BYTES, wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ)
        })?;
        let coords: Vec<_> = tiles.iter().copied().collect();
        for chunk in coords.chunks(CHUNK) {
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("tc_brush_read_alpha") });
            for (i, &(x, y)) in chunk.iter().enumerate() {
                encoder.copy_texture_to_buffer(tile_copy(&self.alpha, x * TILE, y * TILE), buffer_copy(&read, i), extent(TILE, TILE));
            }
            queue.submit([encoder.finish()]);
            let slice = read.slice(..chunk.len() as u64 * TILE_BYTES);
            crate::readback::map_read(device, &slice)?;
            {
                let mapped = slice.get_mapped_range().map_err(|e| e.to_string())?;
                for (bytes, &(x, y)) in mapped.as_chunks::<{ TILE_BYTES as usize }>().0.iter().zip(chunk) {
                    let samples: Vec<_> = bytes
                        .as_chunks::<{ ROW_BYTES as usize }>()
                        .0
                        .iter()
                        .flat_map(|row| row[..(TILE * 2) as usize].as_chunks::<2>().0.iter().map(|&value| u16::from_le_bytes(value)))
                        .collect();
                    if samples.iter().any(|&a| a != 0) {
                        alpha.set_tile(x, y, Some(Arc::new(samples)));
                    }
                }
            }
            read.unmap();
            copied(&alpha, chunk);
        }
        Ok(alpha)
    }

    /// Read the projected linear RGB and image alpha of the touched tiles.
    /// The stroke's geometric coverage remains in the separate alpha map.
    pub fn read_projection(&self, tiles: &Tiles) -> Result<ProjectedTiles, String> {
        let Some((stencil, pipeline)) = &self.projection else { return Err("The stroke has no GPU projection.".into()) };
        if tiles.is_empty() {
            return Ok(BTreeMap::new());
        }

        let (device, queue) = (&self.device, &self.queue);
        let limits = device.limits();
        let tiles_per_batch = PROJECTION_READBACK_TILES
            .min((limits.max_storage_buffer_binding_size.min(limits.max_buffer_size) / PROJECTION_TILE_BYTES) as usize)
            .min(limits.max_compute_workgroups_per_dimension as usize);
        if tiles_per_batch == 0 {
            return Err("The GPU projection readback exceeds the adapter's buffer limits.".into());
        }

        self.validate_readback_tiles(tiles)?;
        let coords: Vec<_> = tiles.iter().copied().collect();
        let bytes = tiles.len().min(tiles_per_batch) as u64 * PROJECTION_TILE_BYTES;
        let (output, read) = crate::gpu_trace::scoped(device, "GPU projection readback buffers", || {
            (
                buffer(device, "tc_projected_tiles", bytes, wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC),
                buffer(device, "tc_read_projected_tiles", bytes, wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ),
            )
        })?;
        let layout = pipeline.get_bind_group_layout(0);
        let mut samples = BTreeMap::new();
        for chunk in coords.chunks(tiles_per_batch) {
            let bytes = chunk.len() as u64 * PROJECTION_TILE_BYTES;
            let origins: Vec<_> = chunk.iter().map(|&(x, y)| [x * TILE, y * TILE]).collect();
            let submitted = crate::gpu_trace::scoped(device, "GPU projection readback", || {
                let tile_origins = storage(device, "tc_projected_tile_origins", &origins);
                let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("tc_projected_tiles"),
                    layout: &layout,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&self.view) },
                        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&self.surface.0) },
                        wgpu::BindGroupEntry { binding: 2, resource: self.surface.1.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&stencil.image) },
                        wgpu::BindGroupEntry { binding: 4, resource: stencil.uniforms.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 5, resource: tile_origins.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 6, resource: output.as_entire_binding() },
                    ],
                });
                let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("tc_read_projected_tiles") });
                {
                    let mut pass = encoder.begin_compute_pass(&Default::default());
                    pass.set_pipeline(pipeline);
                    pass.set_bind_group(0, &bindings, &[]);
                    pass.dispatch_workgroups(TILE / 8, TILE / 8, chunk.len() as u32);
                }
                encoder.copy_buffer_to_buffer(&output, 0, &read, 0, Some(bytes));
                queue.submit([encoder.finish()])
            })?;
            let slice = read.slice(..bytes);
            let (sender, receiver) = std::sync::mpsc::channel();
            slice.map_async(wgpu::MapMode::Read, move |result| {
                let _ = sender.send(result);
            });
            device.poll(wgpu::PollType::Wait { submission_index: Some(submitted), timeout: None }).map_err(|e| e.to_string())?;
            receiver.recv().map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
            {
                let mapping = slice.get_mapped_range().map_err(|e| e.to_string())?;
                let rgba: &[[f32; 4]] = bytemuck::try_cast_slice(&mapping).map_err(|e| e.to_string())?;
                for (&tile, texels) in chunk.iter().zip(rgba.as_chunks::<{ texturecraft_texel::TILE_AREA }>().0) {
                    samples.insert(tile, texels.to_vec());
                }
            }
            read.unmap();
        }
        Ok(samples)
    }
}

/// A clone source's coverage under the destination tile `(tile_x, tile_y)`: the coverage
/// `offset` texels away, 0 beyond the set
fn shifted_coverage(coverage: &TileImage, (tile_x, tile_y): (u32, u32), offset: [i64; 2]) -> Vec<u16> {
    (0..TILE * TILE)
        .map(|index| {
            let x = i64::from(tile_x * TILE + index % TILE).saturating_add(offset[0]);
            let y = i64::from(tile_y * TILE + index / TILE).saturating_add(offset[1]);
            match (u32::try_from(x), u32::try_from(y)) {
                (Ok(x), Ok(y)) => coverage.get(x, y)[0],
                _ => 0,
            }
        })
        .collect()
}
