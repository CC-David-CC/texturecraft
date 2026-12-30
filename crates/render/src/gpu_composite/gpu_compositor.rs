#[cfg(all(test, not(target_arch = "wasm32")))]
use super::PRE_PASS_CHUNK_WINDOWS;
use super::below_cache::{BelowCache, CacheLayout, MATERIAL_CACHE_BATCH, MATERIAL_CACHE_PAGE, MaterialCacheJob, MaterialCacheState, PageCodec, RestoreRegion};
use super::gathered_band::GatheredBand;
use super::source_gather::SourceGather;
use super::{FIRST_GENERATOR, MaterialCacheAccounting, MaterialCacheUse, MaterialUnderlay, generator_p2, generator_p3a, p3b};
use super::{SeamCrossingPass, SeamMap};
use super::{paint_tile_cache::PaintTileCache, paint_tile_plan::PaintTilePlan};
use crate::buffer_init::BufferInit as _;
use crate::gpu_memory::StagingBudget;
use crate::mips_dirty::MipsDirty;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError, mpsc};

use super::{
    Arc, BTreeMap, BakeCache, BakedInputs, BandInputs, BandedInputs, COLOR_SELECTION_OPCODE, CompositePaintWindow, CompositePipelines, CompositeProgram,
    CompositeRegion, Cow, CurvatureCache, CurvatureGpu, CurvatureInput, CurvatureLevels, CurvatureResources, DECAL_PROJECTION, DisplayKind, ENVIRONMENT_WORDS,
    FIELD_WORDS, GPU_PIPELINES_PENDING, GpuStencil, IMAGE_SOURCE_OPCODE, INPUT2, IdBake, IdBakeCache, IntoParallelIterator, LOOKUP_WORDS, LateEnvironment,
    MAX_TILE_WORK_PER_SUBMISSION, Mesh, NeighbourhoodFilter, NeighbourhoodGpu, NeighbourhoodRegion, Operation, ParallelIterator, ParallelSlice, ROWS,
    SEPARATE_MAPS, SurfaceCache, TILE_GENERATOR_OPCODE, TileImageAtlas, UvGBuffer, Vec3, WORKGROUP, Weak, WholeSetPass, Zeroable, channel_slot,
    check_texel_work, chunk_paint, composite_band_size, coverage_word, field_bounds, input_rows, input_texture, max_paint_words, packages, paint_windows,
    pipelines, pre_pass_budget, pre_pass_paint_words, scratch_limit, udim, validate_triangle_grid, write_input, write_separate_bakes,
};

/// Bytes per texel a flatten capture writes: four f32 ([`super::FlattenCapture`])
const CAPTURE_BYTES_PER_TEXEL: u32 = 16;
// Keep the prefix's input atlases and maps separate from the live stack and its anchor captures
const WARM_SET: usize = 1 << (usize::BITS - 2);
const SUFFIX_SET: usize = 1 << (usize::BITS - 3);

#[cfg(not(target_arch = "wasm32"))]
use super::{
    uploaded_input::UploadedInput,
    warm_upload::{WarmSlot, WarmUpload},
};

/// The material cache page a band is captured into, and the texel of its first column and row
type CacheTarget<'a> = Option<(&'a wgpu::Texture, [u32; 2])>;

/// Each display map's offset in words per texel and bytes per texel in the composite's working
/// space, and the seam occlusion output's last, with the words per texel of them all
fn display_copies(program: &CompositeProgram) -> (Vec<Option<(u64, u32)>>, u64) {
    let mut words_per_pixel = 0;
    let copies = DisplayKind::ALL.map(|kind| {
        if !program.writes_display(kind) {
            return None;
        }

        // A flatten capture writes four f32 per texel
        let bytes_per_texel = if program.capture.is_some() { CAPTURE_BYTES_PER_TEXEL } else { kind.bytes_per_texel() as u32 };
        let offset = words_per_pixel;
        words_per_pixel += u64::from(bytes_per_texel / 4);
        Some((offset, bytes_per_texel))
    });

    // The seam copy's occlusion inputs follow the display maps (`SEAM_OCCLUSION_OUTPUT`)
    let occlusion = program.writes_seam_occlusion().then(|| {
        let offset = words_per_pixel;
        words_per_pixel += u64::from(super::SEAM_OCCLUSION_BYTES / 4);
        (offset, super::SEAM_OCCLUSION_BYTES)
    });
    (copies.into_iter().chain([occlusion]).collect(), words_per_pixel)
}

fn is_warm_set(ts: usize) -> bool {
    (WARM_SET..=WARM_SET + generator_p2::MAX_CAPTURE_PROGRAMS).contains(&ts)
}

pub(super) fn micro_input_key(parent: usize, slot: usize) -> usize {
    if is_warm_set(parent) { WARM_SET + 1 + slot } else { usize::MAX - parent }
}

fn lower_input_keys() -> impl Iterator<Item = usize> {
    (WARM_SET..=WARM_SET + generator_p2::MAX_CAPTURE_PROGRAMS).chain([SUFFIX_SET, usize::MAX - SUFFIX_SET])
}

type PendingCodec = Mutex<mpsc::Receiver<Result<PageCodec, String>>>;

fn band_axis(mut start: u32, stop: u32, step: u32, cache_pages: bool) -> impl Iterator<Item = (u32, u32)> + Clone {
    std::iter::from_fn(move || {
        if start >= stop {
            return None;
        }

        let next_page = if cache_pages { (start / MATERIAL_CACHE_PAGE + 1) * MATERIAL_CACHE_PAGE } else { stop };
        let end = start.saturating_add(step).min(stop).min(next_page);
        let span = (start, end - start);
        start = end;
        Some(span)
    })
}

/// Keep a rejected allocation fallible so the caller can collect its GPU error scopes.
pub(super) fn upload_composite_buffer(device: &wgpu::Device, label: &str, contents: &[u8], usage: wgpu::BufferUsages) -> Result<wgpu::Buffer, String> {
    let mapped_at_creation = !contents.is_empty();
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: (contents.len() as u64).next_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT),
        usage,
        mapped_at_creation,
    });
    if mapped_at_creation {
        let mut view = buffer.get_mapped_range_mut(..).map_err(|error| crate::gpu_memory::device_error(label, &error.to_string()))?;
        view.slice(..contents.len()).copy_from_slice(contents);
        drop(view);
        buffer.unmap();
    }
    Ok(buffer)
}

mod warm_capture;
use warm_capture::WarmCapture;

mod warm_window;
use warm_window::WarmWindow;

pub(crate) struct GpuCompositor {
    pub(super) pipelines: Arc<std::sync::Mutex<CompositePipelines>>,
    /// The renderer's compile progress and disk cache
    pub(super) compiles: Arc<crate::PipelineCompiles>,
    /// Compile new pipelines on worker threads (`set_asynchronous_compile`)
    pub(super) asynchronous: bool,
    /// Bound each viewport upload even when a brush compiles its pickup pipeline inline.
    viewport_uploads: bool,
    /// A preview or thumbnail compositor: its compiles queue behind the viewport's and the brush's,
    /// and it never holds the device in a GPU wait (`set_preview`)
    preview: bool,
    pub(super) bindings: wgpu::BindGroupLayout,
    pub(super) pipeline_layout: wgpu::PipelineLayout,
    pub(super) filter_gpu: Option<NeighbourhoodGpu>,
    /// Take the neighbourhood kernels the tests on the shared device share
    pub(super) shared_test_kernels: bool,
    pub(super) lookup: wgpu::Buffer,
    pub(super) uniform_coverage: wgpu::Buffer,
    pub(super) coverage: Vec<(Weak<UvGBuffer>, wgpu::Buffer)>,
    pub(super) surfaces: Vec<SurfaceCache>,
    /// Viewport composites that have staged a surface and still need to draw with it.
    warming_surfaces: BTreeMap<(usize, super::CompositeOutput), Weak<UvGBuffer>>,
    surface_submission: Option<(wgpu::SubmissionIndex, Arc<AtomicBool>)>,
    /// The UV grids (surface and coverage) each texture set's last composite read, so the memory
    /// budget counts and evicts them with the set's other inputs
    pub(super) grids: BTreeMap<usize, Vec<Weak<UvGBuffer>>>,
    /// UV grids still cached that no set's last composite reads: counted, and freed first when
    /// a chosen budget is exceeded
    pub(super) orphan_grids: Vec<Weak<UvGBuffer>>,
    pub(super) baked: BTreeMap<usize, BakeCache>,
    /// Bytes the texture sets' cached inputs may hold before the least recently used are evicted
    /// (`GpuMemoryBudget::bytes`)
    pub(crate) memory_budget: u64,
    /// When each texture set's inputs were last composited, for least-recently-used eviction
    pub(crate) last_use: BTreeMap<usize, u64>,
    pub(super) use_count: u64,
    pub(super) id_bakes: BTreeMap<usize, IdBakeCache>,
    pub(super) curvature: Option<CurvatureResources>,
    /// P3b: the whole-map generator fields at binding 17 (binding 16 is P2's micro maps), when the adapter has room for them
    pub(super) generator_fields: Option<p3b::GeneratorFieldsGpu>,
    /// P2: the micro detail passes and maps, and the empty maps of programs without them (bound
    /// with the curvature levels: None where the adapter has no room for them)
    pub(super) micro: Option<generator_p2::MicroGpu>,
    pub(super) default_micro_maps: Option<wgpu::TextureView>,
    pub(super) default_surface: wgpu::TextureView,
    pub(super) default_vertices: wgpu::Buffer,
    pub(super) default_baked: wgpu::TextureView,
    pub(super) default_id_bake: Option<wgpu::TextureView>,
    pub(super) default_brush_alpha: wgpu::TextureView,
    /// Bound in place of a live stroke's carried values
    pub(super) default_carried: wgpu::TextureView,
    pub(super) default_brush_stencil: GpuStencil,
    pub(super) default_tile_images: wgpu::TextureView,
    pub(super) tile_images: BTreeMap<usize, TileImageAtlas>,
    /// The projector depth raster's passes, compiled when a program first culls by depth
    pub(super) projector_depth: Option<crate::gpu_image_source::GpuProjectorDepth>,
    pub(super) paint_upload: Option<wgpu::Buffer>,
    /// Paint tiles kept between the composites of a moving region
    paint_tiles: Option<super::paint_tile_cache::PaintTileCache>,
    /// The memory retry's paint window is half the largest window the failed attempt uploaded.
    /// None uses what the device binds.
    pub(crate) paint_word_limit: Option<usize>,
    /// The largest paint window (words) the last update uploaded
    pub(crate) largest_paint_words: usize,
    pub(super) underlay_binding: bool,
    pub(super) underlays: BTreeMap<usize, (Weak<MaterialUnderlay>, wgpu::Buffer)>,
    below_cache: BelowCache,
    material_cache_accounting: Arc<MaterialCacheAccounting>,
    cache_use: MaterialCacheUse,
    below_codec: Option<PageCodec>,
    pending_below_codec: Option<PendingCodec>,
    skip_below_once: bool,
    /// The working buffer of the last update, reused while the next one fits it
    pub(super) scratch: Option<wgpu::Buffer>,
    warm_scratch: Option<wgpu::Buffer>,
    /// The working buffer and paint upload of a reduced display's seam sources, apart from the draw's own
    gather_scratch: Option<wgpu::Buffer>,
    gather_paint_upload: Option<wgpu::Buffer>,
    /// Working space of the micro anchor captures, apart from the draw's own retained stripes
    capture_scratch: Option<wgpu::Buffer>,
    warm_capture: Option<WarmCapture>,
    /// Locally held raw pages, parked scratch and micro heights during a warm capture
    pub(super) active_capture_bytes: u64,
    #[cfg(not(target_arch = "wasm32"))]
    warm_upload: Option<WarmUpload>,
    #[cfg(not(target_arch = "wasm32"))]
    warm_slot: Arc<WarmSlot>,
    warm_fence: Option<wgpu::SubmissionIndex>,
    warm_paint_upload: Option<wgpu::Buffer>,
    /// Bytes of the last update's working space and paint upload (tests report them)
    pub(super) update_bytes: [u64; 2],
    /// Continues the display's padding across UV seams, created the first time a set pads across them
    seam_crossing: Option<super::SeamCrossingPass>,
}

impl GpuCompositor {
    pub(crate) fn supports(device: &wgpu::Device) -> bool {
        let limits = device.limits();
        limits.max_storage_buffers_per_shader_stage >= 6
            && limits.max_sampled_textures_per_shader_stage >= 7
            && limits.max_uniform_buffers_per_shader_stage >= 2
            && limits.max_bindings_per_bind_group >= 22
            && limits.max_compute_invocations_per_workgroup >= WORKGROUP * WORKGROUP
            && limits.max_compute_workgroup_size_x >= WORKGROUP
            && limits.max_compute_workgroup_size_y >= WORKGROUP
    }

    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        Self::new_with(device, false, Arc::default(), Arc::default())
    }

    /// `GpuCompositor::new`, taking the pipelines and kernels the tests on the shared device
    /// share when `shared` ([`crate::headless::Headless::for_tests`])
    pub(crate) fn new_with(
        device: &wgpu::Device,
        shared: bool,
        compiles: Arc<crate::PipelineCompiles>,
        material_cache_accounting: Arc<MaterialCacheAccounting>,
    ) -> Self {
        let binding = |binding, ty| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::COMPUTE, ty, count: None };
        let buffer = |ty| wgpu::BindingType::Buffer { ty, has_dynamic_offset: false, min_binding_size: None };
        let uniform = buffer(wgpu::BufferBindingType::Uniform);
        let read = buffer(wgpu::BufferBindingType::Storage { read_only: true });
        let write = buffer(wgpu::BufferBindingType::Storage { read_only: false });
        let texture = |sample_type, view_dimension| wgpu::BindingType::Texture { sample_type, view_dimension, multisampled: false };
        let uint = texture(wgpu::TextureSampleType::Uint, wgpu::TextureViewDimension::D2);
        let array = texture(wgpu::TextureSampleType::Uint, wgpu::TextureViewDimension::D2Array);
        let float = texture(wgpu::TextureSampleType::Float { filterable: false }, wgpu::TextureViewDimension::D2);
        let limits = device.limits();

        // Micro maps and detail sizes share the curvature pipeline
        let supports_curvature = limits.max_sampled_textures_per_shader_stage >= 10
            && limits.max_uniform_buffers_per_shader_stage >= 3
            && limits.max_bindings_per_bind_group >= 19
            && limits.max_storage_textures_per_shader_stage >= 1
            && limits.max_compute_workgroup_size_x >= 64;
        let supports_id = limits.max_sampled_textures_per_shader_stage >= 8 + 3 * u32::from(supports_curvature) && limits.max_bindings_per_bind_group >= 16;
        let mut entries = vec![
            binding(0, uniform),
            binding(1, read),
            binding(2, read),
            binding(3, write),
            binding(4, read),
            binding(5, read),
            binding(6, uint),
            binding(7, read),
            binding(8, uint),
            binding(9, uint),
            binding(10, array),
            binding(11, float),
            binding(12, uniform),
            // A live clone's or smudge's carried values (scalar and color layers)
            binding(20, array),
            binding(21, array),
        ];
        if supports_curvature {
            entries.extend([binding(13, uint), binding(14, uniform)]);

            // P2: the micro detail maps and the micro curvature detail sizes
            entries.push(binding(16, texture(wgpu::TextureSampleType::Float { filterable: false }, wgpu::TextureViewDimension::D2Array)));
            entries.push(binding(18, uint));
        }
        if supports_id {
            entries.push(binding(15, uint));
        }

        // Whole-map fields require another sampled texture alongside the curvature and ID inputs
        let supports_fields = supports_curvature
            && supports_id
            && limits.max_sampled_textures_per_shader_stage >= 12
            && limits.max_bindings_per_bind_group >= 19
            && limits.max_storage_buffers_per_shader_stage >= 2;
        if supports_fields {
            entries.push(binding(17, texture(wgpu::TextureSampleType::Float { filterable: false }, wgpu::TextureViewDimension::D2Array)));
        }
        let underlay_binding = CompositeProgram::material_underlay_limit(&limits) > 0;
        if underlay_binding {
            entries.push(binding(19, read));
        }
        let bindings = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("tc_gpu_composite_bindings"), entries: &entries });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("tc_gpu_composite_layout"),
            bind_group_layouts: &[Some(&bindings)],
            immediate_size: 0,
        });
        let values = texturecraft_texel::srgb_lut().map(u32::from);
        let lookup = device.buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("tc_composite_srgb"),
            contents: bytemuck::cast_slice(&values),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let uniform_coverage = device.buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("tc_composite_uniform_coverage"),
            contents: &[0; 4],
            usage: wgpu::BufferUsages::STORAGE,
        });
        let default_surface = input_texture(device, "tc_composite_empty_surface", (1, 1), 1, wgpu::TextureFormat::Rg32Uint).create_view(&Default::default());
        let default_vertices = device.buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("tc_composite_empty_vertices"),
            contents: &[0; 32],
            usage: wgpu::BufferUsages::STORAGE,
        });
        let default_baked = input_texture(device, "tc_composite_empty_bakes", (1, 1), 1, wgpu::TextureFormat::Rgba32Uint).create_view(&Default::default());
        let default_brush_alpha =
            input_texture(device, "tc_composite_empty_brush_alpha", (1, 1), 1, wgpu::TextureFormat::R16Uint).create_view(&Default::default());
        Self {
            pipelines: pipelines::shared(shared, supports_curvature, supports_id, supports_fields, compiles.device_pipelines().variants.clone()),
            compiles,
            shared_test_kernels: shared,
            asynchronous: false,
            viewport_uploads: false,
            preview: false,
            bindings,
            pipeline_layout,
            filter_gpu: None,
            lookup,
            uniform_coverage,
            coverage: Vec::new(),
            surfaces: Vec::new(),
            warming_surfaces: BTreeMap::new(),
            surface_submission: None,
            grids: BTreeMap::new(),
            orphan_grids: Vec::new(),
            baked: BTreeMap::new(),
            memory_budget: crate::gpu_memory::GpuMemoryBudget::default().bytes(),
            last_use: BTreeMap::new(),
            use_count: 0,
            id_bakes: BTreeMap::new(),
            curvature: supports_curvature.then(|| CurvatureResources { gpu: None, empty: CurvatureLevels::empty(device), cache: BTreeMap::new() }),
            generator_fields: supports_fields.then(|| p3b::GeneratorFieldsGpu::new(device)),
            micro: None,
            default_micro_maps: supports_curvature.then(|| generator_p2::empty_maps(device)),
            default_surface,
            default_vertices,
            default_baked,
            default_id_bake: supports_id
                .then(|| input_texture(device, "tc_composite_empty_id_bake", (1, 1), 1, wgpu::TextureFormat::Rgba32Uint).create_view(&Default::default())),
            default_brush_alpha,
            default_carried: TileImageAtlas::empty_view(device),
            default_brush_stencil: GpuStencil::empty(device),
            default_tile_images: TileImageAtlas::empty_view(device),
            tile_images: BTreeMap::new(),
            projector_depth: None,
            paint_upload: None,
            paint_tiles: None,
            paint_word_limit: None,
            largest_paint_words: 0,
            underlay_binding,
            underlays: BTreeMap::new(),
            below_cache: BelowCache::default(),
            #[cfg(not(target_arch = "wasm32"))]
            warm_slot: material_cache_accounting.observe_warm_slot(device),
            material_cache_accounting,
            cache_use: MaterialCacheUse::Ineligible,
            below_codec: None,
            pending_below_codec: None,
            skip_below_once: false,
            scratch: None,
            capture_scratch: None,
            warm_scratch: None,
            gather_scratch: None,
            gather_paint_upload: None,
            warm_capture: None,
            active_capture_bytes: 0,
            #[cfg(not(target_arch = "wasm32"))]
            warm_upload: None,
            warm_fence: None,
            warm_paint_upload: None,
            update_bytes: [0; 2],
            seam_crossing: None,
        }
    }

    pub(crate) fn empty_surface_inputs(&self) -> (wgpu::TextureView, wgpu::Buffer) {
        (self.default_surface.clone(), self.default_vertices.clone())
    }

    pub(super) fn surface_inputs(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        program: &CompositeProgram,
    ) -> Result<(wgpu::TextureView, wgpu::Buffer), String> {
        let Some((mesh, gbuf)) = &program.surface else {
            if program.needs_surface || !program.geometry.parts.is_empty() {
                return Err("Missing UV surface inputs for GPU layer composition".into());
            }

            return Ok(self.empty_surface_inputs());
        };

        self.surface(device, queue, mesh, gbuf, program.needs_surface)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn uv_surface(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mesh: &Arc<Mesh>,
        gbuf: &Arc<UvGBuffer>,
    ) -> Result<(wgpu::TextureView, wgpu::Buffer), String> {
        let result = self.surface(device, queue, mesh, gbuf, true);
        if matches!(&result, Err(reason) if reason == super::GPU_SURFACE_PENDING)
            && let Some(index) = self.surface_index(&Arc::downgrade(gbuf), true)
        {
            self.surfaces[index].brush_pending = true;
        }
        result
    }

    /// Start a cold viewport surface before allocating its output maps. Headless jobs can finish
    /// the upload in one call. The viewport displays its old maps while the new input arrives.
    pub(crate) fn prewarm_surface(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, ts: usize, program: &CompositeProgram) -> Result<(), String> {
        let Some((mesh, grid)) = &program.surface else { return Ok(()) };
        let bytes = grid.tri.len().saturating_mul(if program.needs_surface { 8 } else { 4 });
        if (self.viewport_uploads || self.memory_budget != u64::MAX)
            && bytes > StagingBudget::BYTES
            && !BandedInputs::plan(&device.limits(), program, program.filters.whole_set().is_some())?.surface
        {
            let key = (ts, program.output());
            let grid_key = Arc::downgrade(grid);
            if self.warming_surfaces.get(&key).is_some_and(|previous| !previous.ptr_eq(&grid_key)) {
                self.warming_surfaces.remove(&key);
                self.discard_unclaimed_uploads();
            }

            if self.memory_budget != u64::MAX && self.surface_index(&grid_key, program.needs_surface).is_none() {
                // Spare admitted uploads. A lone oversized set may use the soft budget through its draw
                let vertices = if program.needs_surface { Self::surface_vertex_bytes(mesh) } else { 0 };
                let incoming = (bytes as u64).saturating_add(vertices);
                self.evict_for(ts, incoming);
                if self.warming_surfaces.values().any(|other| !other.ptr_eq(&grid_key)) && self.held_bytes().saturating_add(incoming) > self.memory_budget {
                    return Err(super::GPU_SURFACE_PENDING.into());
                }
            }

            self.set_grids(ts, std::iter::once(grid).chain(program.coverage.iter().map(|(grid, _)| grid)).map(Arc::downgrade));
            let result = self.surface_inputs(device, queue, program);
            if matches!(&result, Err(reason) if reason == super::GPU_SURFACE_PENDING) {
                self.warming_surfaces.insert(key, grid_key);
            }
            result?;
        }
        Ok(())
    }

    pub(crate) fn finish_surface(&mut self, ts: usize, output: super::CompositeOutput) -> bool {
        self.warming_surfaces.remove(&(ts, output)).is_some() && self.discard_unclaimed_uploads()
    }

    pub(crate) fn cancel_set_surfaces(&mut self, ts: usize) {
        self.warming_surfaces.retain(|&(set, _), _| set != ts);
        self.discard_unclaimed_uploads();
    }

    pub(crate) fn retain_pending_surfaces<'a>(&mut self, jobs: impl Iterator<Item = (usize, &'a CompositeProgram)> + Clone) -> bool {
        let before = self.warming_surfaces.len();
        self.warming_surfaces.retain(|&(ts, output), grid| {
            jobs.clone()
                .any(|(set, program)| set == ts && program.output() == output && program.surface_grid().is_some_and(|next| Arc::as_ptr(next) == grid.as_ptr()))
        });
        if self.warming_surfaces.len() == before {
            return false;
        }

        // A different queued output can take over the same partially uploaded grid
        for (ts, program) in jobs {
            if let Some(grid) = program.surface_grid().map(Arc::downgrade)
                && let Some(index) = self.surface_index(&grid, program.needs_surface)
                && self.surfaces[index].next_row < self.surfaces[index].view.texture().height()
            {
                self.warming_surfaces.insert((ts, program.output()), grid);
            }
        }
        self.discard_unclaimed_uploads()
    }

    fn discard_unclaimed_uploads(&mut self) -> bool {
        let before = self.surfaces.len();
        self.surfaces.retain(|cache| {
            cache.next_row == cache.view.texture().height() || cache.brush_pending || self.warming_surfaces.values().any(|grid| grid.ptr_eq(&cache.gbuf))
        });
        self.surfaces.len() != before
    }

    fn surface_index(&self, grid: &Weak<UvGBuffer>, barycentrics: bool) -> Option<usize> {
        self.surfaces.iter().position(|cache| cache.gbuf.ptr_eq(grid) && (!barycentrics || cache.vertices.is_some()))
    }

    fn surface(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mesh: &Mesh,
        grid: &Arc<UvGBuffer>,
        barycentrics: bool,
    ) -> Result<(wgpu::TextureView, wgpu::Buffer), String> {
        validate_triangle_grid(grid)?;
        if barycentrics && grid.bary.len() != grid.tri.len() {
            return Err("The UV surface is missing barycentric data.".into());
        }

        if grid.width.max(grid.height) > device.limits().max_texture_dimension_2d {
            return Err("UV surface data exceeds the GPU limits".into());
        }

        self.release_unused_surfaces();
        let key = Arc::downgrade(grid);
        let index = match self.surface_index(&key, barycentrics) {
            Some(index) => index,
            None => {
                self.surfaces.retain(|cache| !cache.gbuf.ptr_eq(&key));
                let vertices = if barycentrics { Some(Self::surface_vertices(device, mesh)?) } else { None };
                let format = if barycentrics { wgpu::TextureFormat::Rg32Uint } else { wgpu::TextureFormat::R32Uint };
                let texture = input_texture(device, "tc_composite_uv_surface", (grid.width, grid.height), 1, format);
                self.surfaces.push(SurfaceCache { gbuf: key, view: texture.create_view(&Default::default()), vertices, next_row: 0, brush_pending: false });
                self.surfaces.len() - 1
            }
        };
        if !self.upload_surface_slice(device, queue, index, grid)? {
            return Err(super::GPU_SURFACE_PENDING.into());
        }

        let surface = &self.surfaces[index];
        let vertices = if barycentrics { surface.vertices.as_ref().unwrap_or(&self.default_vertices) } else { &self.default_vertices };
        Ok((surface.view.clone(), vertices.clone()))
    }

    fn upload_surface_slice(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, index: usize, grid: &UvGBuffer) -> Result<bool, String> {
        let surface = &mut self.surfaces[index];
        let bytes_per_row = grid.width as usize * if surface.vertices.is_some() { 8 } else { 4 };
        let rows = (StagingBudget::BYTES / bytes_per_row).max(1) as u32;
        while surface.next_row < grid.height {
            if let Some((index, done)) = &self.surface_submission {
                if !done.load(Ordering::Acquire) {
                    if self.viewport_uploads {
                        device.poll(wgpu::PollType::Poll).map_err(|error| error.to_string())?;
                    } else {
                        // A preview waits for the slice without holding the device
                        crate::gpu_memory::upload_budget::wait_for_submission(device, queue, Some(index.clone()), self.preview)?;
                    }
                    if !done.load(Ordering::Acquire) {
                        return Ok(false);
                    }
                }
                self.surface_submission = None;
            }
            surface.write_through(queue, grid, (surface.next_row + rows).min(grid.height));
            if rows < grid.height {
                let index = queue.submit([]);
                let done = Arc::new(AtomicBool::new(false));
                self.surface_submission = Some((index, done.clone()));
                queue.on_submitted_work_done(move || done.store(true, Ordering::Release));
                if self.viewport_uploads && surface.next_row < grid.height {
                    return Ok(false);
                }
            }
        }

        surface.brush_pending = false;
        Ok(true)
    }

    /// A brush can start an upload and immediately fall back to CPU. Finish that input on
    /// subsequent view updates even when no layer stack requests the same surface.
    pub(crate) fn advance_pending_surface(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) -> Result<bool, String> {
        let pending =
            self.surfaces.iter().enumerate().filter(|(_, cache)| cache.brush_pending).find_map(|(i, cache)| cache.gbuf.upgrade().map(|grid| (i, grid)));
        let Some((index, grid)) = pending else { return Ok(false) };
        let result = crate::gpu_trace::scoped(device, "viewport UV surface upload", || self.upload_surface_slice(device, queue, index, &grid)).and_then(|r| r);
        if result.is_err() {
            self.warming_surfaces.retain(|_, pending| !pending.ptr_eq(&self.surfaces[index].gbuf));
            self.surfaces.swap_remove(index);
        }
        result.map(|_| true)
    }

    fn surface_vertex_bytes(mesh: &Mesh) -> u64 {
        // Two vec4 per vertex, then the tangents two per 32-byte element (surface_tangent in WGSL)
        let indices = mesh.indices.len() as u64;
        (indices + indices.div_ceil(2)) * 32
    }

    /// The surface vertices of `mesh` the UV surface's triangles index
    pub(super) fn surface_vertices(device: &wgpu::Device, mesh: &Mesh) -> Result<wgpu::Buffer, String> {
        let limits = device.limits();
        let vertex_bytes = Self::surface_vertex_bytes(mesh);
        if vertex_bytes > limits.max_storage_buffer_binding_size.min(limits.max_buffer_size) {
            return Err("UV surface data exceeds the GPU limits".into());
        }

        let (lo, hi) = mesh.bounds();
        let center = (lo + hi) * 0.5;
        let radius = ((hi - lo).length() * 0.5).max(1e-4);
        let mut vertex_data = Vec::with_capacity(mesh.indices.len() + mesh.indices.len().div_ceil(2));
        vertex_data.extend(mesh.indices.iter().map(|&index| {
            let index = index as usize;
            let pos = (mesh.positions.get(index).copied().unwrap_or_default() - center) / radius;
            let normal = mesh.normals.get(index).copied().unwrap_or(Vec3::Y);
            let uv = mesh.uvs.get(index).copied().unwrap_or_default();
            [pos.extend(uv.x).to_array(), normal.extend(uv.y).to_array()]
        }));

        // Pack two tangents per element to preserve the shared brush and stencil vertex stride
        let tangent = |index: Option<&u32>| index.and_then(|&index| mesh.tangents.get(index as usize)).copied().unwrap_or_default().to_array();
        vertex_data.extend(mesh.indices.chunks(2).map(|pair| [tangent(pair.first()), tangent(pair.get(1))]));
        upload_composite_buffer(device, "tc_composite_surface_vertices", bytemuck::cast_slice(&vertex_data), wgpu::BufferUsages::STORAGE)
    }

    /// Tests: whether the baked inputs cached under `ts` include `map`
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) fn caches_baked_map(&self, ts: usize, map: &Arc<Vec<f32>>) -> bool {
        self.baked.get(&ts).is_some_and(|cache| cache.maps.iter().flatten().any(|cached| cached.upgrade().is_some_and(|cached| Arc::ptr_eq(&cached, map))))
    }

    /// Bytes texture set `ts`'s cached inputs hold, its CPU material underlay, its padding across UV
    /// seams and its micro height captures' (`usize::MAX - ts`) included; the UV grids count once for all sets ([`Self::grid_bytes`])
    fn cached_bytes(&self, ts: usize) -> u64 {
        let key_bytes = |key: usize| {
            let baked = self.baked.get(&key).map_or(0, |cache| cache.bytes);
            let id_bake = self.id_bakes.get(&key).map_or(0, |cache| cache.bytes);
            let atlas = self.tile_images.get(&key).map_or(0, |atlas| atlas.bytes);
            let micro = self.micro.as_ref().map_or(0, |micro| micro.cached_bytes(key));
            let curvature = self.curvature.as_ref().and_then(|gpu| gpu.cache.get(&key)).map_or(0, |cache| cache.levels.bytes());
            let fields = self.generator_fields.as_ref().map_or(0, |fields| fields.cached_bytes(key));
            let underlay = self.underlays.get(&key).map_or(0, |(_, buffer)| buffer.size());
            baked + id_bake + atlas + micro + curvature + fields + underlay
        };
        let below = if self.below_cache.owned_by(ts) {
            lower_input_keys().map(key_bytes).sum::<u64>()
                + self.warm_capture.as_ref().map_or(0, |capture| capture.bytes)
                + self.warm_scratch.as_ref().map_or(0, wgpu::Buffer::size)
                + self.warm_paint_upload.as_ref().map_or(0, wgpu::Buffer::size)
        } else {
            0
        };
        let seams = self.seam_crossing.as_ref().map_or(0, |pass| pass.bytes(ts));
        key_bytes(ts) + key_bytes(usize::MAX - ts) + below + seams
    }

    /// Bytes the UV surfaces (their vertices included) and coverage buffers of the tracked grids
    /// (read by a set's last composite, or orphaned) hold on the device, each grid once however
    /// many sets read it
    fn grid_bytes(&self) -> u64 {
        let tracked = |grid: &Weak<UvGBuffer>| self.grids.values().flatten().chain(&self.orphan_grids).any(|known| known.ptr_eq(grid));
        let surfaces: u64 = self
            .surfaces
            .iter()
            .filter(|cache| tracked(&cache.gbuf))
            .map(|cache| {
                let texture = cache.view.texture();
                let texel = texture.format().block_copy_size(None).map_or(0, u64::from);
                u64::from(texture.width()) * u64::from(texture.height()) * texel + cache.vertices.as_ref().map_or(0, wgpu::Buffer::size)
            })
            .sum();
        let coverage: u64 = self.coverage.iter().filter(|(grid, _)| tracked(grid)).map(|(_, buffer)| buffer.size()).sum();
        surfaces + coverage
    }

    /// Cached inputs whose sizes change only during compositor calls.
    fn resident_input_bytes(&self) -> u64 {
        self.last_use.keys().map(|&set| self.cached_bytes(set)).sum::<u64>() + self.grid_bytes() + self.paint_tiles.as_ref().map_or(0, PaintTileCache::bytes)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn cached_input_bytes(&self) -> u64 {
        self.resident_input_bytes() + self.material_cache_accounting.bytes.load(Ordering::Relaxed)
    }

    pub(crate) fn held_bytes(&self) -> u64 {
        self.held_and_async_bytes().0
    }

    /// Use the same asynchronous byte count for the total and the change detector.
    pub(crate) fn held_and_async_bytes(&self) -> (u64, u64) {
        let async_bytes = self.async_input_bytes();
        (self.resident_input_bytes() + async_bytes, async_bytes)
    }

    /// Bytes released by GPU callbacks and warm upload workers.
    pub(crate) fn async_input_bytes(&self) -> u64 {
        let material_bytes = self.material_cache_accounting.bytes.load(Ordering::Relaxed);
        #[cfg(not(target_arch = "wasm32"))]
        let material_bytes = material_bytes + self.warm_slot.bytes();

        material_bytes
    }

    /// Free the UV surfaces and coverage buffers of `grids` that no texture set's last composite
    /// reads
    fn release_unread_grids(&mut self, grids: &[Weak<UvGBuffer>]) {
        let read = |grid: &Weak<UvGBuffer>| self.grids.values().flatten().any(|other| other.ptr_eq(grid));
        let unused: Vec<Weak<UvGBuffer>> = grids.iter().filter(|grid| !read(grid)).cloned().collect();
        let unused = |grid: &Weak<UvGBuffer>| unused.iter().any(|old| old.ptr_eq(grid));
        self.surfaces.retain(|cache| !unused(&cache.gbuf));
        self.coverage.retain(|(grid, _)| !unused(grid));
    }

    /// Track grids no set reads any more as orphans, so they stay counted and evictable
    fn orphan(&mut self, grids: Vec<Weak<UvGBuffer>>) {
        for grid in grids {
            let read = self.grids.values().flatten().chain(&self.orphan_grids).any(|known| known.ptr_eq(&grid));
            if !read && grid.strong_count() != 0 {
                self.orphan_grids.push(grid);
            }
        }
    }

    /// Record the UV grids texture set `ts`'s composite reads, each once; a grid it read before
    /// that no set reads now stays counted as an orphan until a chosen budget frees it
    pub(super) fn set_grids(&mut self, ts: usize, grids: impl IntoIterator<Item = Weak<UvGBuffer>>) {
        let mut read: Vec<Weak<UvGBuffer>> = Vec::new();

        // Another output of the same set can still be waiting to draw with its own grid
        let warming = self.warming_surfaces.iter().filter(|((set, _), _)| *set == ts).map(|(_, grid)| grid.clone());
        for grid in grids.into_iter().chain(warming) {
            if !read.iter().any(|known| known.ptr_eq(&grid)) {
                read.push(grid);
            }
        }
        self.orphan_grids.retain(|orphan| !read.iter().any(|grid| grid.ptr_eq(orphan)));
        let previous = self.grids.insert(ts, read).unwrap_or_default();
        self.orphan(previous);
    }

    /// Free the paint tiles kept for a stroke's moving region, once the stroke has ended
    pub(crate) fn release_paint_tiles(&mut self) -> bool {
        self.paint_tiles.take().is_some()
    }

    #[cfg(test)]
    pub(crate) fn paint_tile_buffer(&self) -> Option<&wgpu::Buffer> {
        self.paint_tiles.as_ref().map(PaintTileCache::buffer)
    }

    /// Free every texture set's cached inputs and working buffers after the GPU ran out of memory,
    /// keeping the compiled pipelines
    pub(crate) fn release_all_inputs(&mut self) {
        self.clear_baked_inputs();

        // Rebuild potentially invalid curvature buffers on demand using cached pipelines
        if let Some(curvature) = &mut self.curvature {
            curvature.gpu = None;
        }
        self.tile_images.clear();
        self.underlays.clear();
        self.below_cache = BelowCache::default();
        self.skip_below_once = true;
        if let Some(fields) = &mut self.generator_fields {
            fields.retain_texture_sets(0);

            // The kernels' small buffers may be the ones that failed (their pipelines come from the pipeline cache)
            fields.forget_kernels();
        }

        self.surfaces.clear();
        self.warming_surfaces.clear();
        self.coverage.clear();
        if let Some(seam_crossing) = &mut self.seam_crossing {
            seam_crossing.release();
        }
        self.grids.clear();
        self.orphan_grids.clear();
        self.scratch = None;
        self.paint_upload = None;
        self.paint_tiles = None;
        self.warm_capture = None;
        self.warm_scratch = None;
        self.capture_scratch = None;
        self.warm_paint_upload = None;
        self.gather_scratch = None;
        self.gather_paint_upload = None;
        self.last_use.clear();
    }

    /// Mark texture set `ts` as just composited, then evict the inputs of the least recently
    /// composited other sets while all cached inputs exceed the memory budget
    pub(crate) fn make_room(&mut self, ts: usize) {
        self.use_count += 1;
        self.last_use.insert(ts, self.use_count);
        self.evict_for(ts, 0);
    }

    fn evict_for(&mut self, ts: usize, incoming: u64) {
        let budget = self.memory_budget;

        // Auto tracks recency for a later budget change but evicts only on allocation failure
        if budget == u64::MAX {
            return;
        }

        self.warming_surfaces.retain(|_, grid| grid.strong_count() != 0);
        while self.held_bytes().saturating_add(incoming) > budget {
            // The paint tiles a stroke keeps go first: they upload again from the CPU
            if self.paint_tiles.take().is_some() {
                continue;
            }

            // Grids no set reads go next
            if !self.orphan_grids.is_empty() {
                let orphans = std::mem::take(&mut self.orphan_grids);
                self.release_unread_grids(&orphans);
                continue;
            }

            let oldest = self
                .last_use
                .iter()
                .filter(|&(&set, _)| set != ts && !self.warming_surfaces.keys().any(|&(warming, _)| warming == set))
                .min_by_key(|&(_, &used)| used)
                .map(|(&set, _)| set);
            let Some(oldest) = oldest else { break };

            self.release_inputs(oldest);
            self.release_inputs(usize::MAX - oldest);
            let grids = self.grids.remove(&oldest).unwrap_or_default();
            self.release_unread_grids(&grids);
            self.last_use.remove(&oldest);
        }
    }

    pub(crate) fn retain_texture_sets(&mut self, count: usize) {
        // Its tiles may belong to a removed set
        self.paint_tiles = None;
        self.last_use.retain(|&ts, _| ts < count);
        self.warming_surfaces.retain(|&(ts, _), _| ts < count);
        self.discard_unclaimed_uploads();
        let removed: Vec<Weak<UvGBuffer>> = self.grids.range(count..).flat_map(|(_, grids)| grids.iter().cloned()).collect();
        self.grids.retain(|&ts, _| ts < count);
        self.orphan(removed);
        self.release_unused_surfaces();
        self.baked.retain(|&ts, _| ts < count);
        self.id_bakes.retain(|&ts, _| ts < count);
        if let Some(curvature) = &mut self.curvature {
            curvature.cache.retain(|&ts, _| ts < count);
        }
        if let Some(fields) = &mut self.generator_fields {
            fields.retain_texture_sets(count);
        }
        if let Some(micro) = &mut self.micro {
            micro.retain_texture_sets(count);
        }

        self.tile_images.retain(|&ts, _| ts < count);
        self.underlays.retain(|&ts, _| ts < count);
        if let Some(seams) = &mut self.seam_crossing {
            seams.retain_sets(count);
        }
        if self.below_cache.release_if(|ts| ts >= count) {
            self.release_warm_inputs();
        }
    }

    pub(crate) fn release_unused_surfaces(&mut self) {
        if let Some(micro) = &mut self.micro {
            micro.release_unused();
        }

        self.tile_images.retain(|_, atlas| atlas.is_live());
        self.underlays.retain(|_, (material, _)| material.strong_count() != 0);
        if let Some(seams) = &mut self.seam_crossing {
            seams.release_unused();
        }
        if self.below_cache.release_if(|_| false) {
            self.release_warm_inputs();
        }
        self.surfaces.retain(|cache| cache.gbuf.strong_count() != 0);
        self.coverage.retain(|(grid, _)| grid.strong_count() != 0);
        self.orphan_grids.retain(|grid| grid.strong_count() != 0);
        self.id_bakes.retain(|_, cache| cache.data.strong_count() != 0);
        if let Some(curvature) = &mut self.curvature {
            curvature.cache.retain(|_, cache| cache.map.strong_count() != 0 && cache.gbuf.strong_count() != 0);
        }
        if let Some(fields) = &mut self.generator_fields {
            fields.release_unused();
        }
    }

    pub(crate) fn clear_baked_inputs(&mut self) {
        if let Some(micro) = &mut self.micro {
            micro.retain_texture_sets(0);
        }

        #[cfg(not(target_arch = "wasm32"))]
        if let Some(upload) = &mut self.warm_upload {
            upload.cancel();
        }
        self.baked.clear();
        self.id_bakes.clear();
        if let Some(curvature) = &mut self.curvature {
            curvature.cache.clear();
        }
    }

    pub(crate) fn release_inputs(&mut self, ts: usize) {
        self.release_input_key(ts);
        if self.below_cache.release_if(|set| set == ts) {
            self.release_warm_inputs();
        }
    }

    pub(crate) fn release_draw_inputs(&mut self, ts: usize) -> bool {
        let removed = self.release_input_key(ts);
        if self.below_cache.release_if(|_| false) {
            self.release_warm_inputs();
            return true;
        }

        removed
    }

    fn release_input_key(&mut self, ts: usize) -> bool {
        let mut removed = self.baked.remove(&ts).is_some();
        removed |= self.id_bakes.remove(&ts).is_some();
        if let Some(curvature) = &mut self.curvature {
            removed |= curvature.cache.remove(&ts).is_some();
        }
        if let Some(fields) = &mut self.generator_fields {
            removed |= fields.release(ts);
        }
        if let Some(micro) = &mut self.micro {
            removed |= micro.release(ts);
            removed |= micro.release(usize::MAX - ts);
        }

        removed |= self.tile_images.remove(&ts).is_some();
        removed |= self.underlays.remove(&ts).is_some();
        if let Some(seams) = &mut self.seam_crossing {
            removed |= seams.release_set(ts);
        }

        removed
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn start_warm_upload<T>(
        &mut self,
        queue: &wgpu::Queue,
        upload: impl FnOnce(&wgpu::Device, &wgpu::Queue, &crate::gpu_memory::upload_budget::UploadBudget) -> Result<UploadedInput, String> + Send + 'static,
    ) -> Result<T, String> {
        if self.warm_upload.is_none() {
            let resident_headroom = self.memory_budget.saturating_sub(self.cached_input_bytes());
            let working_bytes = self.active_capture_bytes
                + self.scratch.as_ref().map_or(0, wgpu::Buffer::size)
                + self.capture_scratch.as_ref().map_or(0, wgpu::Buffer::size)
                + self.gather_scratch.as_ref().map_or(0, wgpu::Buffer::size)
                + self.gather_paint_upload.as_ref().map_or(0, wgpu::Buffer::size)
                + self.paint_upload.as_ref().map_or(0, wgpu::Buffer::size);
            let available = resident_headroom.saturating_sub(working_bytes);

            // The slot also deducts outstanding upload reservations under its lock
            let observer = self.compiles.cache_size_observer();
            self.warm_upload = Some(WarmUpload::start(&self.warm_slot, queue, available, resident_headroom, upload, move || {
                if let Some(notify) = observer.and_then(|observer| observer.upgrade()) {
                    notify();
                }
            })?);
        }
        Err(GPU_PIPELINES_PENDING.into())
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn finish_warm_upload(&mut self) -> Result<(), String> {
        let Some(upload) = self.warm_upload.as_mut() else { return Ok(()) };
        let result = upload.poll();
        if result.as_ref().is_err_and(|error| error == GPU_PIPELINES_PENDING) {
            return Err(GPU_PIPELINES_PENDING.into());
        }

        self.warm_upload = None;

        // A budget retry can reclaim the idle seam workspace before attempting the upload again
        if result.as_ref().is_err_and(|error| error == super::MATERIAL_CACHE_BUDGET_BUSY) {
            self.gather_scratch = None;
            self.gather_paint_upload = None;
        }

        match result? {
            Some(UploadedInput::IdBake(ts, cache)) => {
                self.id_bakes.insert(ts, cache);
            }
            Some(UploadedInput::Atlas(ts, atlas, depth)) => {
                self.tile_images.insert(ts, *atlas);
                if self.projector_depth.is_none() {
                    self.projector_depth = depth;
                }
            }
            None => {}
        }
        Ok(())
    }

    fn release_warm_inputs(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(upload) = &mut self.warm_upload {
            upload.cancel();
        }
        self.warm_capture = None;
        self.warm_scratch = None;
        self.warm_paint_upload = None;
        for key in lower_input_keys() {
            self.release_input_key(key);
            let grids = self.grids.remove(&key).unwrap_or_default();
            self.release_unread_grids(&grids);
        }
    }

    pub(crate) fn update_memory_budget(&mut self, budget: u64) -> bool {
        let lowered = budget < self.memory_budget;
        self.memory_budget = budget;

        // A stroke's kept paint tiles upload again under the new budget
        let release_tiles = self.paint_tiles.is_some() && budget != u64::MAX && self.held_bytes() > budget;
        if release_tiles {
            self.release_paint_tiles();
        }
        #[cfg(not(target_arch = "wasm32"))]
        if lowered && let Some(upload) = &mut self.warm_upload {
            upload.cancel();
        }

        let expired = self.below_cache.release_if(|_| false);
        let over_budget = lowered && self.below_cache.has_owner() && self.held_bytes() > budget;
        if over_budget {
            self.below_cache = BelowCache::default();
        }
        if expired || over_budget {
            self.release_warm_inputs();
        }

        release_tiles || expired || over_budget
    }

    pub(super) fn id_bake_input(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        ts: usize,
        id_bake: Option<&IdBake>,
    ) -> Result<Option<wgpu::TextureView>, String> {
        let Some(id_bake) = id_bake else {
            self.id_bakes.remove(&ts);
            return Ok(self.default_id_bake.clone());
        };

        if self.default_id_bake.is_none() {
            return Err("Color selection exceeds the adapter's sampled-texture limit.".into());
        }

        let data = Arc::downgrade(&id_bake.data);
        if let Some(cache) = self.id_bakes.get(&ts).filter(|cache| cache.size == id_bake.size && cache.data.ptr_eq(&data)) {
            return Ok(Some(cache.view.clone()));
        }

        self.id_bakes.remove(&ts);
        let preview = self.preview;
        #[cfg(not(target_arch = "wasm32"))]
        if is_warm_set(ts) {
            let id_bake = id_bake.clone();
            return self.start_warm_upload(queue, move |device, queue, budget| {
                Ok(UploadedInput::IdBake(ts, IdBakeCache::upload(device, queue, &id_bake, Some(budget), preview)?))
            });
        }

        let cache = IdBakeCache::upload(device, queue, id_bake, None, preview)?;
        let view = cache.view.clone();
        self.id_bakes.insert(ts, cache);
        Ok(Some(view))
    }

    pub(super) fn baked_input(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        ts: usize,
        baked: Option<&BakedInputs>,
    ) -> Result<wgpu::TextureView, String> {
        let Some(baked) = baked else {
            self.baked.remove(&ts);
            return Ok(self.default_baked.clone());
        };

        let size = (baked.width, baked.height);
        let refs: Vec<_> = baked.maps.iter().chain(&baked.rows).map(|map| map.as_ref().map(Arc::downgrade)).collect();
        if let Some(cache) = self.baked.get(&ts).filter(|cache| {
            size == cache.size
                && refs.len() == cache.maps.len()
                && refs.iter().zip(&cache.maps).all(|(a, b)| match (a, b) {
                    (Some(a), Some(b)) => a.ptr_eq(b),
                    (None, None) => true,
                    _ => false,
                })
        }) {
            return Ok(cache.view.clone());
        }

        // Reserve separate rows for each map height before the header
        let separate = baked.separate().then(|| baked.separate_layout());
        let rows = match separate {
            Some((_, header)) => header.checked_add(SEPARATE_MAPS.div_ceil(size.0.max(1) as usize) as u32),
            None => size.1.checked_mul(baked.blocks()),
        }
        .ok_or("Baked maps exceed the GPU texture dimensions")?;
        if size.0.max(rows) > device.limits().max_texture_dimension_2d {
            return Err("Baked maps exceed the GPU texture dimensions".into());
        }

        self.baked.remove(&ts);
        let bytes = u64::from(size.0) * u64::from(rows) * size_of::<[u32; 4]>() as u64;

        // Three full-precision scalars and one packed normal fit in one atlas texel
        let texture = input_texture(device, "tc_composite_bakes", (size.0, rows), 1, wgpu::TextureFormat::Rgba32Uint);
        if let Some(layout) = separate {
            write_separate_bakes(queue, &texture, baked, layout);
            let view = texture.create_view(&Default::default());
            self.baked.insert(ts, BakeCache { size, maps: refs, view: view.clone(), bytes });
            return Ok(view);
        }

        let mut texels = Vec::new();
        for block in 0..baked.blocks() {
            for top in (0..size.1).step_by(ROWS as usize) {
                let end = (top + ROWS).min(size.1);
                super::banded_inputs::pack_bake_rows(baked, block, [top, end], &mut texels);
                write_input(queue, &texture, (size.0, end - top), (block * size.1 + top, 0), &texels);
            }
        }
        let view = texture.create_view(&Default::default());
        self.baked.insert(ts, BakeCache { size, maps: refs, view: view.clone(), bytes });
        Ok(view)
    }

    pub(crate) fn coverage_buffer(&mut self, device: &wgpu::Device, map: Option<&Arc<UvGBuffer>>) -> Result<wgpu::Buffer, String> {
        let Some(map) = map else { return Ok(self.uniform_coverage.clone()) };
        validate_triangle_grid(map)?;
        let key = Arc::downgrade(map);
        self.coverage.retain(|(cached, _)| cached.strong_count() != 0);
        if let Some((_, buffer)) = self.coverage.iter().find(|(cached, _)| key.ptr_eq(cached)) {
            return Ok(buffer.clone());
        }

        let width = map.width as usize;
        let words_per_row = width.div_ceil(32);
        let count = words_per_row * map.height as usize;
        let limits = device.limits();
        if (count * 4) as u64 > limits.max_storage_buffer_binding_size.min(limits.max_buffer_size) {
            return Err("UV padding data exceeds the adapter's storage-buffer limit".into());
        }

        // Each word packs 32 coverage samples. The same buffer serves every display resolution
        let words: Vec<u32> = if width.is_multiple_of(32) {
            map.tri.par_chunks(32).map(coverage_word).collect()
        } else {
            (0..count)
                .into_par_iter()
                .map(|i| {
                    let row = i / words_per_row * width;
                    let start = row + i % words_per_row * 32;
                    coverage_word(&map.tri[start..(start + 32).min(row + width)])
                })
                .collect()
        };
        let buffer = upload_composite_buffer(device, "tc_composite_coverage", bytemuck::cast_slice(&words), wgpu::BufferUsages::STORAGE)?;
        self.coverage.push((key, buffer.clone()));
        Ok(buffer)
    }

    pub(super) fn curvature_inputs(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        ts: usize,
        program: &CompositeProgram,
        baked_view: &wgpu::TextureView,
    ) -> Result<Option<CurvatureLevels>, String> {
        let needed = program.curvature_sizes;
        let source = program.baked.as_ref().and_then(|baked| baked.maps[2].as_ref().map(|map| (baked, map))).filter(|_| needed.contains(&true));
        let Some((baked, map)) = source else {
            return Ok(self.curvature.as_mut().map(|curvature| {
                curvature.cache.remove(&ts);
                curvature.empty.clone()
            }));
        };

        let Some(curvature) = &self.curvature else {
            return Err("Curvature detail sizes exceed the GPU adapter's binding or dispatch limits.".into());
        };

        let (_, gbuf) = program.surface.as_ref().ok_or("Curvature detail is missing its UV coverage.")?;
        let key = Arc::downgrade(gbuf);
        let map = Arc::downgrade(map);
        let size = [baked.width, baked.height];
        if let Some(cache) = curvature.cache.get(&ts).filter(|cache| cache.gbuf.ptr_eq(&key) && cache.map.ptr_eq(&map) && cache.size == size)
            && needed.iter().zip(cache.needed).all(|(&required, present)| !required || present)
        {
            return Ok(Some(cache.levels.clone()));
        }

        if let Some(curvature) = self.curvature.as_mut() {
            curvature.cache.remove(&ts);
        }
        let levels = self.curvature_levels(device, queue, program, baked_view)?;
        let curvature = self.curvature.as_mut().ok_or("The GPU curvature adapter is unavailable.")?;
        curvature.cache.insert(ts, CurvatureCache { gbuf: key, map, size, needed, levels: levels.clone() });
        Ok(Some(levels))
    }

    /// The curvature detail sizes `program` reads, blurred from the curvature in `baked_view`'s
    /// texels (the bake's, or P2's bake with a micro curvature added); no cache
    pub(super) fn curvature_levels(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        program: &CompositeProgram,
        baked_view: &wgpu::TextureView,
    ) -> Result<CurvatureLevels, String> {
        let baked = program.baked.as_ref().ok_or("Curvature detail is missing its bake.")?;
        let (_, gbuf) = program.surface.as_ref().ok_or("Curvature detail is missing its UV coverage.")?;
        let size = [baked.width, baked.height];
        let needed = program.curvature_sizes;

        // Pad and coarsen each UV block independently, including partially covered blocks
        let layout = program.udim_layout.as_ref();
        let block = layout.map_or(size, |layout| [size[0] / layout.grid.cols.max(1), size[1] / layout.grid.rows.max(1)]);
        let scales = layout.filter(|layout| layout.scaled).map_or((0, &[][..]), |layout| (layout.block, layout.scales.as_slice()));
        let partly_covered = gbuf.covered_count() != gbuf.tri.len() || !scales.1.is_empty();
        let coverage = partly_covered.then(|| self.coverage_buffer(device, Some(gbuf))).transpose()?;
        let curvature = self.curvature.as_mut().ok_or("The GPU curvature adapter is unavailable.")?;
        let gpu = curvature.gpu.get_or_insert_with(|| CurvatureGpu::new(device));
        let working_size = [gbuf.width, gbuf.height];
        gpu.build(device, queue, CurvatureInput { baked: baked_view, bake_size: size, coverage: coverage.as_ref(), working_size, needed, block, scales })
    }

    pub(super) fn tile_atlas(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        ts: usize,
        program: &CompositeProgram,
    ) -> Result<Option<&TileImageAtlas>, String> {
        let gray: Vec<_> = program.tile_patterns.image_sources().collect();
        let color: Vec<_> = program.material_images.atlas_images().collect();
        let raw = program.material_images.raw_planes();
        if gray.is_empty() && color.is_empty() && raw.is_empty() {
            self.tile_images.remove(&ts);
            return Ok(None);
        }

        if self.tile_images.get(&ts).is_none_or(|atlas| !atlas.matches(&gray, &color, raw)) {
            self.tile_images.remove(&ts);
            let preview = self.preview;
            #[cfg(not(target_arch = "wasm32"))]
            if is_warm_set(ts) {
                let gray: Vec<_> = gray.into_iter().cloned().collect();
                let color: Vec<_> = color.into_iter().map(|(image, mips)| (Arc::clone(image), mips)).collect();
                let raw = raw.to_vec();
                let mut depth = self.projector_depth.clone();
                return self.start_warm_upload(queue, move |device, queue, budget| {
                    budget.check()?;
                    if depth.is_none() && raw.iter().any(|plane| plane.raster.is_some()) {
                        depth = Some(crate::gpu_image_source::GpuProjectorDepth::new(device)?);
                    }
                    let gray: Vec<_> = gray.iter().collect();
                    let color: Vec<_> = color.iter().map(|(image, mips)| (image, *mips)).collect();
                    let atlas = TileImageAtlas::new((device, queue), &gray, &color, &raw, depth.as_ref(), Some(budget), preview)?;
                    Ok(UploadedInput::Atlas(ts, Box::new(atlas), depth))
                });
            }

            if self.projector_depth.is_none() && raw.iter().any(|plane| plane.raster.is_some()) {
                self.projector_depth = Some(crate::gpu_image_source::GpuProjectorDepth::new(device)?);
            }
            let atlas = TileImageAtlas::new((device, queue), &gray, &color, raw, self.projector_depth.as_ref(), None, preview)?;
            self.tile_images.insert(ts, atlas);
        }
        Ok(self.tile_images.get(&ts))
    }

    /// Compose bands into reusable GPU scratch space, then copy them into display textures.
    /// Indexed/SRGB and floating-point maps use the same formats as the CPU uploader.
    pub(crate) fn compose(
        &mut self,
        gpu: (&wgpu::Device, &wgpu::Queue),
        program: &CompositeProgram,
        target: (usize, (u32, u32), u32, Option<CompositeRegion>),
        textures: &[&wgpu::Texture],
        submitted: &mut MipsDirty,
    ) -> Result<(), String> {
        if target.3.is_some()
            && let Some(regions) = program.separate_regions
        {
            for region in regions {
                self.compose_region(gpu, program, (target.0, target.1, target.2, Some(region)), textures, submitted)?;
            }
            return Ok(());
        }

        self.compose_region(gpu, program, target, textures, submitted)
    }

    fn compose_region(
        &mut self,
        gpu: (&wgpu::Device, &wgpu::Queue),
        program: &CompositeProgram,
        target: (usize, (u32, u32), u32, Option<CompositeRegion>),
        textures: &[&wgpu::Texture],
        submitted: &mut MipsDirty,
    ) -> Result<(), String> {
        self.cache_use = MaterialCacheUse::Ineligible;
        let outer_bytes = self.active_capture_bytes;
        let result = self.compose_frame(gpu, program, target, (textures, None, None), submitted, None);
        self.active_capture_bytes = outer_bytes;
        result
    }

    /// After [`Self::compose`] drew texture set `ts`'s display maps `textures` of `program`, halved
    /// `shift` times, for `region`, continue its padding across UV seams
    /// ([`CompositeProgram::set_seam_crossings`]) in them
    pub(crate) fn pad_across_seams(
        &mut self,
        gpu: (&wgpu::Device, &wgpu::Queue),
        (ts, shift): (usize, u32),
        program: &CompositeProgram,
        region: Option<CompositeRegion>,
        textures: &[&wgpu::Texture],
        submitted: &mut MipsDirty,
    ) -> Result<(), String> {
        let Some(crossings) = &program.seam_crossings else { return Ok(()) };

        // `compose` draws the program's separate regions in place of the one it is given
        let regions = match (&region, &program.separate_regions) {
            (Some(_), Some(separate)) => separate.as_slice(),
            _ => region.as_slice(),
        };
        let (copies, _) = display_copies(program);
        let first_word = |kind: usize| copies.get(kind).copied().flatten().map_or(0, |(offset, _)| offset as u32);
        let maps: Vec<_> = DisplayKind::ALL
            .into_iter()
            .zip(textures)
            .zip(crossings.components)
            .filter(|((kind, _), components)| program.writes_display(*kind) && !components.is_empty())
            .map(|((kind, &texture), components)| SeamMap {
                texture,
                components,
                multiplies: crossings.occlusion && kind == DisplayKind::Orm,
                first_word: first_word(kind as usize),
            })
            .collect();

        // The seam occlusion output follows the display maps
        let occlusion = textures.get(DisplayKind::ALL.len()).copied().filter(|_| program.writes_seam_occlusion());
        let occlusion_word = first_word(DisplayKind::ALL.len());

        // The set's list counts against the budget like its other inputs, so older sets give way for it
        let display = ((crossings.size.0 >> shift).max(1), (crossings.size.1 >> shift).max(1));
        let shown = maps.first().is_some_and(|map| (map.texture.width(), map.texture.height()) == display);
        if self.memory_budget != u64::MAX && shown {
            let incoming = self.seam_pass(gpu.0).missing_bytes(ts, shift, crossings);
            if incoming != 0 {
                self.evict_for(ts, incoming);
            }
        }

        self.copy_across_seams(gpu, (ts, shift), (program, crossings, regions), (&maps, occlusion, occlusion_word), submitted)
    }

    fn seam_pass(&mut self, device: &wgpu::Device) -> &mut SeamCrossingPass {
        self.seam_crossing.get_or_insert_with(|| SeamCrossingPass::new(device))
    }

    /// Texture set `ts`'s buffer of `bytes` for the words of its reduced display's sources, after
    /// older sets gave way for the increase over the one it holds
    fn reserve_source_words(&mut self, device: &wgpu::Device, ts: usize, bytes: u64) -> wgpu::Buffer {
        let missing = self.seam_pass(device).missing_words(ts, bytes);
        if missing != 0 {
            self.evict_for(ts, missing);
        }
        self.seam_pass(device).slot_words(device, ts, bytes)
    }

    /// Copy the padding texels of `crossings` that a composite of `regions` changes
    fn copy_across_seams(
        &mut self,
        gpu: (&wgpu::Device, &wgpu::Queue),
        (ts, shift): (usize, u32),
        (program, crossings, regions): (&CompositeProgram, &super::SeamCrossings, &[CompositeRegion]),
        (maps, occlusion, occlusion_word): (&[SeamMap<'_>], Option<&wgpu::Texture>, u32),
        submitted: &mut MipsDirty,
    ) -> Result<(), String> {
        let (device, _) = gpu;
        let Some(update) = self.seam_pass(device).plan(device, (ts, shift), crossings, regions, (maps, occlusion))? else { return Ok(()) };
        let Some(exact) = &update.exact else { return self.seam_pass(device).draw(gpu, &update, (None, (0, 0)), (maps, occlusion), submitted) };

        // Gather full-resolution source texels before each band's scratch space is reused
        let (_, words) = display_copies(program);
        let words = u32::try_from(words).map_err(|_| "The seam sources' words exceed 32-bit addressing.")?;
        let limits = device.limits();
        let bytes = u64::from(exact.slot_count) * u64::from(words) * 4;
        if bytes > limits.max_storage_buffer_binding_size.min(limits.max_buffer_size) {
            return Err("Padding across UV seams at a reduced display exceeds the adapter's storage-buffer limit.".into());
        }

        let slot_words = self.reserve_source_words(device, ts, bytes);
        let pipeline = self.seam_pass(device).source_gather_pipeline(device);
        let gather = SourceGather {
            regions: &exact.regions,
            texels: &exact.texels,
            entries: &exact.entries,
            slot_words: &slot_words,
            pipeline: &pipeline,
            set_width: crossings.size.0,
        };
        let Some(bounds) = exact.regions.iter().copied().reduce(CompositeRegion::union) else {
            return Err("A reduced display's seam copy has no source to composite.".into());
        };

        // Their own working buffer and paint upload keep the display's retained ones from being replaced
        std::mem::swap(&mut self.scratch, &mut self.gather_scratch);
        std::mem::swap(&mut self.paint_upload, &mut self.gather_paint_upload);
        let (outer_bytes, outer_words, outer_update) = (self.active_capture_bytes, self.largest_paint_words, self.update_bytes);
        let target = (ts, crossings.size, 0, Some(bounds));
        let composed = self.compose_frame(gpu, program, target, (&[], None, Some(&gather)), &mut MipsDirty::Clean, None);
        std::mem::swap(&mut self.scratch, &mut self.gather_scratch);
        std::mem::swap(&mut self.paint_upload, &mut self.gather_paint_upload);

        // A retry after running out of memory halves the larger window of the two composites
        self.largest_paint_words = self.largest_paint_words.max(outer_words);
        self.active_capture_bytes = outer_bytes;
        self.update_bytes = outer_update;
        composed?;
        self.seam_pass(device).draw(gpu, &update, (Some(&slot_words), (words, occlusion_word)), (maps, occlusion), submitted)
    }

    pub(crate) fn material_cache_diagnostics(&self) -> (u64, MaterialCacheUse) {
        (self.below_cache.stored_bytes(), self.cache_use)
    }

    pub(crate) fn reclaim_material_cache_capacity(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) -> bool {
        if !self.below_cache.has_pending_capacity_checks() {
            return false;
        }

        let available = self.memory_budget.saturating_sub(self.held_bytes());
        self.below_cache.reclaim_unused_capacity(device, queue, available)
    }

    pub(crate) fn prepare_material_below(
        &mut self,
        gpu: (&wgpu::Device, &wgpu::Queue),
        program: &Arc<CompositeProgram>,
        (ts, size, shift): (usize, (u32, u32), u32),
        job: &MaterialCacheJob,
    ) -> Result<(), String> {
        let Some(plan) = &program.below_cache else {
            job.set(MaterialCacheState::Ready);
            return Ok(());
        };

        let (device, queue) = gpu;
        if let Some(submission) = self.warm_fence.as_ref() {
            match device.poll(wgpu::PollType::Wait { submission_index: Some(submission.clone()), timeout: Some(std::time::Duration::ZERO) }) {
                Ok(_) => self.warm_fence = None,
                Err(wgpu::PollError::Timeout) => return Err(GPU_PIPELINES_PENDING.into()),
                Err(error) => return Err(error.to_string()),
            }
        }
        let extent = ((size.0 >> shift).max(1), (size.1 >> shift).max(1));
        let view = job.region.viewport(shift, extent);
        let pixels = [view.max[0].saturating_sub(view.min[0]), view.max[1].saturating_sub(view.min[1])];
        let aligned_end = view.max.into_iter().zip([extent.0, extent.1]).all(|(end, limit)| end == limit || end % MATERIAL_CACHE_PAGE == 0);
        let bounded = pixels.into_iter().zip(MATERIAL_CACHE_BATCH).all(|(side, pages)| side <= pages * MATERIAL_CACHE_PAGE);
        if pixels.contains(&0) || !bounded || !aligned_end || view.min.iter().any(|p| p % MATERIAL_CACHE_PAGE != 0) {
            return Err("The material cache job does not cover a rectangle of aligned viewport pages.".into());
        }

        let padding = program.coverage.as_ref().map_or(0, |(_, radius)| *radius);
        let layout = CacheLayout { extent, shift, padding, channels: plan.channels };
        if self.below_cache.select(ts, &plan.identity, layout) {
            self.release_warm_inputs();
        }
        if self.below_cache.reuse(view, job) {
            if self.below_cache.occupied.is_none() {
                self.below_cache.occupied = job.occupied.clone();
            }
            return Ok(());
        }

        #[cfg(not(target_arch = "wasm32"))]
        {
            self.finish_warm_upload()?;
            if self.warm_slot.busy() {
                return Err(GPU_PIPELINES_PENDING.into());
            }
        }

        if !self.pipelines_compiled(device, program, self.asynchronous)? {
            return Err(GPU_PIPELINES_PENDING.into());
        }

        // A successful pipeline retry may have evicted every input, including the owner
        if self.below_cache.select(ts, &plan.identity, layout) {
            self.make_room(ts);
        }
        if self.below_cache.occupied.is_none() {
            self.below_cache.occupied = job.occupied.clone();
        }
        self.prepare_page_codec(device)?;
        let packed = PageCodec::packed_capacity(pixels, plan.words);
        let raw_bytes = u64::from(pixels[0]) * u64::from(pixels[1]) * u64::from(plan.words) * 4;
        if packed > scratch_limit(&device.limits()) {
            return Err("The packed material cache batch exceeds the adapter's storage buffer limit.".into());
        }

        let owner = Arc::downgrade(program);
        let previous = self.warm_capture.take().filter(|capture| capture.program.ptr_eq(&owner) && capture.region.bounds() == view.bounds());
        let available = self.memory_budget.saturating_sub(self.held_bytes());
        if raw_bytes + packed > available {
            self.release_warm_inputs();
            return Err("The GPU cache budget has no room for this batch of material pages.".into());
        }

        let mut capture = match previous {
            Some(capture) => capture,
            None => {
                let raw = crate::gpu_trace::scoped(device, "material cache working page", || {
                    device.create_texture(&wgpu::TextureDescriptor {
                        label: Some("tc_material_cache_working_page"),
                        size: wgpu::Extent3d { width: pixels[0], height: pixels[1], depth_or_array_layers: plan.words },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: wgpu::TextureFormat::R32Uint,
                        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                        view_formats: &[],
                    })
                })?;
                WarmCapture { program: owner, region: view, raw, bytes: raw_bytes, window: WarmWindow::default() }
            }
        };

        // Separate scratch capacities avoid reallocating between background bands and live dabs
        std::mem::swap(&mut self.scratch, &mut self.warm_scratch);
        std::mem::swap(&mut self.paint_upload, &mut self.warm_paint_upload);
        self.active_capture_bytes = capture.bytes;
        let captured = self.compose_frame(
            gpu,
            program,
            (WARM_SET, size, shift, Some(job.region)),
            (&[], Some((&capture.raw, view.min)), None),
            &mut MipsDirty::Clean,
            Some(&mut capture.window),
        );
        self.active_capture_bytes = 0;
        std::mem::swap(&mut self.scratch, &mut self.warm_scratch);
        std::mem::swap(&mut self.paint_upload, &mut self.warm_paint_upload);

        // The viewport finishes a cold UV surface upload over the next frames
        let pending = captured.as_ref().err().is_some_and(|error| error == GPU_PIPELINES_PENDING || error == super::GPU_SURFACE_PENDING);
        if !pending {
            captured?;
        }
        if raw_bytes + packed > self.memory_budget.saturating_sub(self.held_bytes()) {
            self.release_warm_inputs();
            return Err("The GPU cache budget has no room for this batch of material pages.".into());
        }

        if pending {
            if capture.window.progressed() {
                self.warm_capture = Some(capture);
            }
            return Err(GPU_PIPELINES_PENDING.into());
        }

        let Some(codec) = &self.below_codec else { return Err("The material cache encoder is missing.".into()) };
        let pages = codec.store(device, queue, &capture.raw, pixels, plan.channels, &self.material_cache_accounting)?;
        self.below_cache.insert(view, pages, job.clone())?;
        Ok(())
    }

    fn prepare_page_codec(&mut self, device: &wgpu::Device) -> Result<(), String> {
        if self.below_codec.is_some() {
            return Ok(());
        }

        if let Some(pending) = &mut self.pending_below_codec {
            match pending.get_mut().unwrap_or_else(PoisonError::into_inner).try_recv() {
                Ok(result) => {
                    self.pending_below_codec = None;
                    self.below_codec = Some(result?);
                    return Ok(());
                }

                Err(mpsc::TryRecvError::Disconnected) => return Err("GPU material cache pipeline compilation stopped.".into()),
                Err(mpsc::TryRecvError::Empty) => return Err(GPU_PIPELINES_PENDING.into()),
            }
        }

        // A browser device cannot move to a worker thread, so wasm builds the codec in place
        #[cfg(not(target_arch = "wasm32"))]
        if self.asynchronous {
            let (send, receive) = mpsc::sync_channel(1);
            let (device, owner) = (device.clone(), self.compiles.clone());
            self.compiles.start();

            // Run speculative compiles after requested work and count driver failures as finished
            let queued = self.compiles.device_pipelines().queue.submit(crate::compile_queue::Priority::Background, move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    crate::gpu_trace::scoped(&device, "GPU material cache pipelines", || PageCodec::new(&device))
                }))
                .unwrap_or_else(|_| Err(crate::gpu_memory::device_error("GPU material cache pipelines", "the compiler stopped unexpectedly")));
                if result.is_ok() {
                    owner.compiled();
                }
                let last = owner.finish();
                let _ = send.send(result);
                if last {
                    owner.schedule_save();
                }
            });
            if let Err(error) = queued {
                self.compiles.finish();
                return Err(error.to_string());
            }

            self.pending_below_codec = Some(Mutex::new(receive));
            return Err(GPU_PIPELINES_PENDING.into());
        }

        self.below_codec = Some(crate::gpu_trace::scoped(device, "GPU material cache pipelines", || PageCodec::new(device))?);
        Ok(())
    }

    fn compose_frame(
        &mut self,
        gpu: (&wgpu::Device, &wgpu::Queue),
        program: &CompositeProgram,
        target: (usize, (u32, u32), u32, Option<CompositeRegion>),
        (textures, cache_target, gather): (&[&wgpu::Texture], CacheTarget<'_>, Option<&SourceGather<'_>>),
        submitted: &mut MipsDirty,
        mut warm_window: Option<&mut WarmWindow>,
    ) -> Result<(), String> {
        let (device, queue) = gpu;
        let preview = self.preview;
        let (ts, source_size, shift, region) = target;
        let skip_below = gather.is_none() && std::mem::take(&mut self.skip_below_once);
        self.largest_paint_words = 0;

        let extent = if cache_target.is_some() || gather.is_some() {
            ((source_size.0 >> shift).max(1), (source_size.1 >> shift).max(1))
        } else if program.is_capture() {
            source_size
        } else {
            let base = textures.first().ok_or("The GPU output textures are missing.")?;
            (base.width(), base.height())
        };

        // A reduced display's seam sources are composited whole from the first layer, without the cached material below
        let below = program.below_cache.as_ref().filter(|_| gather.is_none() && (!skip_below || cache_target.is_some()));
        if cache_target.is_none()
            && let Some(below) = below
        {
            let padding = program.coverage.as_ref().map_or(0, |(_, radius)| *radius);
            if self.below_cache.select(ts, &below.identity, CacheLayout { extent, shift, padding, channels: below.channels }) {
                self.release_warm_inputs();
            }
        }
        let target = (ts, source_size, shift, region);
        let region = region.map(|r| r.viewport(shift, extent)).unwrap_or(CompositeRegion { min: [0; 2], max: [extent.0, extent.1] });

        // A whole-material edit can reuse ready pages while the rest are warming
        let can_use_pages = below.is_some_and(|plan| !plan.exact_blend_input) && cache_target.is_none();
        if can_use_pages
            && let Some(suffix) = program.cached_suffix.as_deref()
            && suffix.coverage.as_ref().map_or(0, |(_, radius)| *radius) == program.coverage.as_ref().map_or(0, |(_, radius)| *radius)
            && self.below_cache.covers_surface(region, suffix.coverage.is_some())
        {
            match self.pipelines_compiled(device, suffix, self.asynchronous) {
                // Keep the last frame visible while the mask or brush pipeline compiles
                Ok(false) => return Err(GPU_PIPELINES_PENDING.into()),
                Ok(true) if self.below_cache.covers_surface(region, suffix.coverage.is_some()) => {
                    let result = self.compose_frame(gpu, suffix, target, (textures, None, None), submitted, None);
                    self.cache_use = MaterialCacheUse::Suffix;
                    return result;
                }
                _ => {}
            }
        }

        // A pipeline compile can free cached inputs on memory pressure
        let use_pages = can_use_pages && self.below_cache.intersects(region);
        let fully_cached = use_pages && self.below_cache.covers_surface(region, program.coverage.is_some());
        let skip_all_fields =
            use_pages && fully_cached && below.is_some_and(|below| below.skip_fields && program.filters.stages.iter().all(|stage| stage.layer < below.cut));
        let below = below.filter(|_| use_pages || cache_target.is_some());

        // A stroke crossing into cold pages may still need the complete program's inputs
        let ts = if program.below_cache.as_ref().is_some_and(|below| below.cut == 0) { SUFFIX_SET } else { ts };

        // Capture output starts at row zero even when its source band starts later
        let output_top = if program.is_capture() { region.min[1] } else { 0 };
        let width = region.max[0].saturating_sub(region.min[0]);
        let height = region.max[1].saturating_sub(region.min[1]);
        if width == 0 || height == 0 {
            return Ok(());
        }

        // P2: the anchor heights micro details read, composited by their capture programs first
        // A cached suffix leaves the lower captures and their input uploads out of this draw
        let captures = if program.micro.captures_anchors() {
            // In scratch of their own: a background whole-set pre-pass resumes in the retained one
            let retained = std::mem::replace(&mut self.scratch, self.capture_scratch.take());
            let parked_bytes = if self.active_capture_bytes > 0 { retained.as_ref().map_or(0, wgpu::Buffer::size) } else { 0 };
            self.active_capture_bytes += parked_bytes;
            let captures = generator_p2::compose_captures(self, gpu, (ts, source_size), program);
            self.active_capture_bytes -= parked_bytes;
            self.capture_scratch = std::mem::replace(&mut self.scratch, retained);
            captures?
        } else {
            Vec::new()
        };

        let selection_work = if program.id_bake.is_some() {
            program.operations.iter().filter(|op| op.ids[1] == COLOR_SELECTION_OPCODE).map(|op| u64::from(op.procedural[2])).sum()
        } else {
            0
        };
        let pattern_work = program.tile_work_per_pixel()?;
        check_texel_work(pattern_work)?;
        let tile_work = pattern_work.saturating_add(program.groups.work_per_pixel()).saturating_add(selection_work);
        let grouped = program.groups.depth != 0;
        let radius = program.coverage.as_ref().map_or(0, |(_, radius)| *radius);

        // A band's halo leaves out the stages the whole-set pre-pass evaluates
        let whole = (!skip_all_fields).then(|| program.filters.whole_set()).flatten();
        let halo = radius.saturating_add(if skip_all_fields { 0 } else { program.filters.band_reach(whole.as_ref()) });

        // Upper neighbourhood stages read lower filter fields beyond the restored output rectangle
        let skip_band_lower_fields =
            below.is_some_and(|plan| plan.skip_fields && (halo == 0 || program.filters.stages.iter().all(|stage| stage.layer < plan.cut)));
        let limits = device.limits();

        // Tiling: row-addressed inputs the device cannot hold whole upload per chunk of rows
        let banded = BandedInputs::plan(&limits, program, whole.is_some())?;
        let underlay = match &program.underlay {
            Some(material) => {
                let bytes = (material.words.len() * size_of::<u32>()) as u64;
                if !self.underlay_binding || material.size != source_size || bytes > limits.max_buffer_size.min(limits.max_storage_buffer_binding_size) {
                    return Err("The CPU material underlay exceeds the GPU compositor limits.".into());
                }

                let key = Arc::downgrade(material);
                if self.underlays.get(&ts).is_none_or(|(old, _)| !old.ptr_eq(&key)) {
                    let buffer =
                        upload_composite_buffer(device, "tc_cpu_material_underlay", bytemuck::cast_slice(&material.words), wgpu::BufferUsages::STORAGE)?;
                    self.underlays.insert(ts, (key, buffer));
                }
                self.underlays.get(&ts).map(|(_, buffer)| buffer.clone())
            }
            None => None,
        };
        let scratch_limit = scratch_limit(&limits);
        let (mut band_width, mut band_rows) = composite_band_size(width, tile_work);
        let filtered = !skip_all_fields && !program.filters.stages.is_empty();
        if filtered {
            if limits.max_compute_workgroup_size_x < 64 {
                return Err("The GPU cannot run the neighbourhood filter workgroups.".into());
            }

            if tile_work == 0 {
                band_rows = height.min(256);
            }
            if !self.filter_pipelines_ready(device, self.asynchronous, self.compile_priority())? {
                return Err(super::GPU_PIPELINES_PENDING.into());
            }
        }

        // Split only mixed coverage at page boundaries so warm bands can share an upper filter halo
        let split_pages = use_pages && !self.below_cache.covers(region);
        let priority = self.compile_priority();
        let (pipeline, prepare) = self
            .pipelines()
            .get(device, &self.pipeline_layout, program, self.asynchronous.then_some(priority), &self.compiles)?
            .ok_or(GPU_PIPELINES_PENDING)?;
        let coverage =
            if banded.coverage { self.uniform_coverage.clone() } else { self.coverage_buffer(device, program.coverage.as_ref().map(|(map, _)| map))? };
        let (surface, vertices) = match &program.surface {
            Some((mesh, gbuf)) if banded.surface => {
                validate_triangle_grid(gbuf)?;
                if program.needs_surface && gbuf.bary.len() != gbuf.tri.len() {
                    return Err("The UV surface is missing barycentric data.".into());
                }

                let vertices = if program.needs_surface { Self::surface_vertices(device, mesh)? } else { self.default_vertices.clone() };
                (self.default_surface.clone(), vertices)
            }
            _ => self.surface_inputs(device, queue, program)?,
        };
        self.set_grids(ts, program.surface.iter().map(|(_, gbuf)| gbuf).chain(program.coverage.iter().map(|(map, _)| map)).map(Arc::downgrade));
        let baked = if banded.bake { self.default_baked.clone() } else { self.baked_input(device, queue, ts, program.baked.as_ref())? };
        let curvature = self.curvature_inputs(device, queue, ts, program, &baked)?;

        // P2: a generator's micro details, texture or grunge need P2's bindings, which come with the curvature levels
        let reads_p2 = program.operations.iter().any(|op| (FIRST_GENERATOR..generator_p3a::GENERATOR_KIND_OPCODE).contains(&op.ids[1]) && op.uv[3] != 0.0);
        if reads_p2 && self.default_micro_maps.is_none() {
            return Err("A generator's texture, grunge or Micro Details exceed the GPU adapter's binding limits.".into());
        }

        // P2: the micro detail maps, and the detail sizes of each micro curvature
        let micro = generator_p2::MicroGpu::maps(&mut self.micro, (device, queue), (ts, self.default_micro_maps.is_some()), program, (&baked, &captures))?;
        if let Some(bakes) = micro.as_ref().and_then(|maps| maps.level_bakes()) {
            let sets = bakes.map(|bake| self.curvature_levels(device, queue, program, bake)).collect::<Result<Vec<_>, _>>()?;
            if let (Some(gpu), Some(maps)) = (&self.micro, &micro) {
                gpu.store_levels(device, queue, maps, &sets)?;
            }
        }
        let micro_maps = micro.as_ref().map(|maps| maps.maps.clone()).or_else(|| self.default_micro_maps.clone());
        let micro_levels =
            micro.as_ref().and_then(|maps| maps.levels().cloned()).or_else(|| self.curvature.as_ref().map(|curvature| curvature.empty.image.clone()));
        let id_bake = self.id_bake_input(device, queue, ts, program.id_bake.as_ref())?;

        // P3b: the whole-map generator fields, one array layer each
        let generator_fields = match &mut self.generator_fields {
            Some(fields) => Some(fields.fields((device, queue), (ts, program.mask_preview), &program.p3b_fields, program.udim_layout.as_ref(), &surface)?),
            None if !program.p3b_fields.requests.is_empty() => return Err("The GPU adapter cannot bind the whole-map generator fields.".into()),
            None => None,
        };
        let [id_width, id_height] = program.id_bake.as_ref().map_or([0; 2], |id| id.size);
        let bake_words = program.baked.as_ref().map_or([0; 2], BakedInputs::uniform_words);
        let (copies, words_per_pixel) = display_copies(program);

        // A micro anchor consumes only Height but keeps the shader's ordinary scratch offsets
        let copies = if program.micro.is_capture() { std::slice::from_ref(&copies[DisplayKind::Height as usize]) } else { &copies[..] };

        // A wrapping stage's fields extend past the set's edges (FilterPlan::wraps)
        let wraps = !skip_all_fields && program.filters.wraps();
        let field_area = |width: u32, rows: u32| {
            let side = |pixels: u32, limit: u32| {
                let side = (pixels << shift).saturating_add(halo.saturating_mul(2));
                if wraps { side } else { side.min(limit) }
            };
            u64::from(side(width, source_size.0)) * u64::from(side(rows, source_size.1))
        };
        let band_area = |width: u32, rows: u32| u64::from(width.next_multiple_of(64) * rows);
        let display_words = |width, rows| band_area(width, rows) * words_per_pixel;
        let texel_words = program.filters.field_words();
        let group_start = |width, rows| display_words(width, rows) + if filtered { program.filters.words(field_area(width, rows), texel_words) } else { 0 };
        let below_start = |width, rows| group_start(width, rows) + program.groups.words(band_area(width, rows));
        let below_bytes = |width, rows| band_area(width, rows) * below.map_or(0, |below| u64::from(below.words)) * 4;
        let required = |width, rows| below_start(width, rows) * 4 + below.map_or(0, |_| below_bytes(width, rows));
        let filter_work: u64 = if filtered {
            program.filters.stages.iter().map(|stage| stage.filter.map_or(1, NeighbourhoodFilter::work_per_texel) + if stage.cell > 1 { 6 } else { 0 }).sum()
        } else {
            0
        };

        // Reserve stripe scratch for the whole-set pre-pass before sizing the bands
        let whole = whole.map(|whole| WholeSetPass::plan(whole, (region, shift), source_size, halo, wraps, texel_words, program.filters.stages.len()));
        let whole_bytes = whole.as_ref().map_or(0, WholeSetPass::result_bytes);
        if whole_bytes >= scratch_limit {
            return Err("The whole-set filter results exceed the adapter's working memory limit.".into());
        }

        let scratch_limit = scratch_limit - whole_bytes;
        let whole = whole.map(|whole| whole.with_stripes(scratch_limit)).transpose()?;
        #[cfg(all(test, not(target_arch = "wasm32")))]
        let whole = whole.map(|mut whole| {
            if let Some(rows) = super::PRE_PASS_TEST_STRIPE_ROWS.get() {
                whole.stripe_rows = whole.stripe_rows.min(rows);
            }
            whole
        });

        // Use the CPU when stripes would compute separate Color Match averages
        if let Some(whole) = &whole
            && whole.stripe_rows < whole.region[3] - whole.region[1]
            && whole
                .stages
                .stages
                .iter()
                .filter_map(|&stage| program.filters.stages.get(stage)?.filter)
                .any(crate::gpu_neighbourhood::gather::reads_whole_set_mean)
        {
            return Err("Color Match's Average over a set that needs stripes uses CPU compositing.".into());
        }

        // A filtered band includes its source halo. Folder snapshots use only its output area
        while required(band_width, band_rows) > scratch_limit {
            if band_width == 1 && band_rows == 1 {
                return Err("Composite inputs for one GPU texel exceed the adapter's working memory limit.".into());
            }

            if band_width >= band_rows {
                band_width = band_width.div_ceil(2);
            } else {
                band_rows = band_rows.div_ceil(2);
            }
        }
        let pitch = band_width.next_multiple_of(64);

        // A costly update submits its bands in parts of the submission budget
        let update_work = (u64::from(width) * u64::from(height)).saturating_mul(tile_work);
        let submit_budget = if grouped || filtered || band_width < width || band_rows < ROWS || update_work > MAX_TILE_WORK_PER_SUBMISSION {
            MAX_TILE_WORK_PER_SUBMISSION
        } else {
            u64::MAX
        };
        let area = pitch * band_rows;
        let stride = u64::from(area) * 4;
        let field_base = (display_words(band_width, band_rows)) as u32;
        let group_base = group_start(band_width, band_rows) as u32;
        let below_base = below_start(band_width, band_rows);

        // The whole-set results follow the larger of the bands' and the pre-pass's working space
        let working = whole.as_ref().map_or(0, WholeSetPass::stripe_bytes).max(required(band_width, band_rows));
        let whole_base = u32::try_from(working / 4).map_err(|_| "The GPU working memory exceeds 32-bit word addressing.")?;

        // Reuse cleared scratch only within four times the new working size
        let size = working + whole_bytes;
        let retained = self.scratch.as_ref().is_some_and(|buffer| buffer.size() >= size && buffer.size() / 4 <= size);
        let resumed_whole = retained && warm_window.as_deref().is_some_and(|cursor| cursor.whole_ready);
        let resumed = warm_window.as_deref().filter(|_| retained && !resumed_whole);
        let (first_stripe, first_unit) = resumed.map_or((0, 0), |cursor| (cursor.whole_next, cursor.whole_unit));
        if let Some(cursor) = &mut warm_window {
            cursor.whole_ready = resumed_whole;
            cursor.whole_next = first_stripe;
            cursor.whole_unit = first_unit;
        }
        let scratch = match &self.scratch {
            Some(buffer) if buffer.size() >= size && buffer.size() / 4 <= size => {
                let mut clear = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("tc_composite_clear") });

                // Warm scratch preserves whole-set results and partially computed stripes between calls
                if first_unit == 0 {
                    clear.clear_buffer(buffer, 0, Some(if resumed_whole || first_stripe > 0 { working } else { size }));
                }
                queue.submit([clear.finish()]);
                buffer.clone()
            }
            _ => {
                self.scratch = None;
                let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("tc_composite_scratch"),
                    size,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                self.scratch = Some(buffer.clone());
                buffer
            }
        };
        self.update_bytes = [size, 0];
        let atlas = self.tile_atlas(device, queue, ts, program)?;
        let tile_images = atlas.map(|atlas| atlas.view.clone());
        let (operations, lookup) =
            if program.tile_patterns.is_empty() && program.ramp_words.is_empty() && program.geometry.words.is_empty() && program.material_images.is_empty() {
                (Cow::Borrowed(program.operations.as_slice()), self.lookup.clone())
            } else {
                let mut words = texturecraft_texel::srgb_lut().map(u32::from).to_vec();
                words.extend(&program.ramp_words);
                let geometry_start = words.len();
                words.extend(&program.geometry.words);
                let offsets = program.tile_patterns.append_words(&mut words, atlas);
                let (images, decals) = program.material_images.append_words(&mut words, atlas, program.surface.is_some());

                // Side-table words that name an image hold its record offset (`pack_image`)
                for &(word, image) in &program.image_words {
                    let at = LOOKUP_WORDS as usize + word as usize;
                    words[at] = images.get(image as usize).copied().unwrap_or(u32::MAX);
                }

                // The environment's diffuse light, late-bound (`reserve_environment`)
                if let Some(LateEnvironment { word, words: Some(light), .. }) = &program.environment {
                    let at = LOOKUP_WORDS as usize + *word as usize;
                    words[at..at + ENVIRONMENT_WORDS].copy_from_slice(light);
                }
                let limits = device.limits();

                // The operation stores the offset as an exactly represented float
                if ((!offsets.is_empty() || !decals.is_empty()) && words.len() >= 1 << 24)
                    || (words.len() * 4) as u64 > limits.max_storage_buffer_binding_size.min(limits.max_buffer_size)
                {
                    return Err("Procedural settings exceed the GPU parameter buffer limit.".into());
                }

                let mut operations = program.operations.clone();
                for op in operations.iter_mut().filter(|op| op.constraints[0] != 0) {
                    let row = (op.constraints[0] - 1) as usize;
                    op.constraints[0] =
                        u32::try_from(geometry_start + row * program.geometry.stride).map_err(|_| "The GPU geometry mask offset is too large.")?;
                }
                for op in operations.iter_mut().filter(|op| op.ids[1] == TILE_GENERATOR_OPCODE) {
                    let index = op.high[3] as usize;
                    op.high[3] = *offsets.get(index).ok_or("A Tile Generator operation has no settings.")? as f32;
                }
                for op in &mut operations {
                    if op.ids[1] == IMAGE_SOURCE_OPCODE {
                        op.ids[2] = *images.get(op.ids[2] as usize).ok_or("An image source has no binding.")?;
                    }

                    // Placed planars and warps (the first of P1's selectors) read their frame record
                    if op.procedural[3] == DECAL_PROJECTION || op.procedural[3] == packages::PROJECTION_SELECTORS.start {
                        op.uv[0] = *decals.get(op.uv[0] as usize).ok_or("A decal has no frame.")? as f32;
                    }
                }
                let lookup = upload_composite_buffer(device, "tc_composite_tile_patterns", bytemuck::cast_slice(&words), wgpu::BufferUsages::STORAGE)?;
                (Cow::Owned(operations), lookup)
            };
        let tile_images = tile_images.as_ref().unwrap_or(&self.default_tile_images);
        let brush_alpha = program.brush_alpha.as_ref().unwrap_or(&self.default_brush_alpha);
        let brush_stencil = program.brush_stencil.as_ref().unwrap_or(&self.default_brush_stencil);
        let empty_operation = Operation::zeroed();
        let limits = device.limits();
        if (operations.len() * size_of::<Operation>()) as u64 > limits.max_storage_buffer_binding_size.min(limits.max_buffer_size) {
            return Err("The layer program exceeds the adapter's storage-buffer limit".into());
        }

        let operation_bytes = if operations.is_empty() { bytemuck::bytes_of(&empty_operation) } else { bytemuck::cast_slice(operations.as_ref()) };
        let ops = upload_composite_buffer(device, "tc_composite_operations", operation_bytes, wgpu::BufferUsages::STORAGE)?;

        // The memory retry's halved window; a texel whose paint it cannot hold takes what the device binds
        let device_words = max_paint_words(&limits);
        let mut max_words = device_words.min(self.paint_word_limit.unwrap_or(usize::MAX));

        // A background window stages as one piece, so the preparation yields instead of draining
        if warm_window.is_some() {
            max_words = max_words.min((crate::gpu_memory::upload_budget::MAX_PENDING_BYTES / 4) as usize);
        }

        // Without padding or filter stages, the layer_source reads take only the display texels
        let sampled = (shift, shift > 0 && halo == 0 && !filtered);

        // Allow padding beyond the filter halo and one neighbor row for interpolation or slopes
        let reach = halo.saturating_add(radius).saturating_add(1);
        let inputs_fit = |chunk| !banded.any() || banded.fit(&limits, program, source_size.1, input_rows(chunk, shift, reach, source_size.1));
        let regions: Vec<CompositeRegion> = match gather {
            Some(gather) => gather.regions.iter().map(|region| region.viewport(shift, extent)).collect(),
            None => vec![region],
        };
        let windows = match paint_windows(program, &regions, source_size, sampled, halo, max_words, &inputs_fit) {
            Err(_) if max_words < device_words => {
                max_words = device_words;
                paint_windows(program, &regions, source_size, sampled, halo, max_words, &inputs_fit)?
            }
            windows => windows?,
        };
        self.largest_paint_words = windows.iter().map(|&(_, _, words)| words).max().unwrap_or(0);

        // The band uniform: the positional words, the field layout and the package vec4s
        let band_values =
            |(width, rows, top, left): (u32, u32, u32, u32), [paint_x, paint_y, paint_columns, paint_rows]: [u32; 4], field_rect: [u32; 4], field_base: u32| {
                let mut values = [0; packages::UNIFORM_WORDS];
                values[..packages::FIELD_LAYOUT].copy_from_slice(&[
                    width,
                    rows,
                    top,
                    area,
                    source_size.0,
                    source_size.1,
                    1 << shift,
                    u32::from(program.glossiness),
                    program.layer_count,
                    pitch,
                    program.display_outputs,
                    left,
                    u32::from(program.coverage.is_some()),
                    source_size.0.div_ceil(32),
                    radius,
                    u32::from(program.needs_surface)
                        | (u32::from(program.baked.is_some()) << 1)
                        | (u32::from(program.brush_stencil.is_some()) << 2)
                        | (u32::from(!program.geometry.words.is_empty()) << 3)
                        | (u32::from(program.mix_baked_ao) << 4),
                    paint_x,
                    paint_y,
                    paint_columns,
                    paint_rows,
                    field_rect[0],
                    field_rect[1],
                    field_rect[2],
                    field_rect[3],
                    field_base,
                    group_base,
                    program.groups.words_per_level,
                    program.groups.channels,
                    0,
                    0,
                    field_rect[2],
                    field_rect[3],
                    id_width,
                    id_height,
                    bake_words[0],
                    bake_words[1],
                    0,
                    0,
                    0,
                    program.mask_layer,
                    0,
                    0,
                    0,
                    0,
                ]);

                // The prepare pass sets the third layout word to its input operation
                values[packages::FIELD_LAYOUT..packages::FIELD_LAYOUT + 2].copy_from_slice(&[texel_words, u32::from(texel_words > FIELD_WORDS)]);
                packages::write_band_uniform(program, &mut values);
                values
            };
        let make_bindings = |values: &[u32], paint: &wgpu::Buffer, band: Option<&BandInputs>| -> Result<wgpu::BindGroup, String> {
            let coverage = band.and_then(|band| band.coverage.as_ref()).unwrap_or(&coverage);
            let surface = band.and_then(|band| band.surface.as_ref()).unwrap_or(&surface);
            let baked = band.and_then(|band| band.baked.as_ref()).unwrap_or(&baked);
            let params = upload_composite_buffer(device, "tc_composite_band", bytemuck::cast_slice(values), wgpu::BufferUsages::UNIFORM)?;
            let mut entries = [
                wgpu::BindGroupEntry { binding: 0, resource: params.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: ops.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: lookup.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: scratch.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 4, resource: paint.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 5, resource: coverage.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(surface) },
                wgpu::BindGroupEntry { binding: 7, resource: vertices.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 8, resource: wgpu::BindingResource::TextureView(baked) },
                wgpu::BindGroupEntry { binding: 9, resource: wgpu::BindingResource::TextureView(brush_alpha) },
                wgpu::BindGroupEntry { binding: 10, resource: wgpu::BindingResource::TextureView(tile_images) },
                wgpu::BindGroupEntry { binding: 11, resource: wgpu::BindingResource::TextureView(&brush_stencil.image) },
                wgpu::BindGroupEntry { binding: 12, resource: brush_stencil.uniforms.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 13, resource: wgpu::BindingResource::TextureView(curvature.as_ref().map_or(baked, |levels| &levels.image)) },
                wgpu::BindGroupEntry {
                    binding: 14,
                    resource: curvature.as_ref().map_or_else(|| lookup.as_entire_binding(), |levels| levels.layout.as_entire_binding()),
                },
                wgpu::BindGroupEntry { binding: 15, resource: wgpu::BindingResource::TextureView(id_bake.as_ref().unwrap_or(baked)) },
            ];
            let mut count = if curvature.is_some() { 15 } else { 13 };
            if id_bake.is_some() {
                entries.swap(count, 15);
                count += 1;
            }
            let mut entries = entries[..count].to_vec();

            // P2: the micro detail maps, bound with the curvature levels
            if let (Some(maps), Some(levels)) = (micro_maps.as_ref().filter(|_| curvature.is_some()), &micro_levels) {
                entries.push(wgpu::BindGroupEntry { binding: 16, resource: wgpu::BindingResource::TextureView(maps) });
                entries.push(wgpu::BindGroupEntry { binding: 18, resource: wgpu::BindingResource::TextureView(levels) });
            }

            // P3b: the whole-map generator fields
            if let Some(fields) = &generator_fields {
                entries.push(wgpu::BindGroupEntry { binding: 17, resource: wgpu::BindingResource::TextureView(fields) });
            }
            if self.underlay_binding {
                let buffer = underlay.as_ref().unwrap_or(&lookup);
                entries.push(wgpu::BindGroupEntry { binding: 19, resource: buffer.as_entire_binding() });
            }
            let (carried_scalars, carried_colors) =
                program.brush_carried.as_ref().map_or((&self.default_carried, &self.default_carried), |carried| (&carried.scalars, &carried.colors));
            entries.push(wgpu::BindGroupEntry { binding: 20, resource: wgpu::BindingResource::TextureView(carried_scalars) });
            entries.push(wgpu::BindGroupEntry { binding: 21, resource: wgpu::BindingResource::TextureView(carried_colors) });
            Ok(device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("tc_composite_band"), layout: &self.bindings, entries: &entries }))
        };
        let mut packed = Vec::new();
        let mut pending_bytes = 0;
        let mut last_submission = None;
        let make_encoder = || device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("tc_composite") });
        let submit = |encoder: wgpu::CommandEncoder, bounds: CompositeRegion, submitted: &mut MipsDirty| {
            let submission = queue.submit([encoder.finish()]);
            submitted.include(bounds);
            submission
        };

        // Paint staging shared by the pre-pass and the output windows, written in pieces within the pending limit
        let mut staged = 0;

        // Whether this draw's whole-set pre-pass uploads through `paint_upload`, which then stays
        let mut pre_pass_paint = false;

        // Evaluate each whole-set stack once in shared stripe scratch before the bands read its results
        if !resumed_whole && let (Some(whole), Some(prepare), Some(kernels)) = (&whole, &prepare, &self.filter_gpu) {
            let [x0, y0, x1, y1] = whole.region;
            let fields = program.filters.stages.len() as u32;
            let paint_limit = (max_words * 4) as u64;

            // Pack and upload a paint window, after submitting what reads the previous one
            let background = warm_window.is_some();
            let upload = |window: &CompositePaintWindow,
                          words: usize,
                          encoder: &mut wgpu::CommandEncoder,
                          (buffer, packed): (&mut Option<wgpu::Buffer>, &mut Vec<u32>),
                          staged: &mut u64| {
                queue.submit([std::mem::replace(encoder, make_encoder()).finish()]);
                window.pack(&program.paint, words, packed);
                let bytes = (words * 4) as u64;
                let paint = match buffer {
                    Some(paint) if paint.size() >= bytes => paint,
                    _ => buffer.insert(device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("tc_composite_paint"),
                        size: bytes.next_power_of_two().min(paint_limit),
                        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    })),
                };
                crate::gpu_memory::upload_budget::write_words(device, queue, background, staged, (paint, 0, packed), preview)
            };

            // Background uploads resume at the same work unit after reaching the staging limit
            let warm = warm_window.is_some();
            let bound = |pending: &mut u64, staged: &mut u64, bytes: u64, encoder: &mut wgpu::CommandEncoder| -> Result<bool, String> {
                if *pending > 0 && *pending + bytes > paint_limit {
                    if warm {
                        return Ok(true);
                    }

                    let submission = queue.submit([std::mem::replace(encoder, make_encoder()).finish()]);
                    #[cfg(all(test, not(target_arch = "wasm32")))]
                    super::UPLOAD_WAITS.set(super::UPLOAD_WAITS.get() + 1);
                    crate::gpu_memory::upload_budget::wait_for_submission(device, queue, Some(submission), preview)?;
                    *pending = 0;
                    *staged = 0;
                }
                *pending += bytes;
                Ok(false)
            };
            let mut pre_pass_bytes = 0;
            let start = first_stripe.max(y0);
            for top in (start..y1).step_by(whole.stripe_rows as usize) {
                let rows = whole.stripe_rows.min(y1 - top);
                let mut encoder = make_encoder();

                // The units an earlier background step already ran in this stripe
                let skip = if top == start { first_unit } else { 0 };
                let mut unit = 0;

                // Split the stripe by source chunk only when a shared paint window exceeds the budget
                let (low, high) = whole.paint_window(source_size, top, rows);
                let stripe_window = CompositePaintWindow::covering(low, high, [source_size.0, source_size.1], &program.paint);
                let paint_words = pre_pass_paint_words(max_words);
                let stripe_words = stripe_window.words(&program.paint, paint_words);
                if let Some(words) = stripe_words {
                    if bound(&mut pre_pass_bytes, &mut staged, (words * 4) as u64, &mut encoder)? {
                        if let Some(cursor) = warm_window.as_deref_mut() {
                            cursor.whole_next = top;
                            cursor.whole_unit = unit;
                        }
                        self.warm_fence = Some(queue.submit([std::mem::replace(&mut encoder, make_encoder()).finish()]));
                        return Err(GPU_PIPELINES_PENDING.into());
                    }

                    self.largest_paint_words = self.largest_paint_words.max(words);
                    upload(&stripe_window, words, &mut encoder, (&mut self.paint_upload, &mut packed), &mut staged)?;
                    pre_pass_paint = true;
                }
                for pass in &whole.stages.passes {
                    let field_rect = whole.field_rect(pass, top, rows);
                    let set_bounds = field_bounds(field_rect, source_size);
                    let field_words = field_rect[2] * field_rect[3] * texel_words;
                    let offset = |slot: u32| pass.slot(slot, fields) * field_words;
                    let values = |paint_params: [u32; 4]| {
                        let mut values = band_values((0, 0, 0, 0), paint_params, field_rect, 0);
                        values[packages::WHOLE_COMPACT..packages::WHOLE_COMPACT + 4].copy_from_slice(&pass.compact(fields));
                        values
                    };
                    let (source_width, source_rows) =
                        if tile_work == 0 { (field_rect[2], field_rect[3]) } else { composite_band_size(field_rect[2], tile_work) };
                    let mut work = 0u64;
                    for &output in &pass.stages {
                        let stage = &program.filters.stages[output];

                        // P8: a level stage runs only where a block of its tile scale lies, on its base stage's field
                        if !udim::runs_over(program.udim_layout.as_ref(), stage.level, field_rect, (source_size, wraps)) {
                            continue;
                        }

                        let reuses_field = udim::reuses_base_field(&program.filters.stages, output);
                        let direct = stage.filter.is_none() && stage.cell == 1;
                        let slot = if direct { output as u32 } else { fields };
                        let stage_values = |paint_params: [u32; 4]| {
                            let mut source = values(paint_params);
                            source[25..28].copy_from_slice(&[slot, stage.layer, stage.preceding]);
                            source[packages::FIELD_LAYOUT + 2] = stage.input;
                            source[packages::FIELD_LAYOUT + 3] = u32::from(wraps) | stage.input_kind | stage.view | if stage.input2 != 0 { INPUT2 } else { 0 };

                            // A second input source (operation plus one), the mask views
                            source[38] = stage.input2;
                            source[packages::MASK_VIEW..packages::MASK_VIEW + 4].copy_from_slice(&stage.mask_view);
                            source
                        };
                        let source_rows_total = if reuses_field { 0 } else { field_rect[3] };
                        let mut chunks: Vec<[u32; 4]> = (0..source_rows_total)
                            .step_by(source_rows as usize)
                            .flat_map(|y| {
                                (0..field_rect[2])
                                    .step_by(source_width as usize)
                                    .map(move |x| [x, y, source_width.min(field_rect[2] - x), source_rows.min(field_rect[3] - y)])
                            })
                            .rev()
                            .collect();
                        while let Some(chunk @ [x, y, columns, chunk_rows]) = chunks.pop() {
                            let paint_params = if stripe_words.is_some() {
                                if unit < skip {
                                    unit += 1;
                                    continue;
                                }

                                stripe_window.params()
                            } else {
                                // The chunk's own paint, split in two while it does not fit
                                let (low, high) = chunk_paint(field_rect, chunk, source_size, wraps);
                                let window = CompositePaintWindow::covering(low, high, [source_size.0, source_size.1], &program.paint);
                                let Some(words) = window.words(&program.paint, paint_words) else {
                                    if chunk_rows < 2 {
                                        return Err("Paint inputs of the whole-set filter exceed the adapter's buffer limit.".into());
                                    }

                                    let half = chunk_rows / 2;
                                    chunks.extend([[x, y + half, columns, chunk_rows - half], [x, y, columns, half]]);
                                    continue;
                                };

                                if unit < skip {
                                    unit += 1;
                                    continue;
                                }

                                if bound(&mut pre_pass_bytes, &mut staged, (words * 4) as u64, &mut encoder)? {
                                    if let Some(cursor) = warm_window.as_deref_mut() {
                                        cursor.whole_next = top;
                                        cursor.whole_unit = unit;
                                    }
                                    self.warm_fence = Some(queue.submit([std::mem::replace(&mut encoder, make_encoder()).finish()]));
                                    return Err(GPU_PIPELINES_PENDING.into());
                                }

                                self.largest_paint_words = self.largest_paint_words.max(words);
                                upload(&window, words, &mut encoder, (&mut self.paint_upload, &mut packed), &mut staged)?;
                                pre_pass_paint = true;
                                #[cfg(all(test, not(target_arch = "wasm32")))]
                                PRE_PASS_CHUNK_WINDOWS.set(PRE_PASS_CHUNK_WINDOWS.get() + 1);
                                work = 0;
                                window.params()
                            };
                            let work_here = u64::from(columns).saturating_mul(u64::from(chunk_rows)).saturating_mul(tile_work);
                            if work > 0 && work.saturating_add(work_here) > MAX_TILE_WORK_PER_SUBMISSION {
                                queue.submit([std::mem::replace(&mut encoder, make_encoder()).finish()]);
                                work = 0;
                            }
                            let mut source = stage_values(paint_params);
                            source[28..32].copy_from_slice(&chunk);
                            let paint = self.paint_upload.as_ref().ok_or("paint upload buffer is missing")?;
                            let source_bindings = make_bindings(&source, paint, None)?;
                            let mut compute =
                                encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("tc_whole_set_source"), timestamp_writes: None });
                            compute.set_pipeline(prepare);
                            compute.set_bind_group(0, &source_bindings, &[]);
                            compute.dispatch_workgroups(columns.div_ceil(WORKGROUP), chunk_rows.div_ceil(WORKGROUP), 1);
                            drop(compute);
                            work = work.saturating_add(work_here);
                            unit += 1;
                        }

                        // The stage's filters ran in the earlier step when its unit is done
                        let done = unit < skip;
                        unit += 1;
                        if done {
                            continue;
                        }

                        let region = NeighbourhoodRegion {
                            rect: field_rect,
                            original: offset(fields),
                            blur: pass.blur(fields, offset),
                            output: offset(output as u32),
                            field_words: texel_words,
                            input: stage.input_bits(texel_words),
                            wrap: stage.wrap,
                            bounds: set_bounds,
                        };

                        // Chunk row gathers to stay within the submission budget
                        queue.submit([std::mem::replace(&mut encoder, make_encoder()).finish()]);
                        work = 0;
                        if reuses_field && direct {
                            let field = (field_rect[2], field_rect[3]);
                            kernels.encode_copy(
                                device,
                                &mut encoder,
                                &scratch,
                                (region.original, field.0, [0; 2]),
                                (region.output, field.0, 0),
                                [field.0, field.1],
                                texel_words,
                            );
                        }
                        let _budget = kernels.budget(queue, stage.filter.map_or(1, NeighbourhoodFilter::work_per_texel), pre_pass_budget());
                        if stage.cell > 1 {
                            let target = if stage.filter.is_some() { region.original } else { region.output };
                            kernels.encode_cells(device, &mut encoder, &scratch, NeighbourhoodRegion { output: target, ..region }, stage.cell);
                        }
                        if let Some(filter) = stage.filter {
                            kernels.encode(device, &mut encoder, &scratch, region, filter);
                        }
                    }

                    // The stripe's rows of the pass's outputs, from their fields into the results
                    let done = unit < skip;
                    unit += 1;
                    if done {
                        continue;
                    }

                    let from = [(x0 as i32 - field_rect[0] as i32) as u32, (top as i32 - field_rect[1] as i32) as u32];
                    for &output in &pass.outputs {
                        let index = whole.stages.outputs.iter().position(|&own| own == output).ok_or("A whole-set output has no result.")?;
                        let result = whole.result_base(whole_base, index);
                        kernels.encode_copy(
                            device,
                            &mut encoder,
                            &scratch,
                            (offset(output as u32), field_rect[2], from),
                            (result, x1 - x0, top - y0),
                            [x1 - x0, rows],
                            texel_words,
                        );
                    }
                    queue.submit([std::mem::replace(&mut encoder, make_encoder()).finish()]);
                }
            }
        }
        if let Some(cursor) = &mut warm_window {
            cursor.whole_ready = whole.is_some();
            cursor.whole_next = 0;
            cursor.whole_unit = 0;
        }
        let start_window = warm_window.as_deref().filter(|cursor| cursor.paint_words == max_words).map_or(0, |cursor| cursor.next);

        // A stroke retains tiles for later overlapping windows until a whole-set draw or retry
        let keeps_tiles = self.paint_word_limit.is_none() && warm_window.is_none() && program.region.is_some() && gather.is_none();
        for (index, (chunk, window, words)) in windows.into_iter().enumerate().skip(start_window) {
            // Within the device's paint limit and any set memory budget, after an earlier window freed the cache
            let tile_limit = keeps_tiles.then(|| {
                // The cache's own buffer counts as room: a reused buffer stays within it, a replaced one is freed
                let cache = self.paint_tiles.as_ref().map_or(0, PaintTileCache::bytes);
                let budget =
                    if self.memory_budget == u64::MAX { u64::MAX } else { self.memory_budget.saturating_sub(self.held_bytes().saturating_sub(cache)) / 4 };
                (max_words as u64).min(budget)
            });

            // The chunk's paint and banded inputs stay resident until its submission runs
            let input_band = input_rows(chunk, shift, reach, source_size.1);
            let tiles = match (&window, tile_limit) {
                (CompositePaintWindow::Uniform(tiles), Some(limit)) => {
                    let plan = PaintTileCache::plan(self.paint_tiles.as_ref(), &program.paint, *tiles, limit);

                    // A window the cache cannot take uploads directly; the next one builds a cache of its size
                    if plan.is_none() {
                        self.paint_tiles = None;
                    }
                    plan
                }
                _ => None,
            };
            let paint_bytes = tiles.as_ref().map_or((words * 4) as u64, PaintTilePlan::bytes);
            let bytes = paint_bytes + if banded.any() { banded.bytes(program, source_size.1, input_band) } else { 0 };
            if pending_bytes + bytes > (max_words * 4) as u64 && last_submission.is_some() {
                if let Some(cursor) = &mut warm_window {
                    cursor.paint_words = max_words;
                    cursor.next = index;
                    self.warm_fence = last_submission;
                    return Err(GPU_PIPELINES_PENDING.into());
                }

                #[cfg(all(test, not(target_arch = "wasm32")))]
                super::UPLOAD_WAITS.set(super::UPLOAD_WAITS.get() + 1);
                crate::gpu_memory::upload_budget::wait_for_submission(device, queue, last_submission.take(), preview)?;
                pending_bytes = 0;

                // The wait also retired the staged paint
                staged = 0;
            }

            // A background window would drain the staged paint first: continue on a later frame instead
            if staged > 0
                && staged + paint_bytes > crate::gpu_memory::upload_budget::MAX_PENDING_BYTES
                && let Some(cursor) = &mut warm_window
            {
                cursor.paint_words = max_words;
                cursor.next = index;
                self.warm_fence = Some(queue.submit([]));
                return Err(GPU_PIPELINES_PENDING.into());
            }

            let [paint_x, paint_y, paint_columns, paint_rows] = window.params();
            let paint = match tiles {
                Some(plan) => {
                    // The cache replaces the window-sized upload buffer, unless the pre-pass uses it
                    if !pre_pass_paint {
                        self.paint_upload = None;
                    }
                    PaintTileCache::upload(&mut self.paint_tiles, device, queue, plan, &mut staged, preview)?;
                    self.paint_tiles.as_ref().ok_or("The paint tile cache is missing.")?.buffer()
                }
                None => {
                    window.pack(&program.paint, words, &mut packed);

                    // The paint buffer holds the paint alone; the banded inputs have buffers of their own
                    let upload_size = paint_bytes.max(4).next_power_of_two().min((max_words * 4) as u64);
                    if self.paint_upload.as_ref().is_none_or(|buffer| buffer.size() < paint_bytes) {
                        self.paint_upload = Some(device.create_buffer(&wgpu::BufferDescriptor {
                            label: Some("tc_composite_paint"),
                            size: upload_size,
                            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                            mapped_at_creation: false,
                        }));
                    }
                    let paint = self.paint_upload.as_ref().ok_or("paint upload buffer is missing")?;
                    crate::gpu_memory::upload_budget::write_words(device, queue, warm_window.is_some(), &mut staged, (paint, 0, &packed), preview)?;
                    paint
                }
            };

            // Tiling: this chunk's rows of the inputs the device cannot hold whole
            let band_inputs = if banded.any() { Some(banded.upload(gpu, program, source_size.1, input_band)?) } else { None };
            let mut encoder = make_encoder();
            let mut work = 0u64;
            let mut bounds: Option<CompositeRegion> = None;
            let mut bands = band_axis(chunk.min[1], chunk.max[1], band_rows, split_pages);
            let mut row = bands.next();
            let mut next = chunk.min[0];
            while let Some((top, rows)) = row {
                let left = next;
                let limit = left.saturating_add(band_width).min(chunk.max[0]);
                next = if split_pages { self.below_cache.run_end(left, limit, top) } else { limit };
                let width = next - left;
                if next == chunk.max[0] {
                    next = chunk.min[0];
                    row = bands.next();
                }
                let source_work = u64::from(width).saturating_mul(u64::from(rows)).saturating_mul(tile_work);
                let band_work = source_work.saturating_add(field_area(width, rows).saturating_mul(filter_work));
                if let Some(written) = bounds.take_if(|_| work.saturating_add(band_work) > submit_budget) {
                    let previous = std::mem::replace(&mut encoder, make_encoder());
                    submit(previous, written, submitted);
                    work = 0;
                }
                let field = CompositeRegion { min: [left << shift, top << shift], max: [(left + width) << shift, (top + rows) << shift] }.expanded(halo);
                let mut field_rect =
                    [field.min[0], field.min[1], field.max[0].min(source_size.0) - field.min[0], field.max[1].min(source_size.1) - field.min[1]];
                if wraps {
                    // The whole halo on every side; the origin can lie below zero (i32 bits)
                    let start = |pixel: u32| (i64::from(pixel << shift) - i64::from(halo)) as i32 as u32;
                    field_rect = [start(left), start(top), (width << shift).saturating_add(halo * 2), (rows << shift).saturating_add(halo * 2)];
                }

                // Only wrapping stages may sample field-local texels across a set edge
                let set_bounds = field_bounds(field_rect, source_size);
                let mut values = band_values((width, rows, top, left), [paint_x, paint_y, paint_columns, paint_rows], field_rect, field_base);
                BandInputs::write_uniform(band_inputs.as_ref().map_or(BandInputs::WHOLE, |band| band.words), &mut values);
                if let Some(whole) = &whole {
                    whole.write_uniform(&mut values, whole_base);
                }
                let bindings = |values: &[u32]| make_bindings(values, paint, band_inputs.as_ref());
                let cached_below = if use_pages && let Some(codec) = &self.below_codec {
                    let target = RestoreRegion { origin: [left, top], size: [width, rows], word: below_base as u32, pitch, plane_words: area };
                    self.below_cache.restore_band(device, &mut encoder, codec, &scratch, target)?
                } else {
                    false
                };
                if filtered && let (Some(prepare), Some(kernels)) = (&prepare, &self.filter_gpu) {
                    let fields = program.filters.stages.len() as u32;
                    let field_words = field_rect[2] * field_rect[3] * texel_words;
                    let offset = |slot| field_base + slot * field_words;
                    let (source_width, source_rows) =
                        if tile_work == 0 { (field_rect[2], field_rect[3]) } else { composite_band_size(field_rect[2], tile_work) };
                    for (output, stage) in program.filters.stages.iter().enumerate() {
                        if cached_below && skip_band_lower_fields && below.is_some_and(|below| stage.layer < below.cut) {
                            continue;
                        }

                        // The whole-set pre-pass evaluated this stage for the bands
                        if whole.as_ref().is_some_and(|whole| whole.stages.stages.contains(&output)) {
                            continue;
                        }

                        // P8: a level stage runs only where a block of its tile scale lies, on its base stage's field
                        if !udim::runs_over(program.udim_layout.as_ref(), stage.level, field_rect, (source_size, wraps)) {
                            continue;
                        }

                        let reuses_field = udim::reuses_base_field(&program.filters.stages, output);
                        let mut source = values;
                        let direct = stage.filter.is_none() && stage.cell == 1;
                        let slot = if direct { output as u32 } else { fields };
                        source[25..28].copy_from_slice(&[slot, stage.layer, stage.preceding]);
                        source[packages::FIELD_LAYOUT + 2] = stage.input;

                        // Periodic copies extend beyond the set while stage bounds preserve seams
                        source[packages::FIELD_LAYOUT + 3] = u32::from(wraps) | stage.input_kind | stage.view | if stage.input2 != 0 { INPUT2 } else { 0 };

                        // A second input source (operation plus one), the mask views
                        source[38] = stage.input2;
                        source[packages::MASK_VIEW..packages::MASK_VIEW + 4].copy_from_slice(&stage.mask_view);
                        if let Some((channel, first, cut)) = stage.anchor {
                            source[36..39].copy_from_slice(&[channel_slot(channel), first, cut]);
                            source[40..43].copy_from_slice(&channel.default_value().map(f32::to_bits));
                        }
                        let source_chunks = if reuses_field { 0 } else { field_rect[3] };
                        for y in (0..source_chunks).step_by(source_rows as usize) {
                            for x in (0..field_rect[2]).step_by(source_width as usize) {
                                let columns = source_width.min(field_rect[2] - x);
                                let rows = source_rows.min(field_rect[3] - y);
                                let work_here = u64::from(columns).saturating_mul(u64::from(rows)).saturating_mul(tile_work);
                                if work > 0 && work.saturating_add(work_here) > submit_budget {
                                    let previous = std::mem::replace(&mut encoder, make_encoder());
                                    last_submission = Some(match bounds.take() {
                                        Some(written) => submit(previous, written, submitted),
                                        None => queue.submit([previous.finish()]),
                                    });
                                    work = 0;
                                }
                                source[28..32].copy_from_slice(&[x, y, columns, rows]);
                                let source_bindings = bindings(&source)?;
                                let mut pass =
                                    encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("tc_spatial_source"), timestamp_writes: None });
                                pass.set_pipeline(prepare);
                                pass.set_bind_group(0, &source_bindings, &[]);
                                pass.dispatch_workgroups(columns.div_ceil(WORKGROUP), rows.div_ceil(WORKGROUP), 1);
                                work = work.saturating_add(work_here);
                            }
                        }
                        let region = NeighbourhoodRegion {
                            rect: field_rect,
                            original: offset(fields),
                            blur: [offset(fields + 1), offset(fields + 2)],
                            output: offset(output as u32),
                            field_words: texel_words,
                            input: stage.input_bits(texel_words),
                            wrap: stage.wrap,
                            bounds: set_bounds,
                        };
                        if reuses_field && direct {
                            let field = (field_rect[2], field_rect[3]);
                            kernels.encode_copy(
                                device,
                                &mut encoder,
                                &scratch,
                                (region.original, field.0, [0; 2]),
                                (region.output, field.0, 0),
                                [field.0, field.1],
                                texel_words,
                            );
                        }
                        if stage.cell > 1 {
                            let target = if stage.filter.is_some() { region.original } else { region.output };
                            kernels.encode_cells(device, &mut encoder, &scratch, NeighbourhoodRegion { output: target, ..region }, stage.cell);
                        }
                        if let Some(filter) = stage.filter {
                            kernels.encode(device, &mut encoder, &scratch, region, filter);
                        }
                    }
                }
                if (cached_below || cache_target.is_some())
                    && let Some(below) = below
                {
                    values[packages::BELOW_CACHE..packages::BELOW_CACHE + 4].copy_from_slice(&[
                        below_base as u32,
                        below.cut,
                        if cache_target.is_some() { 2 } else { 1 },
                        below.channels,
                    ]);
                }
                let bindings = bindings(&values)?;
                {
                    let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("tc_composite"), timestamp_writes: None });
                    pass.set_pipeline(&pipeline);
                    pass.set_bind_group(0, &bindings, &[]);
                    pass.dispatch_workgroups(width.div_ceil(WORKGROUP), rows.div_ceil(WORKGROUP), 1);
                }
                if let (Some((raw, origin)), Some(plan)) = (cache_target, below) {
                    for plane in 0..plan.words {
                        encoder.copy_buffer_to_texture(
                            wgpu::TexelCopyBufferInfo {
                                buffer: &scratch,
                                layout: wgpu::TexelCopyBufferLayout {
                                    offset: (below_base + u64::from(area) * u64::from(plane)) * 4,
                                    bytes_per_row: Some(pitch * 4),
                                    rows_per_image: None,
                                },
                            },
                            wgpu::TexelCopyTextureInfo { origin: wgpu::Origin3d { x: left - origin[0], y: top - origin[1], z: plane }, ..raw.as_image_copy() },
                            wgpu::Extent3d { width, height: rows, depth_or_array_layers: 1 },
                        );
                    }
                }
                if let Some(gather) = gather {
                    let words = u32::try_from(words_per_pixel).map_err(|_| "The seam sources' words exceed 32-bit addressing.")?;
                    let band = GatheredBand { origin: [left, top], size: [width, rows], pitch, area, words, kinds: copies };
                    gather.encode(device, &mut encoder, &scratch, &band)?;
                }
                for (texture, &copy) in textures.iter().copied().zip(copies) {
                    let Some((offset, bytes_per_texel)) = copy else { continue };
                    encoder.copy_buffer_to_texture(
                        wgpu::TexelCopyBufferInfo {
                            buffer: &scratch,
                            layout: wgpu::TexelCopyBufferLayout { offset: stride * offset, bytes_per_row: Some(pitch * bytes_per_texel), rows_per_image: None },
                        },
                        wgpu::TexelCopyTextureInfo { origin: wgpu::Origin3d { x: left, y: top - output_top, z: 0 }, ..texture.as_image_copy() },
                        wgpu::Extent3d { width, height: rows, depth_or_array_layers: 1 },
                    );
                }
                let band = CompositeRegion { min: [left, top], max: [left + width, top + rows] };
                bounds = Some(bounds.map_or(band, |region| region.union(band)));
                work = work.saturating_add(band_work);
            }
            if let Some(written) = bounds {
                last_submission = Some(submit(encoder, written, submitted));
            }
            pending_bytes += bytes;
        }
        self.update_bytes[1] = self.paint_upload.as_ref().map_or(0, wgpu::Buffer::size) + self.paint_tiles.as_ref().map_or(0, PaintTileCache::bytes);
        if can_use_pages {
            self.cache_use = if fully_cached {
                MaterialCacheUse::Covered
            } else if use_pages {
                MaterialCacheUse::Partial
            } else {
                MaterialCacheUse::Cold
            };
        }
        Ok(())
    }

    /// `asynchronous`: compile on the device's worker instead of in place
    fn filter_pipelines_ready(&mut self, device: &wgpu::Device, asynchronous: bool, priority: crate::compile_queue::Priority) -> Result<bool, String> {
        if self.filter_gpu.is_none() {
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.filter_gpu = self.compiles.device_pipelines().filters.get(device, &self.compiles, asynchronous, self.shared_test_kernels, priority)?;
            }
            #[cfg(target_arch = "wasm32")]
            {
                let _ = (asynchronous, priority);
                self.filter_gpu = Some(NeighbourhoodGpu::for_device(device, self.shared_test_kernels));
            }
        }
        Ok(self.filter_gpu.is_some())
    }

    /// Whether `program`'s pipelines are compiled; starts compiling them otherwise (on worker
    /// threads when [`Self::set_asynchronous_compile`] is on). An error when their compile failed.
    /// Also reports whether a failed compile released the cached inputs, even when the retry is
    /// pending or fails.
    pub(crate) fn pipelines_ready(&mut self, device: &wgpu::Device, program: &CompositeProgram) -> (Result<bool, String>, bool) {
        self.pipelines_compiled_reporting(device, program, self.asynchronous)
    }

    /// Like [`Self::pipelines_ready`], but compiles in place when `asynchronous` is off
    fn pipelines_compiled(&mut self, device: &wgpu::Device, program: &CompositeProgram, asynchronous: bool) -> Result<bool, String> {
        self.pipelines_compiled_reporting(device, program, asynchronous).0
    }

    /// [`Self::pipelines_compiled`] plus whether the compile's out-of-memory retry released the
    /// cached inputs
    fn pipelines_compiled_reporting(&mut self, device: &wgpu::Device, program: &CompositeProgram, asynchronous: bool) -> (Result<bool, String>, bool) {
        if program.underlay.is_some() && !self.underlay_binding {
            return (Err("The GPU cannot bind a CPU material underlay.".into()), false);
        }

        let poll = |compositor: &mut Self| {
            let priority = compositor.compile_priority();
            let filters_ready = program.filters.stages.is_empty() || compositor.filter_pipelines_ready(device, asynchronous, priority)?;
            compositor
                .pipelines()
                .get(device, &compositor.pipeline_layout, program, asynchronous.then_some(priority), &compositor.compiles)
                .map(|pipelines| pipelines.is_some() && filters_ready)
        };
        let result = poll(self);
        if !self.pipelines().retry_viewport_compile(program, &result) {
            return (result, false);
        }

        log::warn!("GPU viewport pipeline compilation ran out of memory, freeing cached GPU inputs and retrying");
        self.release_all_inputs();
        let retry = poll(self);
        self.pipelines().retry_viewport_compile(program, &retry);
        (retry, true)
    }

    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) fn simulate_viewport_compile_oom(&mut self, program: &CompositeProgram) -> Option<()> {
        self.pipelines().simulate_viewport_compile_oom(program)
    }

    /// Start compiling `program`'s pipelines on worker threads without compositing.
    pub(crate) fn prewarm(&mut self, device: &wgpu::Device, program: &CompositeProgram, priority: crate::compile_queue::Priority) {
        if !program.filters.stages.is_empty() {
            let _ = self.filter_pipelines_ready(device, true, priority);
        }
        self.pipelines().prewarm(device, &self.pipeline_layout, program, &self.compiles, priority);
    }

    /// Remember the pipeline variant of texture set `ts`'s viewport program
    pub(crate) fn remember_variant(&mut self, ts: usize, program: &CompositeProgram) {
        self.pipelines().remember(ts, program);
    }

    /// Forget every set's remembered variant (the sets were replaced)
    pub(crate) fn forget_variants(&mut self) {
        self.pipelines().forget();
    }

    /// Start compiling the variant a live clone or smudge stroke on texture set `ts` needs
    /// (true once compiled)
    pub(crate) fn prewarm_pickup(&mut self, device: &wgpu::Device, ts: usize) -> bool {
        self.pipelines().prewarm_pickup(device, &self.pipeline_layout, ts, &self.compiles)
    }

    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) fn has_pickup_variant(&self, ts: usize) -> bool {
        self.pipelines().has_pickup_variant(ts)
    }

    /// [`Self::compose`] whole, compiling new pipelines in place even when they otherwise compile
    /// on worker threads: for work that cannot wait for them (a brush's pickup source)
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(crate) fn compose_now(
        &mut self,
        gpu: (&wgpu::Device, &wgpu::Queue),
        program: &CompositeProgram,
        target: (usize, (u32, u32)),
        textures: &[&wgpu::Texture],
    ) -> Result<(), String> {
        let asynchronous = std::mem::replace(&mut self.asynchronous, false);
        let result = self.compose(gpu, program, (target.0, target.1, 0, None), textures, &mut MipsDirty::Clean);
        self.asynchronous = asynchronous;
        result
    }

    /// Compile new pipelines on worker threads (the app's viewport) or in place (tests, wasm).
    pub(crate) fn set_asynchronous_compile(&mut self, asynchronous: bool) {
        self.asynchronous = asynchronous && !cfg!(target_arch = "wasm32");
        self.viewport_uploads = self.asynchronous && !self.preview;
    }

    /// A preview or thumbnail compositor queues its compiles at background priority and waits for
    /// the GPU without holding the device
    pub(crate) fn set_preview(&mut self, preview: bool) {
        self.preview = preview;
        self.viewport_uploads = self.asynchronous && !preview;
    }

    fn compile_priority(&self) -> crate::compile_queue::Priority {
        crate::compile_queue::Priority::for_composite(self.preview)
    }

    pub(super) fn pipelines(&self) -> std::sync::MutexGuard<'_, CompositePipelines> {
        self.pipelines.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Bytes of the last update's working buffer and paint upload buffer.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) fn update_bytes(&self) -> [u64; 2] {
        self.update_bytes
    }
}

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod tests {
    use super::upload_composite_buffer;
    use crate::gpu_composite::*;
    use crate::headless::Headless;
    use crate::mips_dirty::MipsDirty;
    use texturecraft_core::TextureSet;
    use texturecraft_geom::primitives;

    #[test]
    fn compacted_batches_keep_their_budget_until_the_copy_retires() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        let (device, queue) = (&gpu.device, &gpu.queue);
        let mut compositor = GpuCompositor::new(device);
        let codec = super::PageCodec::new(device);
        let identity = Arc::new(());
        let channels = 1 << channel_slot(Channel::Roughness);
        let page_side = super::MATERIAL_CACHE_PAGE;
        let layout = super::CacheLayout { extent: (2 * page_side, page_side), shift: 0, padding: 0, channels };
        compositor.below_cache.select(0, &identity, layout);
        compositor.make_room(0);
        let mut original_bytes = 0;
        let mut compact_bytes = 0;

        for column in 0..2 {
            let size = [page_side - column, page_side];
            let raw = device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R32Uint,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let pages = codec.store(device, queue, &raw, size, channels, &compositor.material_cache_accounting).unwrap();
            assert!(compositor.material_cache_accounting.has_pending_submissions());
            let source_bytes = pages.0[0].allocation().size();
            original_bytes += source_bytes;
            let start = column * page_side;
            let region = CompositeRegion::from_pixels([start, 0], [start + size[0], size[1]]);
            compositor.below_cache.insert(region, pages, MaterialCacheJob::new(region)).unwrap();
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();

            assert!(!compositor.material_cache_accounting.has_pending_submissions(), "the renderer can stop polling after pack completion");
            let before = compositor.held_bytes();
            if column == 1 {
                compositor.memory_budget = before;
                assert!(!compositor.reclaim_material_cache_capacity(device, queue));
                assert_eq!(compositor.below_cache.stored_bytes(), compact_bytes + source_bytes);
                compositor.memory_budget = u64::MAX;
            }

            assert!(compositor.reclaim_material_cache_capacity(device, queue));
            assert!(compositor.material_cache_accounting.has_pending_submissions());
            let resident = compositor.below_cache.stored_bytes();
            let replacement_bytes = resident - compact_bytes;
            compact_bytes = resident;
            let during_copy = compositor.held_bytes();
            assert!(replacement_bytes < source_bytes);
            assert_eq!(during_copy, before + replacement_bytes, "the old and new cache buffers share the budget during the copy");
            eprintln!("page {column}: {before} held before the copy, {during_copy} during the copy, {resident} resident after compaction");
        }

        compositor.release_all_inputs();

        assert!(compositor.held_bytes() > compact_bytes, "clearing the cache cannot retire its last queued copy");
        assert!(compositor.material_cache_accounting.has_pending_submissions(), "eviction still needs a viewport poll for the last copy");
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();

        assert!(!compositor.material_cache_accounting.has_pending_submissions(), "retirement cancels viewport polling");
        assert_eq!(compositor.held_bytes(), 0);
        assert!(compact_bytes < original_bytes);
    }

    #[test]
    fn paint_reuses_material_prepared_on_multiple_pages_before_the_first_stroke() {
        use crate::readback::Readback;
        use texturecraft_core::Layer;

        let Some(gpu) = Headless::for_required_tests() else { return };
        let size = (256, 128);
        let color = Channel::BaseColor;
        let mut project = Project::new("Material below paint", "builtin:plane");
        let mut set = TextureSet::new("Plane", 0, 128);
        set.uv_tiles = vec![1001, 1002];

        assert_eq!(set.size(), size);
        project.texture_sets.push(set);
        let lower = project.alloc_id();
        let mut layer = Layer::new(lower, "Blurred", LayerKind::Paint, &[color]);
        layer.content_effects.push(Effect::new(project.alloc_id(), EffectKind::Filter(Filter::Blur { radius: 48.0, wrap: false })));
        project.insert_layer(0, layer, None, false).unwrap();
        let upper = project.alloc_id();
        project.insert_layer(0, Layer::new(upper, "Active", LayerKind::Paint, &[color]), None, false).unwrap();
        let mut pixels = PixelStore::default();
        for y in 24..92 {
            for x in 24..220 {
                pixels.layer_mut(lower, color, size).set(x, y, &[45000, 0, 0, u16::MAX]);
            }
        }

        let (device, queue) = (&gpu.device, &gpu.queue);
        let output = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("tc_below_cache_test"),
            size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let mut compositor = GpuCompositor::new(device);
        let identity = Arc::new(());
        let mut prime = CompositeProgram::try_compile_region(&project, &pixels, 0, None).unwrap();
        prime.cache_material_below(upper, identity.clone(), 0, None);
        let prime = Arc::new(prime);

        assert!(prime.below_cache.as_ref().is_some_and(|plan| plan.cut == prime.layer_count), "the new paint layer is still empty");
        let page = MaterialCacheJob::new(CompositeRegion::from_pixels([0, 0], [128, 128]));
        let page = page.with_occupied_pages(Arc::new(BTreeSet::from([(0, 0), (1, 0)])));

        assert!(compositor.pipelines_compiled(device, &prime, false).unwrap());
        compositor.simulate_viewport_compile_oom(&prime).unwrap();
        compositor.prepare_material_below((device, queue), &prime, (0, size, 0), &page).unwrap();

        assert!(compositor.below_cache.owned_by(0), "the successful compile retry restored the cache owner");
        assert_eq!(compositor.below_cache.occupied, page.occupied);
        assert!(compositor.held_bytes() >= compositor.below_cache.stored_bytes());
        let reused = MaterialCacheJob::new(page.region);
        compositor.prepare_material_below((device, queue), &prime, (0, size, 0), &reused).unwrap();

        assert_eq!(reused.state(), MaterialCacheState::Ready);

        // A second page can fit before capture but exceed the budget once its inputs are resident
        compositor.release_warm_inputs();
        let other_page = MaterialCacheJob::new(CompositeRegion::from_pixels([128, 0], [256, 128]));
        let planes = prime.below_cache.as_ref().unwrap().words;
        let batch_bytes = u64::from(128 * 128 * planes) * 4 + super::PageCodec::packed_capacity([128, 128], planes);
        compositor.memory_budget = compositor.held_bytes() + batch_bytes;

        assert!(compositor.prepare_material_below((device, queue), &prime, (0, size, 0), &other_page).unwrap_err().contains("budget"));
        assert!(compositor.warm_scratch.is_none() && compositor.warm_paint_upload.is_none());
        assert!(compositor.below_cache.covers(page.region));
        compositor.memory_budget = u64::MAX;
        compositor.release_draw_inputs(0);
        compositor.compose((device, queue), &prime, (0, size, 0, None), &[&output], &mut MipsDirty::Clean).unwrap();

        assert!(compositor.below_cache.hits > 0, "a whole-material edit reuses ready pages even before the full cache is warm");
        let partial = Readback::blocking(device, queue, &output).unwrap().2;
        let reference = CompositeProgram::try_compile_region(&project, &pixels, 0, None).unwrap();
        compositor.compose((device, queue), &reference, (0, size, 0, None), &[&output], &mut MipsDirty::Clean).unwrap();
        let reference = Readback::blocking(device, queue, &output).unwrap().2;

        assert!(partial.iter().zip(reference).all(|(&cached, reference)| cached.abs_diff(reference) <= 1));
        compositor.below_cache.hits = 0;
        let job = MaterialCacheJob::new(CompositeRegion::from_pixels([0, 0], [size.0, size.1]));
        compositor.prepare_material_below((device, queue), &prime, (0, size, 0), &job).unwrap();

        assert_eq!(job.state(), MaterialCacheState::Ready, "the submitted cache can serve subsequent draws on the same queue without a CPU readback");
        let cached_bytes = compositor.below_cache.bytes(0);

        assert!(cached_bytes > 0);
        assert_eq!(compositor.below_cache.hits, 0);
        pixels.layer_mut(upper, color, size).set(56, 76, &[0, 60000, 0, u16::MAX]);
        pixels.layer_mut(upper, color, size).set(175, 76, &[0, 0, 60000, u16::MAX]);

        // Use a dirty rectangle that crosses a page boundary with different band alignment
        let dirty = CompositeRegion::from_pixels([32, 63], [192, 97]);
        let draw = |compositor: &mut GpuCompositor, pixels: &PixelStore, identity: Option<&Arc<()>>| {
            let mut program = CompositeProgram::try_compile_region(&project, pixels, 0, Some(dirty)).unwrap();
            if let Some(identity) = identity {
                program.cache_material_below(upper, identity.clone(), 0, Some(dirty));
                let suffix = CompositeProgram::try_compile_above(&project, pixels, 0, 1, Some(dirty), None).unwrap();
                program.set_cached_suffix(suffix);
            }
            compositor.compose((device, queue), &program, (0, size, 0, Some(dirty)), &[&output], &mut MipsDirty::Clean).unwrap();
            Readback::blocking(device, queue, &output).unwrap().2
        };
        let painted = draw(&mut compositor, &pixels, Some(&identity));
        let cached_upload = compositor.largest_paint_words;

        assert_eq!(compositor.below_cache.bytes(0), cached_bytes, "foreground painting cannot build more cache pages");
        assert!(compositor.below_cache.hits >= 2, "the first stroke reuses both prepared pages");
        let uncached = draw(&mut compositor, &pixels, None);

        assert!(cached_upload < compositor.largest_paint_words, "the cached draw uploads only paint from the suffix");
        assert!(painted.iter().zip(&uncached).all(|(&cached, &reference)| cached.abs_diff(reference) <= 1));

        pixels.layer_mut(lower, color, size).set(56, 78, &[0, 50000, 0, u16::MAX]);
        let edited = draw(&mut compositor, &pixels, Some(&Arc::new(())));

        assert_eq!(compositor.below_cache.bytes(0), 0);
        assert_eq!(job.state(), MaterialCacheState::Retry);
        assert_eq!(page.state(), MaterialCacheState::Retry, "overlapping captures keep earlier jobs tied to eviction");
        assert_eq!(reused.state(), MaterialCacheState::Retry, "reuse keeps the same eviction contract");
        assert_eq!(edited, draw(&mut compositor, &pixels, None));

        compositor.prepare_material_below((device, queue), &prime, (0, size, 0), &page).unwrap();

        // Restore the lower pixels used to prime this generation, then filter the active paint
        pixels.layer_mut(lower, color, size).set(56, 78, &[45000, 0, 0, u16::MAX]);
        for y in 52..76 {
            for x in 124..132 {
                pixels.layer_mut(upper, color, size).set(x, y, &[0, 60000, 0, u16::MAX]);
            }
        }
        let filter = Effect::new(project.alloc_id(), EffectKind::Filter(Filter::Blur { radius: 4.0, wrap: false }));
        project.layer_mut(upper).unwrap().content_effects.push(filter);
        let reference = CompositeProgram::try_compile_region(&project, &pixels, 0, None).unwrap();
        compositor.compose((device, queue), &reference, (0, size, 0, None), &[&output], &mut MipsDirty::Clean).unwrap();
        let original = Readback::blocking(device, queue, &output).unwrap().2;
        let mut cached = reference;
        cached.cache_material_below(upper, identity, 0, None);
        cached.set_cached_suffix(CompositeProgram::try_compile_above(&project, &pixels, 0, 1, None, None).unwrap());
        compositor.compose((device, queue), &cached, (0, size, 0, None), &[&output], &mut MipsDirty::Clean).unwrap();

        assert!(matches!(compositor.cache_use, MaterialCacheUse::Partial));
        let partial = Readback::blocking(device, queue, &output).unwrap().2;

        assert!(partial.iter().zip(&original).all(|(&cached, &reference)| cached.abs_diff(reference) <= 1));

        compositor.prepare_material_below((device, queue), &prime, (0, size, 0), &job).unwrap();
        compositor.compose((device, queue), &cached, (0, size, 0, None), &[&output], &mut MipsDirty::Clean).unwrap();

        assert!(matches!(compositor.cache_use, MaterialCacheUse::Suffix));
        let result = Readback::blocking(device, queue, &output).unwrap().2;

        assert!(result.iter().zip(original).all(|(&cached, reference)| cached.abs_diff(reference) <= 1));
    }

    /// A stroke's regional draws keep their paint tiles, counted as held memory. A lower memory
    /// budget and a whole-set draw afterwards free them
    #[test]
    fn a_whole_set_draw_or_a_lower_budget_frees_the_counted_paint_tiles() {
        use texturecraft_core::Layer;

        let Some(mut gpu) = Headless::for_required_tests() else { return };
        let (device, queue) = (&gpu.device, &gpu.queue);
        let size = (128, 128);
        let color = Channel::BaseColor;
        let mut project = Project::new("Stroke tiles", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, size.0));
        let id = project.alloc_id();
        project.insert_layer(0, Layer::new(id, "Paint", LayerKind::Paint, &[color]), None, false).unwrap();
        let mut pixels = PixelStore::default();
        pixels.layer_mut(id, color, size).set(10, 10, &[40_000, 0, 0, u16::MAX]);
        gpu.renderer.set_texture_sets(device, queue, &[(size, 0)], 1);
        let whole = CompositeProgram::try_compile_region(&project, &pixels, 0, None).unwrap();
        let region = CompositeRegion::from_pixels([0, 0], [64, 64]);
        let stroke = CompositeProgram::try_compile_region(&project, &pixels, 0, Some(region)).unwrap();
        gpu.renderer.composite_on_gpu(device, queue, 0, &whole).unwrap();
        let output = gpu.renderer.display_textures()[0][DisplayKind::BaseColor as usize].clone();

        let mut compositor = GpuCompositor::new(device);
        compositor.make_room(0);
        compositor.compose((device, queue), &stroke, (0, size, 0, Some(region)), &[&output], &mut MipsDirty::Clean).unwrap();
        let tiles = compositor.paint_tile_buffer().map(wgpu::Buffer::size).expect("a regional draw keeps its tiles");

        assert!(compositor.held_bytes() >= tiles);
        compositor.memory_budget = compositor.held_bytes();
        let material = IdBake { size: [1, 1], data: Arc::new(vec![1.0; 3]) };
        let waiting = compositor.start_warm_upload::<()>(queue, move |device, queue, budget| {
            Ok(super::UploadedInput::IdBake(0, IdBakeCache::upload(device, queue, &material, Some(budget), false)?))
        });

        assert_eq!(waiting.unwrap_err(), GPU_PIPELINES_PENDING);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let result = loop {
            let result = compositor.finish_warm_upload();
            if !result.as_ref().is_err_and(|error| error == GPU_PIPELINES_PENDING) {
                break result;
            }

            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        };

        let refusal = result.unwrap_err();
        assert!(refusal.contains("budget"), "the resident paint tiles have already consumed the upload headroom");
        assert_ne!(refusal, crate::gpu_memory::upload_budget::MATERIAL_CACHE_BUDGET_BUSY, "resident pressure is a fixed refusal");

        compositor.update_memory_budget(compositor.held_bytes() - 1);

        assert!(compositor.paint_tile_buffer().is_none(), "the lower budget has no room for the kept tiles");

        gpu.renderer.composite_on_gpu(device, queue, 0, &stroke).unwrap();

        assert!(gpu.renderer.paint_tile_buffer().is_some());
        gpu.renderer.composite_on_gpu(device, queue, 0, &whole).unwrap();

        assert!(gpu.renderer.paint_tile_buffer().is_none(), "a whole-set draw ends the stroke's region");
    }

    #[test]
    fn a_warm_upload_retries_after_scratch_is_released() {
        check_warm_upload_recovery(false);
    }

    #[test]
    fn a_warm_upload_retries_after_a_capture_is_released() {
        check_warm_upload_recovery(true);
    }

    fn upload_test_id_bake(compositor: &mut GpuCompositor, queue: &wgpu::Queue, material: &IdBake) -> Result<(), String> {
        let material = material.clone();
        let started = compositor.start_warm_upload::<()>(queue, move |device, queue, budget| {
            Ok(super::UploadedInput::IdBake(0, IdBakeCache::upload(device, queue, &material, Some(budget), false)?))
        });

        assert_eq!(started.unwrap_err(), GPU_PIPELINES_PENDING);
        assert!(compositor.warm_upload.is_some());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while compositor.warm_slot.busy() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }

        compositor.finish_warm_upload()
    }

    #[test]
    fn a_background_upload_makes_room_for_retained_seam_working_buffers() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        let mut compositor = GpuCompositor::new(&gpu.device);
        let material = IdBake { size: [1, 1], data: Arc::new(vec![1.0; 3]) };
        let input_bytes = size_of::<[u32; 4]>() as u64;
        let buffer = || {
            gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("seam working space"),
                size: input_bytes,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            })
        };
        compositor.make_room(0);
        compositor.memory_budget = 2 * input_bytes;
        compositor.gather_scratch = Some(buffer());
        compositor.gather_paint_upload = Some(buffer());

        let first = upload_test_id_bake(&mut compositor, &gpu.queue, &material);

        assert_eq!(first.unwrap_err(), crate::gpu_memory::upload_budget::MATERIAL_CACHE_BUDGET_BUSY);
        assert_eq!(compositor.held_bytes(), 0, "the refused upload left no reservation");

        upload_test_id_bake(&mut compositor, &gpu.queue, &material).unwrap();
        assert_eq!(compositor.held_bytes(), input_bytes, "a retry can use the released space");
    }

    fn check_warm_upload_recovery(with_capture: bool) {
        use crate::gpu_memory::upload_budget::MATERIAL_CACHE_BUDGET_BUSY;

        let Some(gpu) = Headless::for_required_tests() else { return };
        let (device, queue) = (&gpu.device, &gpu.queue);
        let mut compositor = GpuCompositor::new(device);
        let material = IdBake { size: [1, 1], data: Arc::new(vec![1.0; 3]) };
        let input_bytes = size_of::<[u32; 4]>() as u64;
        compositor.make_room(0);
        compositor.memory_budget = input_bytes;
        let capture = if with_capture {
            let texture = input_texture(device, "warm upload test capture", (2, 2), 1, wgpu::TextureFormat::R32Uint);
            compositor.active_capture_bytes = u64::from(texture.width() * texture.height()) * size_of::<u32>() as u64;
            Some(texture)
        } else {
            compositor.scratch = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("warm upload test scratch"),
                size: input_bytes,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            }));
            None
        };

        let refused = upload_test_id_bake(&mut compositor, queue, &material).unwrap_err();
        let working_bytes = compositor.active_capture_bytes + compositor.scratch.as_ref().map_or(0, wgpu::Buffer::size);
        let refused_bytes = compositor.held_bytes();
        assert_eq!(refused_bytes, 0, "the blocked input leaves no upload charge");
        drop((capture, compositor.scratch.take()));
        compositor.active_capture_bytes = 0;
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();

        upload_test_id_bake(&mut compositor, queue, &material).unwrap();
        let published_bytes = compositor.held_bytes();
        assert_eq!(published_bytes, input_bytes, "only the uploaded input is retained");
        compositor.release_inputs(0);
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let released_bytes = compositor.held_bytes();
        assert_eq!(released_bytes, 0, "discarding the input releases its charge");
        eprintln!("Tracked bytes: {working_bytes} working, {refused_bytes} after refusal, {published_bytes} published, {released_bytes} after release");

        assert_eq!(refused, MATERIAL_CACHE_BUDGET_BUSY, "working memory can clear before the next attempt");
    }

    #[test]
    fn warm_paint_windows_resume_without_waiting_or_repeating_the_whole_set_filter() {
        use crate::gpu_neighbourhood::WHOLE_SET_TEST_REACH;
        use crate::readback::Readback;
        use texturecraft_core::Layer;

        let Some(mut gpu) = Headless::for_required_tests() else { return };
        let (device, queue) = (&gpu.device, &gpu.queue);
        let mut project = Project::new("Windowed blur", "builtin:plane");
        let size = (128, 128);
        let color = Channel::BaseColor;
        project.texture_sets.push(TextureSet::new("Plane", 0, size.0));
        let lower = project.alloc_id();
        let mut layer = Layer::new(lower, "Blur", LayerKind::Paint, &[color]);
        layer.content_effects.push(Effect::new(project.alloc_id(), EffectKind::Filter(Filter::Blur { radius: 48.0, wrap: false })));
        project.insert_layer(0, layer, None, false).unwrap();
        let upper = project.alloc_id();
        project.insert_layer(0, Layer::new(upper, "Active", LayerKind::Paint, &[color]), None, false).unwrap();
        let mut pixels = PixelStore::default();
        for y in 0..size.1 {
            for x in 0..size.0 {
                pixels.layer_mut(lower, color, size).set(x, y, &[(x * 400) as u16, (y * 400) as u16, 0, u16::MAX]);
            }
        }
        WHOLE_SET_TEST_REACH.set(Some(1));
        let program = CompositeProgram::try_compile_region(&project, &pixels, 0, None);
        WHOLE_SET_TEST_REACH.set(None);
        let mut program = program.unwrap();

        assert!(program.filters.whole_set().is_some());

        gpu.renderer.set_texture_sets(device, queue, &[(size, 0)], 1);
        gpu.renderer.composite_on_gpu(device, queue, 0, &program).unwrap();
        let output = gpu.renderer.display_textures()[0][DisplayKind::BaseColor as usize];

        assert_eq!((output.width(), output.height()), size);
        let mut compositor = GpuCompositor::new(device);
        compositor.make_room(0);
        let original = Readback::blocking(device, queue, output).unwrap().2;
        let identity = Arc::new(());
        program.cache_material_below(upper, identity.clone(), 0, None);
        let program = Arc::new(program);
        let job = MaterialCacheJob::new(CompositeRegion::from_pixels([0, 0], [size.0, size.1]));

        // One horizontal pair of 64-pixel paint tiles fits in an upload
        compositor.paint_word_limit = Some(2 * 64 * 64 * 2 + 32);

        // The chunk windows one uninterrupted pre-pass uploads for the same windows
        let mut reference = GpuCompositor::new(device);
        reference.paint_word_limit = compositor.paint_word_limit;
        PRE_PASS_CHUNK_WINDOWS.set(0);
        reference.compose((device, queue), &program, (0, size, 0, None), &[output], &mut MipsDirty::Clean).unwrap();
        let whole_chunks = PRE_PASS_CHUNK_WINDOWS.get();

        assert!(whole_chunks > 1);

        PRE_PASS_CHUNK_WINDOWS.set(0);
        UPLOAD_WAITS.set(0);

        assert_eq!(compositor.prepare_material_below((device, queue), &program, (0, size, 0), &job).unwrap_err(), GPU_PIPELINES_PENDING);
        assert!(PRE_PASS_CHUNK_WINDOWS.get() > 0);
        assert_eq!(job.state(), MaterialCacheState::Pending);
        let capture = compositor.warm_capture.as_ref().unwrap();

        assert!(capture.window.progressed());
        assert!(compositor.below_cache.get([0, 0]).is_none());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();

        // An upper edit can keep the lower identity while changing the layout of the whole-set fields
        let filter = Effect::new(project.alloc_id(), EffectKind::Filter(Filter::Blur { radius: 64.0, wrap: false }));
        let edited = project.layer_mut(upper).unwrap();
        edited.kind = LayerKind::Fill(Default::default());
        edited.content_effects.push(filter);
        WHOLE_SET_TEST_REACH.set(Some(1));
        let changed = CompositeProgram::try_compile_region(&project, &pixels, 0, None);
        WHOLE_SET_TEST_REACH.set(None);
        let mut changed = changed.unwrap();
        changed.cache_material_below(upper, identity, 0, None);
        let changed = Arc::new(changed);

        assert_eq!(compositor.prepare_material_below((device, queue), &changed, (0, size, 0), &job).unwrap_err(), GPU_PIPELINES_PENDING);
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();

        // A fresh preparation of the original program continues where each step stopped
        PRE_PASS_CHUNK_WINDOWS.set(0);
        for _ in 0..64 {
            match compositor.prepare_material_below((device, queue), &program, (0, size, 0), &job) {
                Ok(()) => break,
                Err(error) => assert_eq!(error, GPU_PIPELINES_PENDING),
            }
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        }

        assert_eq!(job.state(), MaterialCacheState::Ready);
        assert_eq!(PRE_PASS_CHUNK_WINDOWS.get(), whole_chunks, "each chunk window is uploaded once");
        assert_eq!(UPLOAD_WAITS.get(), 0, "the background preparation never waits for the GPU");

        compositor.paint_word_limit = None;
        compositor.compose((device, queue), &program, (0, size, 0, None), &[output], &mut MipsDirty::Clean).unwrap();

        assert!(matches!(compositor.cache_use, MaterialCacheUse::Covered));
        let warmed = Readback::blocking(device, queue, output).unwrap().2;

        assert!(warmed.iter().zip(original).all(|(&cached, reference)| cached.abs_diff(reference) <= 1));
    }

    #[test]
    fn warm_whole_set_stripes_yield_at_the_upload_limit_and_resume_where_they_stopped() {
        use crate::gpu_neighbourhood::WHOLE_SET_TEST_REACH;
        use crate::readback::Readback;
        use texturecraft_core::Layer;

        let Some(mut gpu) = Headless::for_required_tests() else { return };
        let (device, queue) = (&gpu.device, &gpu.queue);
        let mut project = Project::new("Striped blur", "builtin:plane");
        let size = (128, 128);
        let color = Channel::BaseColor;
        project.texture_sets.push(TextureSet::new("Plane", 0, size.0));
        let lower = project.alloc_id();
        let mut layer = Layer::new(lower, "Blur", LayerKind::Paint, &[color]);
        layer.content_effects.push(Effect::new(project.alloc_id(), EffectKind::Filter(Filter::Blur { radius: 48.0, wrap: false })));
        project.insert_layer(0, layer, None, false).unwrap();
        let upper = project.alloc_id();
        project.insert_layer(0, Layer::new(upper, "Active", LayerKind::Paint, &[color]), None, false).unwrap();
        let mut pixels = PixelStore::default();
        for y in 0..size.1 {
            for x in 0..size.0 {
                pixels.layer_mut(lower, color, size).set(x, y, &[(x * 400) as u16, (y * 400) as u16, 0, u16::MAX]);
            }
        }
        WHOLE_SET_TEST_REACH.set(Some(1));
        let program = CompositeProgram::try_compile_region(&project, &pixels, 0, None);
        WHOLE_SET_TEST_REACH.set(None);
        let mut program = program.unwrap();
        gpu.renderer.set_texture_sets(device, queue, &[(size, 0)], 1);
        gpu.renderer.composite_on_gpu(device, queue, 0, &program).unwrap();
        let output = gpu.renderer.display_textures()[0][DisplayKind::BaseColor as usize];
        let original = Readback::blocking(device, queue, output).unwrap().2;

        program.cache_material_below(upper, Arc::new(()), 0, None);
        let program = Arc::new(program);
        let job = MaterialCacheJob::new(CompositeRegion::from_pixels([0, 0], [size.0, size.1]));
        let mut compositor = GpuCompositor::new(device);
        compositor.make_room(0);

        // One horizontal pair of 64-pixel paint tiles fills an upload; four stripes each read at least that much
        compositor.paint_word_limit = Some(2 * 64 * 64 * 2 + 32);
        PRE_PASS_TEST_STRIPE_ROWS.set(Some(32));
        UPLOAD_WAITS.set(0);
        let first = compositor.prepare_material_below((device, queue), &program, (0, size, 0), &job);

        assert_eq!(first.unwrap_err(), GPU_PIPELINES_PENDING);
        let window = &compositor.warm_capture.as_ref().expect("the started stripes are retained").window;

        assert!(!window.whole_ready && window.progressed(), "the pre-pass continues later instead of uploading past the limit");
        assert!(compositor.warm_fence.is_some());
        for _ in 0..64 {
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            match compositor.prepare_material_below((device, queue), &program, (0, size, 0), &job) {
                Ok(()) => break,
                Err(error) => assert_eq!(error, GPU_PIPELINES_PENDING),
            }
        }
        PRE_PASS_TEST_STRIPE_ROWS.set(None);

        assert_eq!(job.state(), MaterialCacheState::Ready);
        assert_eq!(UPLOAD_WAITS.get(), 0);

        compositor.paint_word_limit = None;
        compositor.compose((device, queue), &program, (0, size, 0, None), &[output], &mut MipsDirty::Clean).unwrap();

        assert!(matches!(compositor.cache_use, MaterialCacheUse::Covered));
        let warmed = Readback::blocking(device, queue, output).unwrap().2;

        assert!(warmed.iter().zip(original).all(|(&cached, reference)| cached.abs_diff(reference) <= 1));
    }

    #[test]
    fn inverse_divide_roughness_matches_the_uncached_draw_on_a_warm_page() {
        use crate::readback::Readback;
        use texturecraft_core::Layer;

        let Some(mut gpu) = Headless::for_required_tests() else { return };
        let channel = Channel::Roughness;
        let size = (128, 128);
        let mut project = Project::new("Inverse divide", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, size.0));
        let lower = project.alloc_id();
        project.insert_layer(0, Layer::new(lower, "Lower", LayerKind::Paint, &[channel]), None, false).unwrap();
        let upper = project.alloc_id();
        let mut layer = Layer::new(upper, "Active", LayerKind::Paint, &[channel]);
        layer.channels.get_mut(&channel).unwrap().mode = BlendMode::InverseDivide;
        project.insert_layer(0, layer, None, false).unwrap();
        let mut pixels = PixelStore::default();
        pixels.layer_mut(lower, channel, size).set(0, 0, &[64, u16::MAX]);
        pixels.layer_mut(upper, channel, size).set(0, 0, &[32, u16::MAX]);

        let compile = || CompositeProgram::try_compile_region(&project, &pixels, 0, None).unwrap();
        let mut cached = compile();
        cached.cache_material_below(upper, Arc::new(()), 0, None);
        let cached = Arc::new(cached);
        let job = MaterialCacheJob::new(CompositeRegion::from_pixels([0, 0], [128, 128]));
        let (device, queue) = (&gpu.device, &gpu.queue);
        gpu.renderer.set_texture_sets(device, queue, &[(size, 0)], 1);
        gpu.renderer.warm_material_below(device, queue, 0, &cached, &job);

        assert_eq!(job.state(), MaterialCacheState::Ready);
        let mut draw = |program: &CompositeProgram| {
            gpu.renderer.composite_on_gpu(device, queue, 0, program).unwrap();
            Readback::blocking(device, queue, gpu.renderer.display_textures()[0][DisplayKind::Orm as usize]).unwrap().2
        };
        let reference = draw(&compile());

        assert!(reference[1].abs_diff(128) <= 1, "the uncached inverse divide produces half roughness");
        assert_eq!(draw(&cached), reference);
    }

    #[test]
    fn a_rejected_composite_upload_reports_the_allocation_error() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        let error = crate::gpu_trace::scoped(&gpu.device, "compositing", || {
            upload_composite_buffer(&gpu.device, "tc_composite_band", &[0; 4], wgpu::BufferUsages::empty())
                .expect_err("a rejected allocation must not return a usable buffer")
        })
        .expect_err("the validation scope must collect the allocation error");

        assert!(crate::gpu_memory::is_device_error(&error), "{error}");
        assert!(error.contains("tc_composite_band") && error.contains("Invalid usage flags"), "{error}");
    }

    #[test]
    fn shared_pipelines_release_each_compositors_compile_state() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        if !gpu.shared_test_device {
            return;
        }

        for _ in 0..3 {
            let compiles = Arc::new(crate::PipelineCompiles::default());
            let observer = Arc::downgrade(&compiles);
            let compositor = GpuCompositor::new_with(&gpu.device, true, compiles, Arc::default());

            drop(compositor);

            assert!(observer.upgrade().is_none(), "shared pipelines must not keep a dropped compositor's cache or progress");
        }
    }

    #[test]
    fn viewport_surface_yields_and_preserves_the_final_partial_band() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let grid = Arc::new(UvGBuffer::new(&mesh, 0, 1024, 1025).unwrap());
        let mut compositor = GpuCompositor::new(&gpu.device);
        compositor.set_asynchronous_compile(true);

        // Give the destination a readback usage to inspect the packed texels after the retry
        let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: grid.width, height: grid.height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rg32Uint,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        compositor.surfaces.push(SurfaceCache {
            gbuf: Arc::downgrade(&grid),
            view: texture.create_view(&Default::default()),
            vertices: Some(GpuCompositor::surface_vertices(&gpu.device, &mesh).unwrap()),
            next_row: 0,
            brush_pending: false,
        });
        let first = compositor.uv_surface(&gpu.device, &gpu.queue, &mesh, &grid);
        assert_eq!(first.unwrap_err(), GPU_SURFACE_PENDING);
        compositor.retain_pending_surfaces(std::iter::empty());
        gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        assert!(compositor.advance_pending_surface(&gpu.device, &gpu.queue).unwrap());
        let (ready, _) = compositor.uv_surface(&gpu.device, &gpu.queue, &mesh, &grid).unwrap();
        assert!(!compositor.advance_pending_surface(&gpu.device, &gpu.queue).unwrap());
        for y in [0, grid.height - 1] {
            let (_, _, bytes) = crate::readback::Readback::blocking_rows(&gpu.device, &gpu.queue, ready.texture(), y..y + 1).unwrap();
            for (x, texel) in bytes.as_chunks::<8>().0.iter().enumerate() {
                let i = y as usize * grid.width as usize + x;
                let [u, v] = grid.bary[i].map(texturecraft_texel::to_u16);
                let (tri, bary) = texel.split_at(4);
                assert_eq!(tri, grid.tri[i].to_le_bytes());
                assert_eq!(bary, (u32::from(u) | (u32::from(v) << 16)).to_le_bytes());
            }
        }
    }

    #[test]
    #[ignore = "cold 8K viewport surface upload benchmark"]
    fn bench_cold_surface_upload() {
        use std::time::Instant;

        let Some(gpu) = Headless::for_required_tests() else { return };
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let grid = Arc::new(UvGBuffer::new(&mesh, 0, 8192, 8192).unwrap());
        for viewport in [false, true, true, false, false, true] {
            let mut compositor = GpuCompositor::new(&gpu.device);
            compositor.set_asynchronous_compile(viewport);
            let start = Instant::now();
            let mut longest = std::time::Duration::ZERO;
            let mut calls = 0;
            loop {
                let call = Instant::now();
                let result = compositor.uv_surface(&gpu.device, &gpu.queue, &mesh, &grid);
                longest = longest.max(call.elapsed());
                calls += 1;

                // Simulate the GPU completing between viewport updates. The total includes this fence
                gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                match result {
                    Ok(_) => break,
                    Err(error) => assert_eq!(error, GPU_SURFACE_PENDING),
                }
            }
            println!(
                "cold_surface viewport={viewport} calls={calls} longest_ms={:.3} total_ms={:.3}",
                longest.as_secs_f64() * 1000.0,
                start.elapsed().as_secs_f64() * 1000.0
            );
        }
    }

    /// Inputs of two texture sets on the GPU, set 0 composited before set 1, under `budget`
    fn two_cached_sets(gpu: &Headless, side: u32, budget: crate::gpu_memory::GpuMemoryBudget) -> GpuCompositor {
        let baked = BakedMaps { resolution: side, maps: BTreeMap::from([(BakedMap::AmbientOcclusion, Arc::new(vec![0.5; (side * side) as usize]))]) };
        let mut project = Project::new("Memory budget", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, side));
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let gbuf = Arc::new(UvGBuffer::new(&mesh, 0, side, side).unwrap());
        let mut program = CompositeProgram::try_compile_region(&project, &PixelStore::default(), 0, None).unwrap();
        program.set_surface_inputs(&mesh, &gbuf, Some(&baked)).unwrap();
        let mut compositor = GpuCompositor::new(&gpu.device);
        compositor.memory_budget = budget.bytes();
        for ts in [0, 1] {
            compositor.baked_input(&gpu.device, &gpu.queue, ts, program.baked.as_ref()).unwrap();
            if ts == 0 {
                // Set 0 counts as holding more than any fixed automatic budget would allow
                compositor.baked.get_mut(&0).unwrap().bytes = 64 << 30;
            }
            compositor.make_room(ts);
        }
        compositor
    }

    /// A megabyte setting evicts the least recently composited set's inputs once all cached
    /// inputs exceed it, and keeps the inputs of the set just composited
    #[test]
    fn a_chosen_budget_evicts_the_least_recently_used_set() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        let compositor = two_cached_sets(&gpu, 256, crate::gpu_memory::GpuMemoryBudget::from_megabytes(1));
        assert!(!compositor.baked.contains_key(&0), "the older set's inputs are evicted");
        assert!(compositor.baked.contains_key(&1), "the set just composited keeps its inputs");
    }

    #[test]
    fn lowering_the_budget_evicts_curvature_and_generator_arrays_of_nested_captures() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        let (device, queue) = (&gpu.device, &gpu.queue);
        let mut compositor = GpuCompositor::new(device);
        if compositor.curvature.is_none() || compositor.generator_fields.is_none() {
            return;
        }

        let mut project = Project::new("Nested cache budget", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, 64));
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let grid = Arc::new(UvGBuffer::new(&mesh, 0, 64, 64).unwrap());
        let baked = BakedMaps { resolution: 64, maps: BTreeMap::from([(BakedMap::Curvature, Arc::new(vec![0.5; 64 * 64]))]) };
        let mut program = CompositeProgram::try_compile_region(&project, &PixelStore::default(), 0, None).unwrap();
        program.needs_surface = true;
        program.curvature_sizes[0] = true;
        program
            .p3b_fields
            .requests
            .push(p3b::field_request::FieldRequest { controls: texturecraft_core::KindControls::UvChecker(Default::default()), seed: 0 });
        program.set_surface_inputs(&mesh, &grid, Some(&baked)).unwrap();
        let (surface, _) = compositor.uv_surface(device, queue, &mesh, &grid).unwrap();
        let identity = Arc::new(());
        compositor.make_room(0);
        compositor.below_cache.select(0, &identity, super::CacheLayout { extent: (64, 64), shift: 0, padding: 0, channels: 1 });
        for slot in [0, generator_p2::MAX_CAPTURE_PROGRAMS - 1] {
            let key = super::micro_input_key(super::WARM_SET, slot);
            let bake = compositor.baked_input(device, queue, key, program.baked.as_ref()).unwrap();
            let before = compositor.held_bytes();
            compositor.curvature_inputs(device, queue, key, &program, &bake).unwrap();
            let with_curvature = compositor.held_bytes();
            assert!(with_curvature > before);
            let fields = compositor.generator_fields.as_mut().unwrap();
            for mask_preview in [false, true] {
                fields.fields((device, queue), (key, mask_preview), &program.p3b_fields, None, &surface).unwrap();
            }
            assert!(compositor.held_bytes() > with_curvature);
        }

        compositor.update_memory_budget(compositor.held_bytes() - 1);

        assert!(!compositor.below_cache.has_owner());
        assert_eq!(compositor.held_bytes(), 0, "dropping the lower cache releases every capture's fields");
    }

    /// A megabyte setting counts the UV surfaces a set's composites read: an older set's surface
    /// is evicted with its other inputs, the surface of the set just composited stays
    #[test]
    fn a_chosen_budget_counts_and_evicts_uv_surfaces() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let grids = [0, 1].map(|_| Arc::new(UvGBuffer::new(&mesh, 0, 512, 512).unwrap()));
        let mut compositor = GpuCompositor::new(&gpu.device);
        compositor.memory_budget = crate::gpu_memory::GpuMemoryBudget::from_megabytes(1).bytes();
        for (ts, grid) in grids.iter().enumerate() {
            compositor.uv_surface(&gpu.device, &gpu.queue, &mesh, grid).unwrap();
            compositor.set_grids(ts, [Arc::downgrade(grid)]);
            compositor.make_room(ts);
        }
        let cached = |grid: &Arc<UvGBuffer>| compositor.surfaces.iter().any(|cache| cache.gbuf.ptr_eq(&Arc::downgrade(grid)));
        assert!(!cached(&grids[0]), "the older set's UV surface is evicted");
        assert!(cached(&grids[1]), "the set just composited keeps its UV surface");
    }

    /// A UV grid that is both surface and coverage, and is read by two sets, counts once: a
    /// megabyte setting above its bytes evicts neither set
    #[test]
    fn a_shared_uv_grid_counts_once_against_a_chosen_budget() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let grid = Arc::new(UvGBuffer::new(&mesh, 0, 512, 512).unwrap());
        let mut compositor = GpuCompositor::new(&gpu.device);
        compositor.uv_surface(&gpu.device, &gpu.queue, &mesh, &grid).unwrap();
        compositor.coverage_buffer(&gpu.device, Some(&grid)).unwrap();
        compositor.set_grids(0, [Arc::downgrade(&grid)]);
        compositor.memory_budget = compositor.grid_bytes() * 3 / 2;
        for ts in [0, 1] {
            compositor.set_grids(ts, [Arc::downgrade(&grid), Arc::downgrade(&grid)]);
            compositor.make_room(ts);
        }
        assert!(compositor.last_use.contains_key(&0) && compositor.last_use.contains_key(&1), "neither set is evicted");
    }

    /// A UV grid a set's composite no longer reads, and no other set does, stays counted: a
    /// chosen budget below its bytes frees it
    #[test]
    fn a_uv_grid_no_set_reads_any_more_stays_counted() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let grid = Arc::new(UvGBuffer::new(&mesh, 0, 256, 256).unwrap());
        let mut compositor = GpuCompositor::new(&gpu.device);
        compositor.memory_budget = 1;
        compositor.uv_surface(&gpu.device, &gpu.queue, &mesh, &grid).unwrap();
        compositor.set_grids(0, [Arc::downgrade(&grid)]);
        compositor.set_grids(0, []);
        compositor.make_room(0);
        assert!(compositor.surfaces.is_empty(), "the unread UV surface is freed under the budget");
    }

    /// Auto evicts nothing by size: only the GPU's refusal of an allocation frees cached inputs
    #[test]
    fn auto_keeps_cached_inputs_until_the_gpu_refuses() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        let compositor = two_cached_sets(&gpu, 64, crate::gpu_memory::GpuMemoryBudget::default());
        assert!(compositor.baked.contains_key(&0) && compositor.baked.contains_key(&1), "both sets keep their inputs");
    }

    /// The padding map of a 512² set that lists `pairs` texels past seams
    fn seam_crossings_of(pairs: u32) -> super::super::SeamCrossings {
        super::super::SeamCrossings::new(Arc::new((0..pairs).map(|texel| (texel, texel + 1)).collect()), (512, 512), (false, false, false))
    }

    /// A megabyte setting counts the seam padding lists on the device and evicts the least recently
    /// composited set's list with its other inputs, keeping the list of the set just composited
    #[test]
    fn a_chosen_budget_counts_and_evicts_seam_padding_lists() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        let lists = [0, 1].map(|_| seam_crossings_of(1000));
        let mut compositor = GpuCompositor::new(&gpu.device);
        compositor.seam_crossing = Some(super::super::SeamCrossingPass::new(&gpu.device));
        compositor.make_room(0);
        compositor.seam_crossing.as_mut().unwrap().resident_for(&gpu.device, 0, 0, &lists[0]).unwrap();
        assert!(compositor.cached_bytes(0) > 0, "the list counts toward its set's cached bytes");

        // Room for one list and a half: the second set's list pushes the first set's out
        compositor.memory_budget = compositor.cached_bytes(0) * 3 / 2;
        compositor.make_room(1);
        assert!(compositor.seam_crossing.as_ref().unwrap().bytes(0) > 0, "the first list fits");
        compositor.seam_crossing.as_mut().unwrap().resident_for(&gpu.device, 1, 0, &lists[1]).unwrap();
        compositor.make_room(1);

        let seams = compositor.seam_crossing.as_ref().unwrap();
        assert_eq!(seams.bytes(0), 0, "the older set's list is evicted");
        assert!(seams.bytes(1) > 0, "the set just composited keeps its list");
    }

    /// A reduced display is charged for the pairs it shows, not for every pair of the set
    #[test]
    fn a_reduced_display_is_charged_for_the_pairs_it_shows() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        let crossings = seam_crossings_of(4096);
        let pass = super::super::SeamCrossingPass::new(&gpu.device);

        // A display halved twice shows every fourth texel of every fourth row: rows 0 and 4 hold 256 such pairs
        let full = pass.missing_bytes(0, 0, &crossings);
        let reduced = pass.missing_bytes(0, 2, &crossings);

        assert_eq!(full, super::super::resident_crossings::ResidentCrossings::bytes_for(4096, 0));
        assert_eq!(reduced, super::super::resident_crossings::ResidentCrossings::bytes_for(256, 2));
    }

    /// Source words that outgrow the buffer a set holds make older sets give way before the buffer
    /// is allocated, and a buffer that fits charges nothing
    #[test]
    fn source_words_make_room_before_they_are_allocated() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        let mut compositor = two_cached_sets(&gpu, 64, crate::gpu_memory::GpuMemoryBudget::default());
        compositor.seam_crossing = Some(super::super::SeamCrossingPass::new(&gpu.device));
        assert!(compositor.baked.contains_key(&0) && compositor.baked.contains_key(&1), "both sets keep their inputs");
        compositor.memory_budget = compositor.held_bytes() + 100;

        compositor.reserve_source_words(&gpu.device, 1, 1000);

        assert!(!compositor.baked.contains_key(&0), "the older set's inputs gave way for the words");
        let seams = compositor.seam_crossing.as_ref().unwrap();
        assert_eq!((seams.missing_words(1, 1000), seams.missing_words(1, 600), seams.missing_words(1, 1500)), (0, 0, 500));
    }

    #[test]
    fn releasing_only_seam_inputs_updates_the_viewport_cache_sample() {
        let Some(mut gpu) = Headless::for_required_tests() else { return };
        let lists = [seam_crossings_of(16), seam_crossings_of(32)];
        let mut compositor = GpuCompositor::new(&gpu.device);
        for (set, crossings) in lists.iter().enumerate() {
            compositor.make_room(set);
            compositor.seam_pass(&gpu.device).resident_for(&gpu.device, set, 1, crossings).unwrap();
            compositor.reserve_source_words(&gpu.device, set, 256);
        }
        *gpu.renderer.compositor_slot() = Some(compositor);
        let both = gpu.renderer.sample_composite_input_bytes();

        gpu.renderer.release_composite_draw_inputs(0);

        assert!(gpu.renderer.composite_inputs_changed(), "the viewport needs another sample after releasing the first set");
        let remaining = gpu.renderer.sample_composite_input_bytes();
        assert!(remaining > 0 && remaining < both, "the second set still owns its seam inputs");

        gpu.renderer.release_composite_draw_inputs(0);
        assert!(!gpu.renderer.composite_inputs_changed(), "releasing absent inputs leaves the sample current");

        gpu.renderer.release_composite_draw_inputs(1);
        assert!(gpu.renderer.composite_inputs_changed());
        assert_eq!(gpu.renderer.sample_composite_input_bytes(), 0);
    }

    /// A seam padding list whose padding map expired is freed with the other unused inputs, and so
    /// are the lists of removed sets, while the lists of live sets stay for reuse
    #[test]
    fn expired_and_removed_seam_padding_lists_are_released() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        let mut lists = [0, 1, 2].map(|_| Some(seam_crossings_of(16)));
        let mut compositor = GpuCompositor::new(&gpu.device);
        compositor.seam_crossing = Some(super::super::SeamCrossingPass::new(&gpu.device));
        for (ts, crossings) in lists.iter().enumerate() {
            compositor.seam_crossing.as_mut().unwrap().resident_for(&gpu.device, ts, 0, crossings.as_ref().unwrap()).unwrap();
        }
        let held = |compositor: &GpuCompositor| [0, 1, 2].map(|ts| compositor.seam_crossing.as_ref().unwrap().bytes(ts) > 0);
        assert_eq!(held(&compositor), [true; 3]);

        // Set 0's padding map expires, as when another project replaces the one it belonged to
        lists[0] = None;
        compositor.release_unused_surfaces();

        assert_eq!(held(&compositor), [false, true, true], "only the expired list is freed");

        compositor.retain_texture_sets(2);

        assert_eq!(held(&compositor), [false, true, false], "the removed set's list is freed");
    }
}
