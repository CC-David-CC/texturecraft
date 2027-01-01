//! Bridge between the session and the wgpu renderer: per-frame scene sync (mesh, texture set
//! layout, dirty tiles, environment) and the egui paint callback that renders and blits a view.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use eframe::egui_wgpu::{self, CallbackResources, CallbackTrait, ScreenDescriptor};
use rayon::prelude::*;
use texturecraft_engine::Session;
use texturecraft_engine::compose::{DisplayKind, ImageRes, display_tile_bytes, kinds_for};
use texturecraft_engine::core::{AoMixing, BakedMap, Channel, LayerId};
use texturecraft_engine::geom::{Mesh, glam::Vec2};
use texturecraft_engine::session::ReleasedDab;
#[cfg(not(target_arch = "wasm32"))]
use texturecraft_engine::{
    StackTarget, ViewMode, brush_device,
    compose::PaintTarget,
    paint::{Stamp, UvStamp},
    texel::TileImage,
};
use texturecraft_render::gpu_composite::{CompositeProgram, CompositeRegion, GPU_PIPELINES_PENDING, GPU_SURFACE_PENDING};
use texturecraft_render::renderer::ViewportHeight;
use texturecraft_render::{BakeVisualization, CageGeometry, Frame, Renderer, wgpu};
#[cfg(not(target_arch = "wasm32"))]
use texturecraft_render::{
    gpu_brush::{BrushInput, BrushPipelineKey, GpuBrushStroke},
    gpu_composite::{LiveBrush, LiveBrushTarget},
};

use texturecraft_render::gpu_aux_view::AuxSource;
use texturecraft_render::gpu_quick_mask::{QuickMaskAlpha, QuickMaskOverlay};

use crate::bake_scene::{BakeSceneLink, CageUpload};
use crate::i18n::n_;
use crate::jobs::AppJobs;
use crate::viewport::MaterialPriority;

mod composite_submission;
#[cfg(not(target_arch = "wasm32"))]
mod diagnostics;
#[cfg(not(target_arch = "wasm32"))]
mod material_warmup;
#[cfg(not(target_arch = "wasm32"))]
mod shelf_pipeline_warmup;
#[cfg(not(target_arch = "wasm32"))]
mod underlay;

use composite_submission::CompositeSubmission;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use diagnostics::ViewportWake;
#[cfg(not(target_arch = "wasm32"))]
use material_warmup::{MaterialWarmup, WarmDemand, WarmSelection, WarmSubmission};
#[cfg(not(target_arch = "wasm32"))]
mod environment_job;
#[cfg(not(target_arch = "wasm32"))]
use shelf_pipeline_warmup::ShelfPipelineWarmup;

/// Content shown through the aux texture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AuxView {
    MeshMap(BakedMap),
    Mask(LayerId),
    /// The quick mask being edited, over the base color.
    QuickMask,
    /// The project image of the view picker's "Other..." (`Session::view_image`)
    Image,
    /// The image a color selection reads as its ID mask on its texture set, the ID mesh map on the others (its pick mode)
    IdMask(LayerId),
}

/// A texture set's texels across and down, and its mesh material.
pub type SetLayout = ((u32, u32), usize);

mod composite_key;
mod composite_work;
#[cfg(not(target_arch = "wasm32"))]
mod device_stroke;
mod dropped_syncs;
mod lit_environment;
mod mask_preview;
#[cfg(not(target_arch = "wasm32"))]
mod preview_composite_device;
mod set_compositor;
#[cfg(not(target_arch = "wasm32"))]
mod viewport_brush_device;
#[cfg(not(target_arch = "wasm32"))]
mod viewport_depth_device;
#[cfg(not(target_arch = "wasm32"))]
mod viewport_flatten_device;

use composite_key::CompositeKey;
use composite_work::CompositeWork;
#[cfg(not(target_arch = "wasm32"))]
use device_stroke::DeviceStroke;
pub(crate) use dropped_syncs::DroppedSyncs;
use lit_environment::LitEnvironment;
use mask_preview::MaskPreview;
#[cfg(not(target_arch = "wasm32"))]
use preview_composite_device::PreviewCompositeDevice;
use set_compositor::{CompositeAvailability, SetCompositor};
#[cfg(not(target_arch = "wasm32"))]
use viewport_brush_device::ViewportBrushDevice;
#[cfg(not(target_arch = "wasm32"))]
use viewport_depth_device::ViewportDepthDevice;
#[cfg(not(target_arch = "wasm32"))]
use viewport_flatten_device::ViewportFlattenDevice;

/// The low poly's hard edges without a UV seam (vertex pairs) per material
pub type MissingSeamEdges = Vec<Vec<(u32, u32)>>;

/// What the renderer must catch up with before drawing.
#[derive(Default)]
pub struct SceneSync {
    pub mesh: Option<(Arc<Mesh>, u64)>,
    uv_vertices: Option<Vec<[f32; 4]>>,
    mesh_id: u64,
    /// (texels across and down, material) per texture set, the mesh material count and the
    /// viewport texture resolution (display shift).
    pub sets: Option<(Vec<SetLayout>, usize, u32)>,
    /// The environment name and, for `resource:<name>`, its decoded image.
    pub env: Option<(String, Option<Arc<ImageRes>>)>,
    /// Reduction applied when preparing each display tile.
    pub tile_shift: u32,
    pub overview: Option<(usize, texturecraft_engine::MaterialOverview)>,
    /// The overview was composited off the UI thread: it seeds the set only while nothing
    /// newer (a composite or a tile) has reached the set's textures
    late_overview: bool,
    keep_material_on_resize: bool,
    keep_overview: bool,
    cleared_overviews: Vec<usize>,
    /// No stroke is active: once this frame's composites all completed, the GPU keeps no paint tiles
    release_paint_tiles: bool,
    cpu_texture_sets: Vec<usize>,
    composites: Vec<CompositeSubmission>,
    #[cfg(not(target_arch = "wasm32"))]
    warm_material: Option<WarmSubmission>,
    #[cfg(not(target_arch = "wasm32"))]
    reclaim_warm_storage: bool,
    /// Index zero holds the selected viewport submission when its pipelines should be promoted.
    #[cfg(not(target_arch = "wasm32"))]
    prewarm_first: bool,
    /// Brush kernels to prepare, each with whether a shown view uses it
    #[cfg(not(target_arch = "wasm32"))]
    prewarm_brush: Vec<(BrushPipelineKey, bool)>,
    #[cfg(not(target_arch = "wasm32"))]
    prewarm_shelf: Option<Arc<Vec<CompositeProgram>>>,
    /// The set whose live clone or smudge pipelines the GPU starts compiling ahead (the tool is
    /// picked and the set composites on the GPU)
    prewarm_pickup: Option<usize>,
    composite_work: Option<CompositeWork>,
    pub(crate) compositor_changed: bool,
    /// The GPU memory budget setting
    memory_budget: texturecraft_render::gpu_memory::GpuMemoryBudget,
    pub tiles: Vec<(usize, DisplayKind, u32, u32, Vec<u8>)>,
    released_dabs: Vec<ReleasedDab>,
    /// Aux textures produced on the CPU (layers composite on the CPU): set, extent, RGBA8
    pub aux: Vec<(usize, (u32, u32), Vec<u8>)>,
    blank_masks: Vec<(usize, (u32, u32))>,
    /// Aux views the GPU draws from their sources (layers composite on the GPU)
    aux_views: Vec<(usize, AuxSource)>,
    /// Where the GPU records the sets whose aux view failed to draw ([`GpuLink::aux_failed`])
    aux_failed: Option<Arc<Mutex<BTreeSet<usize>>>>,
    release_aux_views: bool,
    quick_masks: Vec<(usize, QuickMaskOverlay)>,
    quick_mask_failed: Option<Arc<AtomicBool>>,
    release_quick_mask: bool,
    /// One image buffer per aux extent, with all texture sets that need it.
    pub image_aux: BTreeMap<(u32, u32), (Vec<usize>, Vec<u8>)>,
    /// Bake mode's high poly (`None` removes it) and the id it is sent under
    pub bake_high: Option<(Option<Arc<Mesh>>, u64)>,
    /// Which vertices of the high poly (by its id) the bake's rays miss (1) or reach (0)
    pub bake_high_missed: Option<(u64, Vec<f32>)>,
    /// Changed cages: texture set, the cage or `None` to remove it, its topology
    pub bake_cages: Vec<(usize, Option<CageUpload>, u64)>,
    /// Texture sets left after some were removed: their cages go too
    pub bake_cage_count: Option<usize>,
    /// The low poly's hard edges without a UV seam per material, for mesh id
    pub missing_seams: Option<(u64, MissingSeamEdges)>,
}

impl SceneSync {
    fn upload_blank_masks(&self, mut upload: impl FnMut(usize, (u32, u32), &[u8])) {
        let texels = |(width, height): (u32, u32)| width as usize * height as usize;
        let Some(largest) = self.blank_masks.iter().map(|&(_, extent)| texels(extent)).max() else { return };

        // A smaller solid mask can use the prefix of the largest upload
        let pixels = MASK_VIEW_BLANK.repeat(largest);
        for &(set, extent) in &self.blank_masks {
            upload(set, extent, &pixels[..texels(extent) * MASK_VIEW_BLANK.len()]);
        }
    }

    fn changes_base_color(&self, ts: usize) -> bool {
        self.sets.is_some()
            || self.cleared_overviews.contains(&ts)
            || self.overview.as_ref().is_some_and(|(set, _)| *set == ts)
            || self.composites.iter().any(|submission| submission.ts == ts && !submission.program.is_mask_preview())
            || self.tiles.iter().any(|(set, kind, ..)| *set == ts && *kind == DisplayKind::BaseColor)
    }

    #[cfg(test)]
    fn apply_display(&self, renderer: &mut Renderer, device: &wgpu::Device, queue: &wgpu::Queue) -> (Vec<usize>, Vec<(usize, String)>, bool) {
        let own: Vec<_> = self.composites.iter().map(|job| (job.ts, job.program.clone())).collect();
        self.apply_display_diagnosed(renderer, device, queue, None, None, &own)
    }

    /// The sets recreated, the errors, and whether a composite waits for its pipelines. `batch`: the composites of
    /// every scene sync this paint applies, this one's among them; queued work for any other program is released.
    fn apply_display_diagnosed(
        &self,
        renderer: &mut Renderer,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mut layer_counts: Option<&mut [usize; 5]>,
        ctx: Option<&egui::Context>,
        batch: &[(usize, Arc<CompositeProgram>)],
    ) -> (Vec<usize>, Vec<(usize, String)>, bool) {
        let mut reset = Vec::new();
        renderer.set_memory_budget(self.memory_budget);
        if let Some((sets, material_count, shift)) = &self.sets {
            renderer.set_display_shift(*shift);
            reset = renderer.update_texture_sets(device, queue, sets, *material_count, self.keep_material_on_resize);
        }
        for &ts in &self.cleared_overviews {
            renderer.seed_display(device, queue, ts, (1, 1), &[]);
            reset.push(ts);
        }
        for &ts in &self.cpu_texture_sets {
            renderer.release_composite_draw_inputs(ts);
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            if self.prewarm_first
                && let Some(submission) = self.composites.first()
            {
                renderer.prewarm_interactive_composite(device, &submission.program);
            }
            for &(brush, shown) in &self.prewarm_brush {
                renderer.prewarm_gpu_brush(device, brush, shown);
            }
        }
        if let Some(ts) = self.prewarm_pickup {
            renderer.prewarm_pickup_composite(device, ts);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(programs) = &self.prewarm_shelf {
            for program in programs.iter() {
                renderer.prewarm_composite(device, program);
            }
        }

        let mut errors = Vec::new();
        let mut waiting = false;
        // A later pass's sync made before an earlier one was applied does not repeat its submission: keep the batch's
        renderer.retain_pending_composites(batch.iter().map(|(ts, program)| (*ts, program.as_ref())));
        for submission in &self.composites {
            let CompositeSubmission { ts, program, redraw, failed, missed, underlay_drawn, written, .. } = submission;
            let mut job = redraw.as_ref().map(|job| job.lock().unwrap_or_else(PoisonError::into_inner));
            let wake = ctx.filter(|_| job.is_some()).cloned();
            let before = job.as_ref().map(|j| j.completed_rows());
            let composed = renderer.composite_step(device, queue, *ts, program, job.as_deref_mut(), move || {
                if let Some(ctx) = wake {
                    ctx.request_repaint();
                }
            });
            if layer_counts.is_some()
                && let Some(job) = job.as_ref()
                && (before != Some(job.completed_rows()) || composed.is_ok())
            {
                let rows = job.completed_rows();
                if let Some(base) = renderer.display_textures().get(*ts).and_then(|maps| maps.first()) {
                    eprintln!("GPU material redraw: set={ts} rows={rows} displayed={}x{} published={}", base.width(), base.height(), composed.is_ok());
                }
            }
            match composed {
                // The viewport keeps its last result while pipelines compile, UV rows upload or a staged redraw continues
                Err(error)
                    if matches!(error.as_str(), GPU_PIPELINES_PENDING | GPU_SURFACE_PENDING | texturecraft_render::renderer::MATERIAL_REDRAW_PENDING) =>
                {
                    submission.defer();
                    waiting = true;
                }

                // Keep the last displayed textures if the GPU fails after its retry
                Err(error) if texturecraft_render::gpu_memory::is_device_error(&error) => {
                    // Its dirty tiles are spent: the set's next composite draws everything
                    missed.store(true, Ordering::Release);
                    errors.push((*ts, error));
                }

                // A refusal (a layout or limit the compositor cannot take) composites on the CPU
                Err(error) => {
                    failed.store(true, Ordering::Release);
                    errors.push((*ts, error));
                }
                Ok(()) => {
                    if let Some(counts) = layer_counts.as_deref_mut() {
                        use texturecraft_render::gpu_composite::MaterialCacheUse;
                        let usage = if program.is_neutral() || program.is_thumbnail() || program.is_mask_preview() {
                            MaterialCacheUse::Ineligible
                        } else {
                            renderer.material_cache_diagnostics().1
                        };
                        let index = match usage {
                            MaterialCacheUse::Ineligible => 0,
                            MaterialCacheUse::Cold => 1,
                            MaterialCacheUse::Partial => 2,
                            MaterialCacheUse::Covered => 3,
                            MaterialCacheUse::Suffix => 4,
                        };
                        counts[index] += 1;
                    }
                    written.store(true, Ordering::Release);
                    if let Some(drawn) = underlay_drawn {
                        drawn.store(true, Ordering::Release);
                    }
                }
            }
        }

        // A deferred final redraw resumes on a later frame with the tiles it uploaded
        if self.release_paint_tiles && !waiting {
            renderer.release_paint_tiles();
        }
        if let Some((ts, overview)) = &self.overview {
            if self.late_overview {
                renderer.seed_display_unless_written(device, queue, *ts, overview.size, &overview.maps);
            } else {
                renderer.seed_display(device, queue, *ts, overview.size, &overview.maps);
            }
        }
        renderer.upload_display_tiles(device, queue, &self.tiles, self.tile_shift, self.keep_overview);
        if self.release_quick_mask {
            renderer.release_quick_mask_inputs();
        }
        for (ts, overlay) in &self.quick_masks {
            if let Err(err) = renderer.draw_quick_mask(device, queue, *ts, overlay) {
                let device_error = texturecraft_render::gpu_memory::is_device_error(&err);
                errors.push((*ts, err));

                // Preserve other overlays and retry the failed set on its next draw
                if device_error {
                    if let Some(failed) = &self.aux_failed {
                        failed.lock().unwrap_or_else(PoisonError::into_inner).insert(*ts);
                    }
                    continue;
                }

                // Only a refusal (coverage that does not match the set) draws the overlay on the CPU
                if let Some(failed) = &self.quick_mask_failed {
                    failed.store(true, Ordering::Release);
                }
                break;
            }
        }
        if self.release_aux_views {
            renderer.release_aux_view_sources();
        }
        for (ts, source) in &self.aux_views {
            // No CPU view replaces a failed GPU view: the error is shown
            if let Err(error) = renderer.draw_aux_view(device, queue, *ts, source) {
                if let Some(failed) = &self.aux_failed {
                    failed.lock().unwrap_or_else(PoisonError::into_inner).insert(*ts);
                }
                errors.push((*ts, error));
            }
        }
        for dab in &self.released_dabs {
            dab.acknowledge_upload();
        }
        (reset, errors, waiting)
    }
}

/// Lives in egui's callback resources.
pub struct GpuState {
    #[cfg(not(target_arch = "wasm32"))]
    environment_job: Mutex<environment_job::EnvironmentJob>,
    pub renderer: Renderer,
    /// Recreated sets and the display kinds uploaded since recreation, for [`GpuLink`].
    pub recreated: Arc<Mutex<BTreeMap<usize, BTreeSet<DisplayKind>>>>,
    pub reports: Arc<Mutex<GpuReports>>,
    viewport_cache_bytes: Arc<AtomicU64>,
    next_cache_sample_seconds: f64,
    /// Wakes the UI when the GPU side has something to report.
    pub ctx: egui::Context,
    #[cfg(not(target_arch = "wasm32"))]
    diagnostics: Option<Arc<Mutex<diagnostics::Diagnostics>>>,
}

/// Problems the GPU side hands to the UI, which shows them as toasts.
#[derive(Default)]
pub struct GpuReports {
    /// Texture sets whose display textures could not be allocated (out of GPU memory).
    pub memory: Vec<usize>,
    /// wgpu errors no error scope caught (logged instead of wgpu's default panic).
    pub errors: Vec<String>,
    pub performance: Vec<(u64, String)>,
}

/// Most distinct uncaptured GPU errors kept until the UI shows them.
const MAX_GPU_ERRORS: usize = 8;
/// How often a frame looks again while a composite waits for its pipelines
const PIPELINE_POLL: std::time::Duration = std::time::Duration::from_millis(30);
/// Keep the input-cache walk out of the paint callback's per-frame path.
const CACHE_SAMPLE_INTERVAL_SECONDS: f64 = 0.5;
/// The renderer has yet to supply its first numeric cache snapshot.
const CACHE_NOT_SAMPLED: u64 = u64::MAX;
const GPU_COMPOSITE_REFUSED: &str = n_("The GPU compositor cannot take this material. See the app log for details.");
const NO_COVERED_TEXELS: &str = n_("The texture set has no covered UV texels.");

/// The project the GPU compositor compiles for the view: while a layer is soloed, the material
/// from its isolated copy (`compose::solo_project`, as the CPU compositor draws it); the mask view
/// reads the document's own mask, as the CPU's `mask_image` does. The stroke lines of
/// `SetCompositor::plan` before the call are P7's.
fn view_project(session: &Session, mask_view: bool) -> Cow<'_, texturecraft_engine::core::Project> {
    let solo = session.solo.filter(|_| !mask_view);
    let soloed = solo.and_then(|solo| texturecraft_engine::compose::solo_project(&session.doc.project, solo.layer, solo.ignore_mask));
    soloed.map_or(Cow::Borrowed(&session.doc.project), Cow::Owned)
}

/// UI-side bookkeeping of what the GPU already has.
pub struct GpuLink {
    /// Lets frame-order tests control the compositor's elapsed time independently of worker speed.
    #[cfg(test)]
    pub(crate) composite_clock: fn() -> f64,
    pub reset: Arc<AtomicBool>,
    /// [`GpuState::recreated`].
    recreated: Arc<Mutex<BTreeMap<usize, BTreeSet<DisplayKind>>>>,
    pub reports: Arc<Mutex<GpuReports>>,
    viewport_cache_bytes: Arc<AtomicU64>,
    /// Raised when view callbacks kept dropping before the GPU applied their scene syncs (no
    /// frame was painted, e.g. a WebGPU surface not ready yet): send everything again.
    pub lost: Arc<AtomicBool>,
    /// Scene syncs of dropped, unpainted view callbacks, which the next drawn view applies first.
    pub(crate) dropped: Arc<DroppedSyncs>,
    mesh_id: u64,
    sets: Vec<SetLayout>,
    /// The display shift the GPU has (`Prefs::viewport_texture`).
    shift: u32,
    /// The environment the GPU has: name and image identity (a re-imported resource differs).
    env: (String, Option<Weak<ImageRes>>),
    /// What each set's aux texture holds: (view key, revision).
    aux: BTreeMap<usize, (String, u64)>,
    /// Sets whose GPU aux view failed to draw, reported by the GPU side
    aux_failed: Arc<Mutex<BTreeSet<usize>>>,
    /// The view each set drew once more after a failure: a second failure of the same view
    /// keeps the error until the view changes, so a failing view is not redrawn every frame
    aux_retried: BTreeMap<usize, (String, u64)>,
    /// The views whose retry failed as well: leaving the aux views forgets them, so reopening
    /// one draws it afresh (views that were drawn stay reusable)
    aux_given_up: BTreeMap<usize, (String, u64)>,
    /// Image identity without holding its decoded pixels alive.
    aux_image: Option<Weak<ImageRes>>,
    /// Weak identity of the last uploaded ID mask image.
    aux_id_mask: Option<Weak<ImageRes>>,
    /// The display kinds sent to the GPU per set: kinds the set has no channels for are not
    /// converted, unless an earlier upload gave them content that must be overwritten. Only the
    /// renderer recreating a set's textures ([`GpuState::recreated`]) replaces its entry with
    /// kinds uploaded since recreation. A set that keeps its size retains its textures.
    sent: HashMap<usize, BTreeSet<DisplayKind>>,
    pub adapter: String,
    /// The composite pipelines compiling on worker threads and their cache on disk ([`Renderer::pipeline_compiles`])
    pub(crate) compiles: Arc<texturecraft_render::PipelineCompiles>,
    /// Most tiles waiting to be composited since compositing last caught up (progress).
    composite_total: usize,
    /// Next set to serve when the last frame exhausted the shared upload budget.
    upload_cursor: Option<usize>,
    pending_overviews: BTreeSet<usize>,
    /// The active set whose overview input put off, queued again once the user is idle unless its
    /// composite lands or the set resets first
    deferred_overview: Option<usize>,
    /// Deferred sets may receive tiles before their overview resumes.
    late_overviews: BTreeSet<usize>,
    active_overviews: BTreeSet<usize>,
    #[cfg(target_arch = "wasm32")]
    webgl: bool,
    #[cfg(target_arch = "wasm32")]
    last_overview_frame_ms: Option<f64>,
    /// The material overview the composite device makes on a worker thread
    #[cfg(not(target_arch = "wasm32"))]
    overview_job: Option<OverviewJob>,
    #[cfg(not(target_arch = "wasm32"))]
    shelf_start: Option<egui::Context>,
    /// Preview work (material overviews, shelf warmup) starts only while the user is idle
    activity: Arc<crate::user_activity::UserActivity>,
    #[cfg(not(target_arch = "wasm32"))]
    shelf_warmup: ShelfPipelineWarmup,
    /// The brush kernels last prepared, each with whether a shown view uses it
    #[cfg(not(target_arch = "wasm32"))]
    warmed_brush: Vec<(BrushPipelineKey, bool)>,
    /// The views shown: their brush kernels compile ahead of a hidden view's
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) view_layout: crate::state::ViewLayout,
    gpu_composite_enabled: bool,
    /// Why the adapter never composites on the GPU (None: it may), shown as the status reason
    composite_refusal: Option<&'static str>,
    /// A hardware adapter (not a software rasterizer): it draws the aux views even where the
    /// layer compositor is refused (GL, Direct3D 12 with FXC)
    real_gpu: bool,
    #[cfg(not(target_arch = "wasm32"))]
    brush_device: Option<Arc<dyn brush_device::BrushDevice>>,
    #[cfg(not(target_arch = "wasm32"))]
    depth_device: Option<Arc<dyn texturecraft_engine::depth_device::DepthDevice>>,
    /// Composites the shelf and orb material previews
    #[cfg(not(target_arch = "wasm32"))]
    composite_device: Option<Arc<dyn texturecraft_engine::composite_device::CompositeDevice>>,
    #[cfg(not(target_arch = "wasm32"))]
    flatten_device: Option<Arc<dyn texturecraft_engine::flatten_device::FlattenDevice>>,
    pub(crate) prefer_gpu_layers: bool,
    /// The device's largest texture side, which can halve a set's display beyond `shift`
    max_texture_side: u32,
    /// Megabytes of the GPU memory budget setting (0: automatic)
    pub(crate) memory_budget_mb: u32,
    /// The setting as the preview renderer ([`PreviewCompositeDevice`]) applies it to its own
    /// cached inputs
    preview_memory_budget_mb: Arc<AtomicU32>,
    pub(crate) material_start_preview: bool,
    compositors: Vec<SetCompositor>,
    #[cfg(not(target_arch = "wasm32"))]
    material_warmup: MaterialWarmup,
    #[cfg(not(target_arch = "wasm32"))]
    diagnostics: Option<Arc<Mutex<diagnostics::Diagnostics>>>,
    underlay_budget: u64,
    mask_preview: Option<MaskPreview>,
    quick_mask_failed: Arc<AtomicBool>,
    gpu_composite_in_flight: Arc<AtomicUsize>,
    cpu_composite_started: Option<f64>,
    cpu_padding_pending: bool,
    /// A set the GPU composites waits for its padding map to continue across UV seams
    seam_padding_pending: bool,
    bake_scene: BakeSceneLink,
}

/// Compositing time per frame: a full recomposite of a large texture set spreads over frames.
const COMPOSITE_BUDGET_MS: f64 = 30.0;
/// The most a frame spends on the scene (with the work already done this frame, such as a
/// stroke's commit): compositing and display conversion leave the rest for the next frames, so
/// a large (8K) texture set never stalls one frame.
const FRAME_BUDGET_MS: f64 = 35.0;
/// Each frame still makes this much progress.
const MIN_SLICE_MS: f64 = 4.0;
/// Display tiles converted between budget checks.
const UPLOAD_CHUNK: usize = 64;
/// Limit host-visible texture writes between viewport submissions on a fast CPU.
const UPLOAD_FRAME_BYTES: usize = 16 << 20;

#[cfg(not(target_arch = "wasm32"))]
mod overview_job;
#[cfg(not(target_arch = "wasm32"))]
use overview_job::OverviewJob;

/// Estimated GPU upload cost of one display tile (write_texture of one 64×64 tile of one
/// display kind, measured at ~5.5 µs on a desktop GPU), counted against the frame budget.
const UPLOAD_MS_PER_TILE: f64 = 0.006;

/// Environment variable that lets the GPU compositor run on Direct3D 12 with the default (FXC)
/// compiler, to test that path.
const DX12_OVERRIDE_ENV: &str = "TEXTURECRAFT_GPU_COMPOSITE_DX12";

/// wgpu's variable that picks the Direct3D 12 shader compiler.
const DX12_COMPILER_ENV: &str = "WGPU_DX12_COMPILER";

/// Whether Direct3D 12 may run the GPU compositor: the override variable is `1`, or `WGPU_DX12_COMPILER`
/// selects DXC (case-insensitive, like wgpu reads it), which compiles the compositor shader far faster than FXC.
fn dx12_composite_allowed(override_value: Option<&str>, compiler: Option<&str>) -> bool {
    override_value == Some("1") || compiler.is_some_and(|name| matches!(name.to_lowercase().as_str(), "dxc" | "dynamicdxc" | "staticdxc"))
}

/// Why the GPU compositor stays off on an adapter (None: it may run). Software and GL adapters
/// always use the CPU path. Direct3D 12 does too unless `dx12_override`: its FXC compile of the
/// compositor shader took minutes (about 320 s for the sample project's first material, where the
/// CPU compositor needs about 10 s), so the GPU path stays off there unless asked for.
fn gpu_composite_refusal(backend: wgpu::Backend, device_type: wgpu::DeviceType, dx12_override: bool) -> Option<&'static str> {
    if device_type == wgpu::DeviceType::Cpu || backend == wgpu::Backend::Gl {
        Some(n_("Software and GL adapters composite layers on the CPU."))
    } else if backend == wgpu::Backend::Dx12 && !dx12_override {
        Some(n_(
            "Direct3D 12 with the default shader compiler compiles the compositor shader too slowly, so layers composite on the CPU. Set WGPU_DX12_COMPILER=Dxc or TEXTURECRAFT_GPU_COMPOSITE_DX12=1 to use the GPU anyway.",
        ))
    } else {
        None
    }
}

/// What the viewport device runs when it is lost. Every later GPU call fails: keep the reason for
/// the crash report, and on a driver reset raise `device_lost` and wake the window, so its next
/// frame saves the project and restarts (`gpu_reset`) before anything draws
pub(crate) fn device_lost_callback(device_lost: Arc<AtomicBool>, wake: egui::Context) -> impl Fn(wgpu::DeviceLostReason, String) + Send + 'static {
    move |reason, message| {
        log::error!("GPU device lost ({reason:?}): {message}");
        crate::gpu_incident::record_lost(reason, &message);
        if crate::gpu_incident::is_reset(reason) {
            device_lost.store(true, Ordering::Release);
            wake.request_repaint();
        }
    }
}

/// `jobs`: the app's job handle, on which bake mode's visualization works out the high poly's reach. `activity`: preview work (overviews, shelf warmup, the preview device) starts only while it is clear
pub(crate) fn init(
    rs: &egui_wgpu::RenderState,
    ctx: &egui::Context,
    jobs: &AppJobs,
    activity: Arc<crate::user_activity::UserActivity>,
    device_lost: Arc<AtomicBool>,
) -> Result<GpuLink, String> {
    // Named in a crash report whether or not the renderer below starts
    let info = rs.adapter.get_info();
    crate::gpu_incident::record_adapter(&info);

    // Only devices that can register a pipeline cache need the shared wgpu resource namespace
    #[cfg(not(target_arch = "wasm32"))]
    if rs.device.features().contains(wgpu::Features::PIPELINE_CACHE) && !texturecraft_render::headless::use_window_instance(&rs.instance) {
        return Err(crate::i18n::tr("The viewport and background GPU devices belong to different graphics instances.").into());
    }

    let reset = Arc::new(AtomicBool::new(false));
    let recreated = Arc::new(Mutex::new(BTreeMap::new()));
    let reports = Arc::new(Mutex::new(GpuReports::default()));
    let viewport_cache_bytes = Arc::new(AtomicU64::new(CACHE_NOT_SAMPLED));

    // Report uncaptured wgpu errors to preserve the session when texture allocation or the driver fails
    let (sink, wake) = (reports.clone(), ctx.clone());
    rs.device.on_uncaptured_error(Arc::new(move |e: wgpu::Error| {
        log::error!("GPU error: {e}");
        let mut r = sink.lock().unwrap_or_else(PoisonError::into_inner);
        let text = e.to_string();
        crate::gpu_incident::record_error(&text);
        if r.errors.len() < MAX_GPU_ERRORS && !r.errors.contains(&text) {
            r.errors.push(text);
        }

        // The UI may be idle: draw a frame to show it
        wake.request_repaint();
    }));

    rs.device.set_device_lost_callback(device_lost_callback(device_lost, ctx.clone()));

    #[cfg(not(target_arch = "wasm32"))]
    let mut renderer = Renderer::try_new_for_viewport(&rs.device, &rs.queue, rs.target_format)?;
    #[cfg(target_arch = "wasm32")]
    let mut renderer = Renderer::new(&rs.device, &rs.queue, rs.target_format);
    let preview_memory_budget_mb = Arc::new(AtomicU32::new(0));

    // New composite pipelines compile on worker threads; the viewport keeps its last result
    renderer.set_asynchronous_compile(!cfg!(test));
    let compiles = renderer.pipeline_compiles();
    #[cfg(not(target_arch = "wasm32"))]
    compiles.on_cache_size_changed({
        let ctx = ctx.clone();
        move || ctx.request_repaint_of(egui::ViewportId::ROOT)
    });
    #[cfg(not(target_arch = "wasm32"))]
    let previews = texturecraft_render::gpu_preview::PreviewCompositor::for_viewport(&renderer);
    #[cfg(not(target_arch = "wasm32"))]
    let diagnostics = texturecraft_engine::log::gpu_diagnostics_enabled().then(Arc::default);
    rs.renderer.write().callback_resources.insert(GpuState {
        renderer,
        #[cfg(not(target_arch = "wasm32"))]
        environment_job: Default::default(),
        recreated: recreated.clone(),
        reports: reports.clone(),
        viewport_cache_bytes: viewport_cache_bytes.clone(),
        next_cache_sample_seconds: 0.0,
        ctx: ctx.clone(),
        #[cfg(not(target_arch = "wasm32"))]
        diagnostics: diagnostics.clone(),
    });
    let dx12_override = dx12_composite_allowed(std::env::var(DX12_OVERRIDE_ENV).ok().as_deref(), std::env::var(DX12_COMPILER_ENV).ok().as_deref());
    let composite_refusal = gpu_composite_refusal(info.backend, info.device_type, dx12_override);
    if let Some(reason) = composite_refusal {
        log::info!("GPU compositing is off on {} ({:?}): {reason}", info.name, info.backend);
    }

    Ok(GpuLink {
        #[cfg(test)]
        composite_clock: crate::now_ms,
        reset,
        recreated,
        reports,
        viewport_cache_bytes,
        lost: Arc::new(AtomicBool::new(false)),
        dropped: Arc::new(DroppedSyncs::waking(ctx.clone())),
        mesh_id: 0,
        sets: Vec::new(),
        shift: 0,
        env: Default::default(),
        aux: BTreeMap::new(),
        aux_failed: Arc::default(),
        aux_retried: BTreeMap::new(),
        aux_given_up: BTreeMap::new(),
        aux_image: None,
        aux_id_mask: None,
        sent: HashMap::new(),
        adapter: format!("{} ({:?})", info.name, info.backend),
        compiles,
        composite_total: 0,
        upload_cursor: None,
        pending_overviews: BTreeSet::new(),
        deferred_overview: None,
        late_overviews: BTreeSet::new(),
        active_overviews: BTreeSet::new(),
        #[cfg(target_arch = "wasm32")]
        webgl: info.backend == wgpu::Backend::Gl,
        #[cfg(target_arch = "wasm32")]
        last_overview_frame_ms: None,
        #[cfg(not(target_arch = "wasm32"))]
        overview_job: None,
        #[cfg(not(target_arch = "wasm32"))]
        shelf_start: Some(ctx.clone()),
        activity: activity.clone(),
        #[cfg(not(target_arch = "wasm32"))]
        shelf_warmup: ShelfPipelineWarmup::default(),
        #[cfg(not(target_arch = "wasm32"))]
        warmed_brush: Vec::new(),
        #[cfg(not(target_arch = "wasm32"))]
        view_layout: Default::default(),
        gpu_composite_enabled: !cfg!(target_arch = "wasm32")
            && composite_refusal.is_none()
            && std::env::var("TEXTURECRAFT_GPU_COMPOSITE").as_deref() != Ok("0"),
        composite_refusal,
        real_gpu: !cfg!(target_arch = "wasm32") && info.device_type != wgpu::DeviceType::Cpu,
        #[cfg(not(target_arch = "wasm32"))]
        brush_device: Some(Arc::new(ViewportBrushDevice(rs.clone()))),
        #[cfg(not(target_arch = "wasm32"))]
        depth_device: Some(Arc::new(ViewportDepthDevice { render_state: rs.clone(), passes: Default::default() })),
        #[cfg(not(target_arch = "wasm32"))]
        composite_device: Some(Arc::new(PreviewCompositeDevice::new(rs.clone(), preview_memory_budget_mb.clone(), previews, activity))),
        #[cfg(not(target_arch = "wasm32"))]
        flatten_device: Some(Arc::new(ViewportFlattenDevice(rs.clone()))),
        prefer_gpu_layers: true,
        max_texture_side: rs.device.limits().max_texture_dimension_2d,
        memory_budget_mb: 0,
        preview_memory_budget_mb,
        material_start_preview: true,
        compositors: Vec::new(),
        #[cfg(not(target_arch = "wasm32"))]
        material_warmup: MaterialWarmup::default(),
        #[cfg(not(target_arch = "wasm32"))]
        diagnostics,
        underlay_budget: CompositeProgram::material_underlay_limit(&rs.device.limits()),
        mask_preview: None,
        quick_mask_failed: Arc::default(),
        gpu_composite_in_flight: Arc::default(),
        cpu_composite_started: None,
        cpu_padding_pending: false,
        seam_padding_pending: false,
        bake_scene: BakeSceneLink::new(jobs),
    })
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for GpuLink {
    fn drop(&mut self) {
        // A viewport can also close without the desktop exit callback
        self.compiles.shutdown_workers();
    }
}

impl GpuLink {
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn supports_gpu_resize(&self) -> bool {
        self.gpu_composite_enabled
    }

    /// Whether the GPU draws the mesh-map, image and ID-mask views from their sources: on a
    /// hardware adapter unless the user chose CPU compositing (then the CPU resamples them)
    fn gpu_aux_views(&self) -> bool {
        self.prefer_gpu_layers && self.real_gpu
    }

    /// How many times the renderer halves a set of `size` texels for display
    fn set_shift(&self, size: (u32, u32)) -> u32 {
        self.effective_material_shift(size, self.shift)
    }

    pub(crate) fn effective_material_shift(&self, size: (u32, u32), shift: u32) -> u32 {
        texturecraft_render::set_shift(size, shift, self.max_texture_side)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn wants_material_priority(&self, session: &Session) -> bool {
        if !self.prefer_gpu_layers || !self.gpu_composite_enabled || session.stroke_active() || session.solo.is_some() {
            return false;
        }

        let project = &session.doc.project;
        let ts = session.ts();
        let Some(layer) = session.selected_layer() else { return false };
        let identity = self.compositors.get(ts).and_then(SetCompositor::gpu_below).filter(|(selected, _)| *selected == layer).map(|(_, token)| token);
        if identity.is_none() && set_compositor::LowerBoundary::for_layer(project, ts, layer).is_none() {
            return false;
        }

        self.material_warmup.wants_priority(identity, self.memory_budget_mb)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn material_cache_poll_after(&self) -> Option<std::time::Duration> {
        self.material_warmup.poll_after()
    }

    /// The device rasterizing the paint camera's depth: the GPU unless compositing is off or the
    /// adapter composites on the CPU
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn depth_device(&self) -> Option<Arc<dyn texturecraft_engine::depth_device::DepthDevice>> {
        self.depth_device.clone().filter(|_| self.gpu_composite_enabled && self.prefer_gpu_layers)
    }

    /// Whether the material overview of `ts` is still being made on a worker thread (its tiles
    /// wait for it)
    #[cfg(not(target_arch = "wasm32"))]
    fn overview_pending_for(&self, ts: usize) -> bool {
        self.overview_job.as_ref().is_some_and(|job| job.ts == ts)
    }

    #[cfg(target_arch = "wasm32")]
    fn overview_pending_for(&self, _ts: usize) -> bool {
        false
    }

    /// The device compositing the shelf and orb material previews: the GPU unless compositing is
    /// off or the adapter composites on the CPU
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn composite_device(&self) -> Option<Arc<dyn texturecraft_engine::composite_device::CompositeDevice>> {
        self.composite_device.clone().filter(|_| self.gpu_composite_enabled && self.prefer_gpu_layers)
    }

    /// The GPU brush for repainting recorded strokes on a resize: any view, while layers composite on the GPU
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn resize_brush_device(&self) -> Option<Arc<dyn brush_device::BrushDevice>> {
        if !self.gpu_composite_enabled || !self.prefer_gpu_layers {
            return None;
        }

        self.brush_device.clone()
    }

    /// The device that flattens layers while the GPU composites them
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn flatten_device(&self) -> Option<Arc<dyn texturecraft_engine::flatten_device::FlattenDevice>> {
        self.flatten_device.clone().filter(|_| self.gpu_composite_enabled)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn brush_device(&self, session: &Session) -> Option<brush_device::BrushBackend> {
        let ts = session.ts();
        if !self.gpu_composite_enabled || !self.prefer_gpu_layers {
            return None;
        }

        let cache = session.caches.get(ts)?;
        let backend = || Some(brush_device::BrushBackend { device: self.brush_device.clone()?, surface: Arc::downgrade(&cache.gbuf) });
        if session.quick_mask.editing {
            return (!self.quick_mask_failed.load(Ordering::Acquire)).then(backend).flatten();
        }

        let state = match session.view {
            ViewMode::Mask(layer) => {
                let preview = self.mask_preview.as_ref().filter(|preview| preview.ts == ts && preview.layer == layer)?;
                let project = &session.doc.project;
                let owner = project.mask_owner(layer);
                let mask_selected = match session.target {
                    StackTarget::Mask => session.selected_layer().is_some_and(|selected| project.mask_owner(selected) == owner),
                    StackTarget::Effect(effect) => {
                        project.layers.get(&owner).and_then(|layer| layer.mask.as_ref()).is_some_and(|mask| mask.effects.iter().any(|entry| entry.id == effect))
                    }
                    StackTarget::Content => false,
                };
                if !mask_selected {
                    return None;
                }

                &preview.compositor
            }
            _ => self.compositors.get(ts)?,
        };
        let key = CompositeKey { mesh: session.mesh_id, revision: cache.material_revision, size: cache.size, shift: self.shift };
        if !state.uses_gpu()
            || state.current != Some(key)
            || state.underlay.as_ref().is_some_and(|underlay| {
                !underlay.matches_selection(session, session.selected_layer())
                    || !underlay.matches_environment(session)
                    || !state.underlay_drawn.as_ref().is_some_and(|drawn| drawn.load(Ordering::Acquire))
            })
        {
            return None;
        }

        backend()
    }

    /// What the GPU side reported since the last call (see [`GpuReports`]).
    pub fn take_reports(&self) -> GpuReports {
        std::mem::take(&mut *self.reports.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Last reported size of the viewport compositor's tracked inputs.
    pub(crate) fn viewport_cache_bytes(&self) -> Option<u64> {
        let bytes = self.viewport_cache_bytes.load(Ordering::Relaxed);
        (bytes != CACHE_NOT_SAMPLED).then_some(bytes)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn record_diagnostics(&mut self, session: &mut Session, ctx: &egui::Context, wake: ViewportWake, sync_cpu_ms: f64) {
        let Some(diagnostics) = &self.diagnostics else { return };
        let line = diagnostics.lock().unwrap_or_else(PoisonError::into_inner).record_frame(session, &mut self.material_warmup, wake, sync_cpu_ms);
        if let Some(mut line) = line {
            use std::fmt::Write as _;
            let causes = ctx.repaint_causes();
            line.push_str(" prev_repaint_sites=");
            for cause in causes.iter().take(8) {
                let file = cause.file.rsplit(['/', '\\']).next().unwrap_or(cause.file);
                let _ = write!(line, "{file}:{},", cause.line);
            }
            session.log.performance(line);
        }
    }

    fn cpu_sets<'a>(&'a self, session: &'a Session) -> impl Iterator<Item = &'a texturecraft_engine::session::SetCache> {
        let gpu_mask = self.mask_preview.as_ref().is_some_and(|preview| preview.compositor.uses_gpu());
        session.caches.iter().enumerate().filter_map(move |(ts, cache)| {
            let gpu_current = self.prefer_gpu_layers
                && self.compositors.get(ts).is_some_and(|state| {
                    state.uses_gpu() && state.current.is_some_and(|key| key.mesh == session.mesh_id && key.revision == cache.material_revision)
                });
            (!gpu_mask && !gpu_current).then_some(cache)
        })
    }

    /// CPU display work can stay deferred while the current detail textures are GPU-resident.
    pub(crate) fn display_pending(&self, session: &Session) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        if self.compositors.iter().any(|state| state.underlay.as_ref().is_some_and(underlay::Underlay::pending)) {
            return true;
        }

        self.cpu_sets(session).any(|cache| !cache.dirty.is_empty() || !cache.settle.is_empty() || !cache.upload.is_empty())
    }

    pub(crate) fn gpu_composite_pending(&self) -> bool {
        self.gpu_composite_in_flight.load(Ordering::Acquire) > 0
    }

    pub(crate) fn cpu_padding_pending(&self) -> bool {
        self.cpu_padding_pending || self.seam_padding_pending
    }

    /// Whether a set the GPU composites waits for its padding map across UV seams: the worker
    /// does not wake the window when it finishes, so the viewport polls meanwhile
    pub(crate) fn seam_padding_pending(&self) -> bool {
        self.seam_padding_pending
    }

    pub(crate) fn compositor_status(&self) -> (&'static str, &'static str) {
        if let Some(preview) = &self.mask_preview {
            let compositor = &preview.compositor;
            if compositor.uses_gpu() {
                return (n_("Mask: GPU"), n_("The graphics card composes the displayed mask."));
            }

            let reason = if compositor.failed.load(Ordering::Acquire) { GPU_COMPOSITE_REFUSED } else { compositor.reason };
            return (n_("Mask: CPU"), reason);
        }

        let cpu = self.compositors.iter().find(|set| !set.uses_gpu());
        let uses_gpu = self.compositors.iter().any(|set| set.uses_gpu() && !set.neutral);
        let reason =
            cpu.map_or(n_("Waiting for the first material update"), |set| if set.failed.load(Ordering::Acquire) { GPU_COMPOSITE_REFUSED } else { set.reason });
        match (uses_gpu, cpu) {
            (true, None) if self.compositors.iter().any(SetCompositor::uses_underlay) => {
                (n_("Layers: GPU + CPU"), n_("The GPU composites over cached material from the CPU."))
            }
            (true, None) => (n_("Layers: GPU"), n_("The graphics card composes the material.")),
            (true, Some(_)) => (n_("Layers: GPU + CPU"), reason),
            (false, None) if !self.compositors.is_empty() => (n_("Layers: idle"), n_("No layers need compositing.")),
            (false, _) => (n_("Layers: CPU"), reason),
        }
    }

    fn gpu_composite_reason(&self, interactive: bool) -> &'static str {
        if !self.prefer_gpu_layers {
            n_("CPU is selected for layer compositing in Settings.")
        } else if !self.gpu_composite_enabled {
            self.composite_refusal.unwrap_or(n_("GPU compositing is unavailable on this device."))
        } else if interactive {
            n_("The active view composites no layers.")
        } else {
            ""
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn plan_pipeline_warmup(&mut self, session: &Session, out: &mut SceneSync) {
        use crate::state::ViewLayout;
        use texturecraft_engine::Tool;

        // The submitted mask or solo view selects the specialization for its own texture set
        let ts = session.ts();
        if let Some(index) = out.composites.iter().position(|submission| submission.program.is_mask_preview() || submission.ts == ts) {
            out.composites[..=index].rotate_right(1);
            out.prewarm_first = !out.composites[0].program.is_neutral();
        }
        let tool = session.tool.tool;
        if matches!(tool, Tool::Paint | Tool::Eraser | Tool::Projection | Tool::Path | Tool::Clone | Tool::Smudge)
            && let Some(cache) = session.caches.get(ts)
        {
            let brush = &session.tool.brush;
            let image = brush.alpha_image.as_ref().is_some_and(|name| session.images.contains_key(name));
            let editing_mask = session.quick_mask.editing;

            // Only a projection keeps its stencil in the 2D view, so other strokes there sample UV coverage alone
            let uv_stencil =
                tool == Tool::Projection && !editing_mask && session.tool.stencil.as_ref().is_some_and(|stencil| session.images.contains_key(&stencil.image));
            let shown = match self.view_layout {
                ViewLayout::Only3D => (true, false),
                ViewLayout::Only2D => (false, true),
                ViewLayout::Split => (true, true),
            };
            let keys = BrushPipelineKey::for_views(brush, image, cache.gbuf.shared_surfaces, tool == Tool::Smudge && !editing_mask, uv_stencil, shown);
            if self.warmed_brush != keys && self.brush_device(session).is_some() {
                out.prewarm_brush = keys.clone();
                self.warmed_brush = keys;
            }
        }

        // The shelf's speculative warmup starts and compiles only while the user is idle
        if self.activity.is_active() {
            return;
        }

        if let Some(ctx) = self.shelf_start.take() {
            self.shelf_warmup = ShelfPipelineWarmup::start(&ctx);
        }
        out.prewarm_shelf = self.shelf_warmup.programs();
    }

    fn plan_gpu_composites(&mut self, session: &mut Session, shift: u32, interactive: bool, gpu_quick_mask: bool, out: &mut SceneSync, started: f64) {
        let availability = CompositeAvailability {
            reason: self.gpu_composite_reason(interactive),
            temporarily_hidden: interactive && self.gpu_composite_enabled && self.prefer_gpu_layers,
        };
        let mut submitted_stroke = false;
        let mut cpu_changed = false;
        #[cfg(not(target_arch = "wasm32"))]
        let overview_device = self.composite_device().is_some();
        #[cfg(target_arch = "wasm32")]
        let overview_device = false;
        #[cfg(not(target_arch = "wasm32"))]
        let mut padding_building = texturecraft_engine::session::DisplayPadding::any_building();
        for (ts, state) in self.compositors.iter_mut().enumerate() {
            let release = state.stroke.is_some() && !session.stroke_active();

            // Padding across seams waits for the dense map on a worker while the display pads from island edges
            #[cfg(not(target_arch = "wasm32"))]
            let waits_for_seams = availability.reason.is_empty()
                && session.caches.get(ts).is_some_and(|cache| {
                    cache.dilation.needs_seam_padding() && cache.dilation.seam_crossings().is_none() && cache.dilation.worker_error().is_none()
                });

            // A failed padding map leaves the set unpadded on the GPU as on the CPU: say why once
            #[cfg(not(target_arch = "wasm32"))]
            match session.caches.get(ts).and_then(|cache| cache.dilation.worker_error()) {
                Some(reason) if !std::mem::replace(&mut state.logged_padding_failure, true) => session.log.warn("viewport", reason.to_owned()),
                Some(_) => {}

                // A rebuilt map can fail again and is logged again
                None => state.logged_padding_failure = false,
            }
            let reason = match state.plan(session, ts, shift, availability, None, self.underlay_budget) {
                Ok(program) => {
                    // Only a set the GPU draws starts its map here, and one map builds at a time with the CPU loop below
                    #[cfg(not(target_arch = "wasm32"))]
                    if waits_for_seams {
                        self.seam_padding_pending = true;
                        if !padding_building && let Some(cache) = session.caches.get_mut(ts) {
                            cache.dilation.prepare_on_worker();
                            padding_building = true;
                        }
                    }
                    if release && texturecraft_engine::log::gpu_diagnostics_enabled() {
                        session.log.performance(format!(
                            "GPU trace released display: set={ts} redraw={} bounds={:?}",
                            program.is_some(),
                            program.as_ref().and_then(|p| p.region()).map(|r| r.bounds())
                        ));
                    }

                    // Ignore an overview arriving after the first accepted full composite
                    let first_composite = overview_device && program.as_ref().is_some_and(|program| !program.is_neutral());
                    if let Some(program) = program {
                        out.composites.push(state.submission(ts, program));
                        submitted_stroke |= session.pending_display_stroke(ts).is_some();
                        self.sent.entry(ts).or_default().extend(DisplayKind::ALL);
                    }
                    if !first_composite {
                        self.pending_overviews.remove(&ts);
                        self.deferred_overview.take_if(|deferred| *deferred == ts);
                        self.late_overviews.remove(&ts);
                        #[cfg(not(target_arch = "wasm32"))]
                        if self.overview_job.as_ref().is_some_and(|job| job.ts == ts) {
                            self.overview_job = None;
                        }
                    }
                    self.active_overviews.remove(&ts);
                    ""
                }
                Err(reason) => {
                    // A set the device stroke feeds shows it on the CPU only from the stroke's alpha, unless it is rejected for its material or coverage
                    let structural = reason == NO_COVERED_TEXELS || state.rejected.is_some_and(|(_, rejected)| rejected == reason);
                    let feeds = session.stroke_texture_set() == Some(ts) || (session.pending_display_stroke(ts).is_some() && !structural);
                    if feeds && !(gpu_quick_mask && session.quick_mask_stroke(ts).is_some()) {
                        session.materialize_device_stroke(Some(reason));
                    }
                    state.stroke = None;
                    if state.current.take().is_some() {
                        session.caches[ts].queue_ready_uploads();
                    }
                    reason
                }
            };
            state.reason = reason;
            let (backend, detail) = if !reason.is_empty() {
                ("CPU", reason)
            } else if state.uses_underlay() {
                ("GPU + CPU", "layer compositor with a cached CPU material")
            } else if state.neutral {
                ("idle", "no layers need compositing")
            } else {
                ("GPU", "layer compositor")
            };
            if state.logged_status != Some((backend, detail)) {
                state.logged_status = Some((backend, detail));
                out.compositor_changed = true;
                let (w, h) = session.caches[ts].size;
                session.log.performance(format!("Layers: {backend} for texture set {} at {w}×{h}: {detail}", ts + 1));
                cpu_changed |= !reason.is_empty();
            }
        }
        if submitted_stroke {
            session.clear_display_stroke_tiles();
        }
        if cpu_changed && !cfg!(target_arch = "wasm32") {
            self.cpu_composite_started = Some(started);
        }
    }

    fn plan_gpu_mask(&mut self, session: &mut Session, aux_map: Option<AuxView>, shift: u32, baking: bool, out: &mut SceneSync) -> bool {
        let Some(AuxView::Mask(layer)) = aux_map else {
            out.compositor_changed |= self.mask_preview.take().is_some();
            return false;
        };

        let Some((ts, _, _)) = session.doc.project.locate(layer) else {
            self.mask_preview = None;
            return false;
        };

        if self.mask_preview.as_ref().is_none_or(|preview| preview.ts != ts || preview.layer != layer) {
            self.mask_preview = Some(MaskPreview { ts, layer, compositor: SetCompositor::default() });
            out.compositor_changed = true;
        }
        let global_reason = self.gpu_composite_reason(baking);
        let Some(preview) = self.mask_preview.as_mut() else { return false };
        let state = &mut preview.compositor;
        let reason = match state.plan(session, ts, shift, CompositeAvailability { reason: global_reason, temporarily_hidden: false }, Some(layer), 0) {
            Ok(program) => {
                if let Some(program) = program {
                    out.composites.push(state.submission(ts, program));
                    if session.stroke_mask_owner() == Some(session.doc.project.mask_owner(layer)) {
                        session.clear_display_stroke_tiles();
                    }

                    // Aux now holds GPU pixels instead of the prior CPU upload
                    self.aux.remove(&ts);
                }

                // Reopening a view mid-stroke needs the full coverage of each dependent set
                for (ts, material) in self.compositors.iter_mut().enumerate() {
                    #[cfg(not(target_arch = "wasm32"))]
                    if material.underlay.as_ref().is_some_and(underlay::Underlay::pending) {
                        material.underlay = None;
                    }

                    if material.stroke.is_some() || session.stroke_texture_set() == Some(ts) || session.pending_display_stroke(ts).is_some() {
                        if material.current.take().is_some() {
                            session.caches[ts].queue_ready_uploads();
                        }
                        material.stroke = None;
                    }
                }
                ""
            }
            Err(reason) => {
                state.current = None;
                state.stroke = None;
                reason
            }
        };
        state.reason = reason;
        let backend = if reason.is_empty() { ("GPU", "mask compositor") } else { ("CPU", reason) };
        if state.logged_status != Some(backend) {
            state.logged_status = Some(backend);
            out.compositor_changed = true;
            let (backend, detail) = backend;
            if let Some(cache) = session.caches.get(ts) {
                let (w, h) = cache.size;
                session.log.performance(format!("Mask: {backend} for texture set {} at {w}×{h}: {detail}", ts + 1));
            }
        }
        reason.is_empty()
    }

    /// Compositing progress (0..1) while CPU tiles wait to be composited.
    pub fn composite_progress(&self, session: &Session) -> Option<f32> {
        let pending = self.cpu_sets(session).map(|cache| cache.dirty.len() + cache.settle.len()).sum::<usize>();
        (pending > 0 && self.composite_total > 0).then(|| (1.0 - pending as f32 / self.composite_total as f32).clamp(0.0, 1.0))
    }

    /// Collect everything the GPU needs this frame, running the compositor first: `bake` is what bake mode's 3D view draws besides the low poly, `spent_ms` the time this frame already took
    pub fn sync(&mut self, session: &mut Session, aux_map: Option<AuxView>, bake: Option<BakeVisualization>, shift: u32, spent_ms: f64) -> SceneSync {
        let mut scene = self.sync_view(session, aux_map, bake, shift, spent_ms, None);

        // Public callers receive owned pixels for each CPU mask
        for (set, extent) in scene.blank_masks.drain(..) {
            let pixels = MASK_VIEW_BLANK.repeat(extent.0 as usize * extent.1 as usize);
            scene.aux.push((set, extent, pixels));
        }

        scene
    }

    pub(crate) fn sync_view(
        &mut self,
        session: &mut Session,
        aux_map: Option<AuxView>,
        bake: Option<BakeVisualization>,
        shift: u32,
        spent_ms: f64,
        visible_uv: Option<[Vec2; 2]>,
    ) -> SceneSync {
        self.sync_view_with_material_priority(session, aux_map, bake, shift, spent_ms, (visible_uv, &MaterialPriority::default()))
    }

    pub(crate) fn sync_view_with_material_priority(
        &mut self,
        session: &mut Session,
        aux_map: Option<AuxView>,
        bake: Option<BakeVisualization>,
        shift: u32,
        spent_ms: f64,
        view_demand: (Option<[Vec2; 2]>, &MaterialPriority),
    ) -> SceneSync {
        let (visible_uv, material_priority) = view_demand;
        #[cfg(target_arch = "wasm32")]
        let _ = material_priority;
        let start_ms = crate::now_ms();
        let mut queued = 0usize;
        let mut queued_bytes = 0usize;
        let time_left_ms = |queued: usize| FRAME_BUDGET_MS - spent_ms - (crate::now_ms() - start_ms) - queued as f64 * UPLOAD_MS_PER_TILE;
        let demand = session.tile_demand(visible_uv);

        let mut out = SceneSync {
            mesh_id: session.mesh_id,
            tile_shift: shift.min(texturecraft_engine::texel::TILE.ilog2()),
            memory_budget: texturecraft_render::gpu_memory::GpuMemoryBudget::from_megabytes(self.memory_budget_mb),
            ..Default::default()
        };
        self.preview_memory_budget_mb.store(self.memory_budget_mb, Ordering::Relaxed);
        if self.lost.swap(false, Ordering::AcqRel) {
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.shelf_warmup.reset();
                self.warmed_brush.clear();
            }
            if texturecraft_engine::log::gpu_diagnostics_enabled() {
                session.log.performance("GPU trace viewport: resending a dropped scene update");
            }
            self.mesh_id = 0;
            self.sets.clear();
            self.env = Default::default();
            self.bake_scene.resend();
            self.reset.store(true, Ordering::Release);
        }

        if self.mesh_id != session.mesh_id {
            out.mesh = Some((session.mesh.clone(), session.mesh_id));
            out.uv_vertices = session.uv_view_vertices();
            self.mesh_id = session.mesh_id;
            self.aux.clear();
            self.aux_retried.clear();
            self.aux_id_mask = None;
        }

        let sets: Vec<SetLayout> = session.doc.project.texture_sets.iter().map(|texture_set| (texture_set.size(), texture_set.material)).collect();
        let resend = self.reset.swap(false, Ordering::AcqRel);
        if resend || sets != self.sets || shift != self.shift || out.mesh.is_some() {
            out.keep_material_on_resize = !cfg!(target_arch = "wasm32")
                && !resend
                && out.mesh.is_none()
                && self.shift == shift
                && self.sets.len() == sets.len()
                && self.mask_preview.is_none();
            self.compositors.resize_with(sets.len(), SetCompositor::default);
            self.pending_overviews.retain(|&ts| ts < sets.len());
            self.deferred_overview.take_if(|deferred| *deferred >= sets.len());
            self.late_overviews.retain(|&set| set < sets.len());
            for (ts, layout) in sets.iter().enumerate() {
                if resend || out.mesh.is_some() || self.shift != shift || self.sets.get(ts) != Some(layout) {
                    self.compositors[ts].reset_display();
                    let Some(cache) = session.caches.get_mut(ts) else { continue };

                    // Replaced textures can receive dirty tiles only after recomposition
                    cache.queue_ready_uploads();
                    self.pending_overviews.remove(&ts);
                    self.deferred_overview.take_if(|deferred| *deferred == ts);
                    self.late_overviews.remove(&ts);
                    #[cfg(not(target_arch = "wasm32"))]
                    if self.overview_job.as_ref().is_some_and(|job| job.ts == ts) {
                        self.overview_job = None;
                    }
                    if self.material_start_preview && cache.dirty.len() >= UPLOAD_CHUNK {
                        self.pending_overviews.insert(ts);
                    }
                }
            }

            // A removed set's overview would hold the one overview slot until it finishes
            #[cfg(not(target_arch = "wasm32"))]
            if self.overview_job.as_ref().is_some_and(|job| job.ts >= sets.len()) {
                self.overview_job = None;
            }

            // Retained GPU sets need their prior kinds to overwrite stale textures
            self.sent.retain(|&texture_set, _| texture_set < sets.len());

            // Recreated sets start with blank aux textures: resend the shown view
            self.aux.clear();
            self.aux_retried.clear();
            self.mask_preview = None;
            self.quick_mask_failed = Arc::default();

            out.sets = Some((sets.clone(), session.mesh.materials.len().max(1), shift));

            self.sets = sets;
            self.shift = shift;
        }

        let display = &session.doc.project.display;
        let image = display.environment_resource().and_then(|name| session.images.get(name));
        if self.env.0 != display.environment || self.env.1.as_ref().map(Weak::as_ptr) != image.map(Arc::as_ptr) {
            self.env = (display.environment.clone(), image.map(Arc::downgrade));
            out.env = Some((display.environment.clone(), image.cloned()));
        }

        for (texture_set, kinds) in std::mem::take(&mut *self.recreated.lock().unwrap_or_else(PoisonError::into_inner)) {
            if texture_set < self.sets.len() {
                self.sent.insert(texture_set, kinds);
            }
        }

        if !self.material_start_preview {
            self.pending_overviews.clear();
            self.deferred_overview = None;
            self.late_overviews.clear();
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.overview_job = None;
            }
            for ts in std::mem::take(&mut self.active_overviews) {
                if let Some(cache) = session.caches.get_mut(ts) {
                    out.cleared_overviews.push(ts);
                    cache.queue_ready_uploads();
                }
            }
        }

        self.cpu_padding_pending = false;
        self.seam_padding_pending = false;
        if aux_map != Some(AuxView::QuickMask) && self.quick_mask_failed.load(Ordering::Acquire) {
            self.quick_mask_failed = Arc::default();
        }
        let gpu_quick_mask = aux_map == Some(AuxView::QuickMask)
            && bake.is_none()
            && !cfg!(target_arch = "wasm32")
            && self.prefer_gpu_layers
            && self.gpu_composite_enabled
            && !self.quick_mask_failed.load(Ordering::Acquire);
        out.release_quick_mask = !gpu_quick_mask;
        let interactive = (aux_map.is_some() && !gpu_quick_mask) || bake.is_some();

        // Release paint tiles once the material or mask view finishes its last stroke redraw
        out.release_paint_tiles = !session.stroke_active();
        let gpu_mask = self.plan_gpu_mask(session, aux_map, shift, bake.is_some(), &mut out);
        if !gpu_mask {
            self.plan_gpu_composites(session, shift, interactive, gpu_quick_mask, &mut out, start_ms);
            let pickup = matches!(session.tool.tool, texturecraft_engine::Tool::Clone | texturecraft_engine::Tool::Smudge);
            out.prewarm_pickup = Some(session.ts()).filter(|&ts| pickup && self.compositors.get(ts).is_some_and(SetCompositor::uses_gpu));
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.prefer_gpu_layers && self.gpu_composite_enabled && self.real_gpu {
            self.plan_pipeline_warmup(session, &mut out);
        }
        if out.composites.iter().any(|submission| !submission.program.is_neutral()) {
            self.gpu_composite_in_flight.fetch_add(1, Ordering::AcqRel);
            out.composite_work = Some(CompositeWork { in_flight: self.gpu_composite_in_flight.clone(), started: out.compositor_changed.then_some(start_ms) });
        }
        let pending = self.cpu_sets(session).map(|cache| cache.dirty.len() + cache.settle.len()).sum::<usize>();
        self.composite_total = if pending == 0 { 0 } else { self.composite_total.max(pending) };
        let uses_cpu = |ts: usize| !gpu_mask && !self.compositors.get(ts).is_some_and(SetCompositor::uses_gpu);

        let count = session.caches.len();
        if !interactive || !self.prefer_gpu_layers {
            out.cpu_texture_sets.extend((0..count).filter(|&ts| uses_cpu(ts)));
        }
        let active = session.ts();
        let padding_pending = BTreeSet::<usize>::new();
        #[cfg(not(target_arch = "wasm32"))]
        let padding_pending = {
            let mut not_ready = padding_pending;

            // Start at most one dense map at a time, with the active material first; one the GPU planning started counts
            let mut building = texturecraft_engine::session::DisplayPadding::any_building();
            let first = active.min(count);
            let (before, from_active) = session.caches.split_at_mut(first);
            let candidates = (first..count)
                .zip(from_active)
                .chain((0..first).zip(before))
                .filter(|(ts, cache)| uses_cpu(*ts) && cache.size.0.max(cache.size.1) > 1024 && (!cache.dirty.is_empty() || !cache.settle.is_empty()));
            for (ts, cache) in candidates {
                if !cache.dilation.is_ready() {
                    if !building {
                        cache.dilation.prepare_on_worker();
                        building = true;
                    }
                    not_ready.insert(ts);
                }
            }
            self.cpu_padding_pending = !not_ready.is_empty();
            not_ready
        };

        // Resume deferred overviews without replacing tiles uploaded during interaction
        if !self.activity.is_active()
            && let Some(ts) = self.deferred_overview.take()
        {
            self.pending_overviews.insert(ts);
        }

        // At most one small full-atlas evaluation per frame, active material first
        let next_overview = if gpu_mask {
            None
        } else if self.pending_overviews.remove(&active) {
            Some(active)
        } else {
            self.pending_overviews.pop_first()
        };

        // Deferring the active overview lets foreground tiles continue uploading
        let next_overview = match next_overview {
            Some(ts) if self.activity.is_active() => {
                if ts != active {
                    self.pending_overviews.insert(ts);
                } else {
                    self.late_overviews.insert(ts);
                    if let Some(previous) = self.deferred_overview.replace(ts).filter(|&previous| previous != ts) {
                        self.pending_overviews.insert(previous);
                    }
                }
                None
            }
            next => next,
        };
        #[cfg(not(target_arch = "wasm32"))]
        let next_overview = {
            if !gpu_mask && let Some((ts, overview)) = OverviewJob::take(&mut self.overview_job, session) {
                self.sent.entry(ts).or_default().extend(overview.maps.iter().map(|(kind, _)| *kind));

                // A GPU set keeps its overview until its full composite arrives
                if !self.compositors.get(ts).is_some_and(SetCompositor::uses_gpu) {
                    self.active_overviews.insert(ts);
                }
                out.overview = Some((ts, overview));
                self.late_overviews.remove(&ts);
                out.late_overview = true;
            }

            // An active brush needs current tiles immediately
            if demand.has_brush() && self.overview_job.as_ref().is_some_and(|job| job.ts == active) {
                self.overview_job = None;
            }

            // Prepare the overview on a worker so shader compilation or CPU fallback keeps the UI responsive
            match (next_overview, self.composite_device()) {
                (Some(ts), _) if out.overview.is_some() => {
                    self.pending_overviews.insert(ts);
                    None
                }
                (Some(ts), Some(device)) if !(ts == active && demand.has_brush()) && !session.caches[ts].dirty.is_empty() => {
                    if self.overview_job.is_some() || out.overview.is_some() {
                        self.pending_overviews.insert(ts);
                    } else if let Some(snapshot) = session.overview_snapshot(ts, 128) {
                        self.overview_job = OverviewJob::start(ts, snapshot, device);
                    }
                    None
                }
                (next, _) => next,
            }
        };
        if let Some(ts) = next_overview
            && !(ts == active && demand.has_brush())
            && !session.caches[ts].dirty.is_empty()
            && let Some(overview) = session.material_overview(ts, 128)
        {
            self.sent.entry(ts).or_default().extend(overview.maps.iter().map(|(kind, _)| *kind));
            self.active_overviews.insert(ts);
            out.late_overview |= self.late_overviews.remove(&ts);
            out.overview = Some((ts, overview));
        }

        // Small uploads repeatedly rebuild mips and redraw the scene on software WebGL
        let finish_overviews = cfg!(target_arch = "wasm32") && !session.stroke_active() && !demand.focused();
        let budget_ms = COMPOSITE_BUDGET_MS.min(time_left_ms(0)).max(MIN_SLICE_MS);
        #[cfg(target_arch = "wasm32")]
        let budget_ms = {
            const MAX_OVERVIEW_SLICE_MS: f64 = 2.0 * FRAME_BUDGET_MS;
            let preparing = finish_overviews && out.mesh.is_none() && !self.active_overviews.is_empty() && pending > 0;
            let previous = std::mem::replace(&mut self.last_overview_frame_ms, preparing.then_some(start_ms));

            // A slow presentation leaves more time between input frames to prepare background detail
            previous.filter(|_| preparing).map_or(budget_ms, |previous| budget_ms.max((start_ms - previous - COMPOSITE_BUDGET_MS).min(MAX_OVERVIEW_SLICE_MS)))
        };
        if pending > 0 && (out.overview.is_none() || demand.has_brush()) {
            #[cfg(test)]
            let clock = self.composite_clock;
            #[cfg(not(test))]
            let clock = crate::now_ms;
            session.update_for_view_where(budget_ms, clock, demand, |ts| uses_cpu(ts) && !padding_pending.contains(&ts));
        }
        let first = self.upload_cursor.take().filter(|&set| set < count && out.mesh.is_none()).unwrap_or(active);
        let rotation = (first..count).chain(0..first.min(count));

        // An overloaded frame shares one upload chunk across all waiting materials
        let boost = uses_cpu(active)
            && (session.stroke_active() || demand.focused())
            && active != first
            && session.caches.get(active).is_some_and(|c| !c.upload.is_empty());
        let mut chunk_size = if boost { UPLOAD_CHUNK / 2 } else { UPLOAD_CHUNK };
        let order = boost.then_some((active, true)).into_iter().chain(rotation.map(|set| (set, false)));
        'uploads: for (texture_set, boosted) in order.filter(|(ts, _)| uses_cpu(*ts)) {
            let cache = &mut session.caches[texture_set];
            if cache.upload.is_empty()
                || self.pending_overviews.contains(&texture_set)
                || self.overview_pending_for(texture_set)
                || (finish_overviews && self.active_overviews.contains(&texture_set) && !cache.dirty.is_empty())
            {
                continue;
            }

            let empty = Default::default();
            let baked = session.doc.baked.get(&texture_set).unwrap_or(&empty);
            let ao_mixing = session.doc.project.texture_sets.get(texture_set).map_or(AoMixing::Multiply, |set| set.ao_mixing);
            let channels: Vec<Channel> = cache.composite.channels.keys().copied().collect();
            let sent = self.sent.entry(texture_set).or_default();
            let kinds: Vec<DisplayKind> =
                DisplayKind::ALL.into_iter().filter(|kind| sent.contains(kind) || kinds_for(&channels).any(|needed| needed == *kind)).collect();
            sent.extend(kinds.iter().copied());

            let side = (texturecraft_engine::texel::TILE >> out.tile_shift) as usize;
            let tile_bytes: usize =
                kinds.iter().map(|kind| (side * kind.bytes_per_texel()).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize) * side).sum();
            while !cache.upload.is_empty() {
                let fitting = UPLOAD_FRAME_BYTES.saturating_sub(queued_bytes) / tile_bytes.max(1);
                if fitting == 0 {
                    self.upload_cursor = Some(texture_set);
                    break 'uploads;
                }

                let chunk = cache.take_upload_batch(chunk_size.min(fitting), if texture_set == active { demand } else { Default::default() });
                queued_bytes += tile_bytes * chunk.len();
                if !kinds.is_empty() {
                    out.released_dabs.extend(cache.released_dab_in(&chunk));
                }
                let composite = &cache.composite;
                let bytes: Vec<_> = chunk
                    .par_iter()
                    .flat_map_iter(|&(x, y)| kinds.iter().map(move |&kind| (kind, x, y)))
                    .map(|(kind, x, y)| (texture_set, kind, x, y, display_tile_bytes(composite, baked, ao_mixing, kind, x, y, out.tile_shift)))
                    .collect();
                queued += bytes.len();
                out.tiles.extend(bytes);
                if boosted {
                    break;
                }

                chunk_size = UPLOAD_CHUNK;
                if time_left_ms(queued) < MIN_SLICE_MS || UPLOAD_FRAME_BYTES.saturating_sub(queued_bytes) < tile_bytes {
                    self.upload_cursor = Some((texture_set + 1) % count);
                    break 'uploads;
                }
            }
        }

        #[cfg(not(target_arch = "wasm32"))]
        {
            let ts = session.ts();
            let paused =
                gpu_mask || interactive || gpu_quick_mask || self.compositors.get(ts).is_some_and(|state| !state.reason.is_empty() || state.uses_underlay());
            let selection = (self.gpu_composite_enabled && self.prefer_gpu_layers && session.solo.is_none())
                .then(|| self.compositors.get(ts).filter(|state| paused || (state.uses_gpu() && state.reason.is_empty())).and_then(SetCompositor::gpu_below))
                .flatten()
                .filter(|(layer, _)| session.selected_layer() == Some(*layer))
                .zip(session.caches.get(ts))
                .map(|((layer, identity), cache)| WarmSelection {
                    ts,
                    layer,
                    identity,
                    shift: self.effective_material_shift(cache.size, shift),
                    memory_budget_mb: self.memory_budget_mb,
                });
            let demand = WarmDemand {
                priority: material_priority,
                visible_uv,
                foreground_idle: out.composites.is_empty()
                    && out.overview.is_none()
                    && queued == 0
                    && !self.display_pending(session)
                    && !self.gpu_composite_pending(),
                frame_has_time: time_left_ms(queued) >= MIN_SLICE_MS,
                paused,
            };
            out.reclaim_warm_storage = demand.foreground_idle && !paused && !session.stroke_active();
            out.warm_material = self.material_warmup.plan(session, selection, demand);
        }
        self.active_overviews.retain(|&ts| session.caches.get(ts).is_some_and(|c| !c.dirty.is_empty() || !c.upload.is_empty()));

        // Keep the overview until a set finishes, unless the user requests a focused tile or another view
        #[cfg(target_arch = "wasm32")]
        {
            out.keep_overview = self.webgl
                && finish_overviews
                && !interactive
                && !self.active_overviews.is_empty()
                && out.tiles.iter().all(|(ts, ..)| self.active_overviews.contains(ts));
        }

        if !gpu_mask
            && !self.display_pending(session)
            && let Some(started) = self.cpu_composite_started.take()
        {
            session.log.performance(format!("CPU layer composition and display tile preparation completed in {:.0} ms", crate::now_ms() - started));
        }

        if self.aux_image.as_ref().is_some_and(|image| image.strong_count() == 0) {
            self.aux_image = None;
            self.aux.retain(|_, (view, _)| view != "image");
        }

        if self.aux_id_mask.as_ref().is_some_and(|image| image.strong_count() == 0) {
            self.aux_id_mask = None;
        }

        // The allowance belongs to the view the set shows: another view takes it away
        self.aux_retried.retain(|texture_set, key| self.aux.get(texture_set) == Some(key));

        // A view the GPU failed to draw is drawn once more (the memory may be free now)
        for texture_set in std::mem::take(&mut *self.aux_failed.lock().unwrap_or_else(PoisonError::into_inner)) {
            let Some(key) = self.aux.get(&texture_set) else { continue };
            if self.aux_retried.get(&texture_set) == Some(key) {
                self.aux_given_up.insert(texture_set, key.clone());
            } else {
                self.aux_retried.insert(texture_set, key.clone());
                self.aux.remove(&texture_set);
            }
        }
        self.aux_given_up.retain(|texture_set, key| self.aux.get(texture_set) == Some(key));
        if aux_map.is_none() {
            for (texture_set, _) in std::mem::take(&mut self.aux_given_up) {
                self.aux.remove(&texture_set);
                self.aux_retried.remove(&texture_set);
            }
        }

        let gpu_views = self.gpu_aux_views();
        out.aux_failed = Some(self.aux_failed.clone());
        out.release_aux_views = !gpu_views || !matches!(aux_map, Some(AuxView::MeshMap(_) | AuxView::IdMask(_) | AuxView::Image));
        match aux_map {
            Some(AuxView::MeshMap(map)) => self.sync_mesh_maps(session, map, None, &mut out),
            Some(AuxView::IdMask(effect)) => {
                let shown = self.sync_id_mask(session, effect, &mut out);
                self.sync_mesh_maps(session, BakedMap::Id, shown, &mut out);
            }
            Some(AuxView::Mask(id)) => {
                if !gpu_mask
                    && let Some((texture_set, _, _)) = session.doc.project.locate(id)
                    && let Some(cache) = session.caches.get(texture_set)
                {
                    let key = (format!("mask{}", id.0), session.revision);
                    if self.aux.get(&texture_set) != Some(&key) && !session.stroke_active() {
                        let extent = texturecraft_render::aux_extent(cache.size, self.set_shift(cache.size));
                        let rgba = session.mask_view_rgba(id, extent).unwrap_or_else(|| MASK_VIEW_BLANK.repeat((extent.0 * extent.1) as usize));
                        out.aux.push((texture_set, extent, rgba));
                        self.aux.insert(texture_set, key);
                    }
                }

                // The other texture sets show nothing of this mask: a flat dark gray
                let shown = session.doc.project.locate(id).map(|(texture_set, _, _)| texture_set);
                for texture_set in (0..session.caches.len()).filter(|set| Some(*set) != shown) {
                    let Some(cache) = session.caches.get(texture_set) else { continue };
                    let extent = texturecraft_render::aux_extent(cache.size, self.set_shift(cache.size));
                    let key = (format!("maskblank{}x{}", extent.0, extent.1), 0);
                    if self.aux.get(&texture_set) != Some(&key) {
                        if gpu_views {
                            out.aux_views.push((texture_set, AuxSource::Fill(MASK_VIEW_BLANK)));
                        } else {
                            out.blank_masks.push((texture_set, extent));
                        }
                        self.aux.insert(texture_set, key);
                    }
                }
            }
            Some(AuxView::Image) => {
                let shown = session.view_image.as_deref().and_then(|name| session.images.get(name));
                let same_image = match (&self.aux_image, shown) {
                    (Some(previous), Some(image)) => std::ptr::eq(previous.as_ptr(), Arc::as_ptr(image)),
                    (None, None) => true,
                    _ => false,
                };
                if !same_image {
                    self.aux.clear();
                    self.aux_retried.clear();
                    self.aux_image = shown.map(Arc::downgrade);
                }

                for (texture_set, cache) in session.caches.iter().enumerate() {
                    if self.aux.get(&texture_set).is_some_and(|(view, _)| view == "image") {
                        continue;
                    }

                    if gpu_views {
                        out.aux_views.push((texture_set, shown.map_or(AuxSource::Fill(MASK_VIEW_BLANK), |image| AuxSource::Image(image.clone()))));
                    } else {
                        let extent = texturecraft_render::aux_extent(cache.size, self.set_shift(cache.size));
                        let (sets, _) = out.image_aux.entry(extent).or_insert_with(|| {
                            let rgba = session.image_view_rgba(extent).unwrap_or_else(|| MASK_VIEW_BLANK.repeat((extent.0 * extent.1) as usize));
                            (Vec::new(), rgba)
                        });
                        sets.push(texture_set);
                    }
                    self.aux.insert(texture_set, ("image".into(), 0));
                }
            }
            Some(AuxView::QuickMask) => {
                for texture_set in 0..session.caches.len() {
                    let Some(cache) = session.caches.get(texture_set) else { continue };

                    let key = (format!("quickmask{gpu_quick_mask}:{}:{}", session.quick_mask.revision, cache.material_revision), cache.revision);
                    let base_changed = gpu_quick_mask && out.changes_base_color(texture_set);
                    if !base_changed && self.aux.get(&texture_set) == Some(&key) {
                        continue;
                    }

                    if gpu_quick_mask {
                        let stroke = session.quick_mask_stroke(texture_set).map(|stroke| {
                            #[cfg(not(target_arch = "wasm32"))]
                            if let Some(device) = stroke.device.and_then(|stroke| stroke.as_any().downcast_ref::<GpuBrushStroke>()) {
                                return (QuickMaskAlpha::Gpu(device.view()), stroke.opacity, stroke.erase);
                            }

                            (QuickMaskAlpha::Cpu(stroke.alpha.clone()), stroke.opacity, stroke.erase)
                        });
                        out.quick_masks.push((
                            texture_set,
                            QuickMaskOverlay { mask: session.quick_mask_image(texture_set, cache.size), inverted: session.quick_mask.inverted, stroke },
                        ));
                        out.quick_mask_failed = Some(self.quick_mask_failed.clone());
                    } else {
                        let extent = texturecraft_render::aux_extent(cache.size, self.set_shift(cache.size));
                        if let Some(rgba) = session.quick_mask_rgba(texture_set, extent) {
                            out.aux.push((texture_set, extent, rgba));
                        }
                    }
                    self.aux.insert(texture_set, key);
                }
            }
            None => {}
        }

        self.bake_scene.sync(session, bake, &mut out);
        out
    }

    /// Queues mesh map `map` for every texture set but `skip` whose aux texture shows something else
    fn sync_mesh_maps(&mut self, session: &Session, map: BakedMap, skip: Option<usize>, out: &mut SceneSync) {
        for texture_set in 0..session.caches.len() {
            if skip == Some(texture_set) {
                continue;
            }

            // Streamed bake maps replace document maps while the bake is visible
            let preview = session.bake_preview_baked(texture_set).filter(|_| session.bake_preview_takes_view());
            let baked = preview.or_else(|| session.doc.baked.get(&texture_set));
            let have = baked.and_then(|baked| baked.maps.get(&map));
            let revision = have.map(|data| Arc::as_ptr(data) as u64).unwrap_or(0);
            let key = (format!("{map:?}{}", if preview.is_some() { "~" } else { "" }), revision);
            if self.aux.get(&texture_set) == Some(&key) {
                continue;
            }

            let Some(cache) = session.caches.get(texture_set) else { continue };
            let gpu_view = self.gpu_aux_views();
            if gpu_view {
                let source =
                    if preview.is_some() && have.is_none() { AuxSource::neutral(map) } else { AuxSource::mesh_map(baked, map, &cache.composite.block_scales) };
                out.aux_views.push((texture_set, source));
            } else {
                let extent = texturecraft_render::aux_extent(cache.size, self.set_shift(cache.size));
                let rgba = if preview.is_some() && have.is_none() {
                    texturecraft_render::mesh_maps::neutral_rgba(map, extent)
                } else {
                    texturecraft_render::mesh_maps::mesh_map_rgba(baked, map, extent, cache.size, &cache.composite.block_scales)
                };
                out.aux.push((texture_set, extent, rgba));
            }
            self.aux.insert(texture_set, key);
        }
    }

    /// Queues the image color selection `effect` reads as its ID mask on its texture set; the texture set it shows on, None when it reads the ID mesh map
    fn sync_id_mask(&mut self, session: &Session, effect: LayerId, out: &mut SceneSync) -> Option<usize> {
        let Some((texture_set, image)) = session.id_mask_image(effect) else {
            self.aux_id_mask = None;
            return None;
        };

        let cache = session.caches.get(texture_set)?;
        let extent = texturecraft_render::aux_extent(cache.size, self.set_shift(cache.size));
        let key = (format!("idMask{}:{}x{}", effect.0, extent.0, extent.1), Arc::as_ptr(image) as u64);
        let same_image = self.aux_id_mask.as_ref().is_some_and(|previous| std::ptr::eq(previous.as_ptr(), Arc::as_ptr(image)));
        let gpu_view = self.gpu_aux_views();
        let rgba = (!gpu_view && (!same_image || self.aux.get(&texture_set) != Some(&key))).then(|| session.id_mask_view_rgba(effect, extent)).flatten();
        if gpu_view && (!same_image || self.aux.get(&texture_set) != Some(&key)) {
            out.aux_views.push((texture_set, AuxSource::IdMask(image.clone())));
            self.aux.insert(texture_set, key);
            self.aux_id_mask = Some(Arc::downgrade(image));
        } else if let Some(rgba) = rgba {
            out.aux.push((texture_set, extent, rgba));
            self.aux.insert(texture_set, key);

            // A weak owner keeps the address unique without retaining the decoded pixels
            self.aux_id_mask = Some(Arc::downgrade(image));
        }

        Some(texture_set)
    }
}

fn record_recreated_uploads(recreated: &mut BTreeMap<usize, BTreeSet<DisplayKind>>, reset: &[usize], sync: &SceneSync) {
    for &texture_set in reset {
        recreated.insert(texture_set, BTreeSet::new());
    }

    // Skip the tile scan on frames without a pending recreation acknowledgement
    if recreated.is_empty() {
        return;
    }

    // Only an accepted composite wrote the set's display kinds (a device error wrote none)
    for submission in &sync.composites {
        if !submission.program.is_mask_preview()
            && submission.written()
            && let Some(kinds) = recreated.get_mut(&submission.ts)
        {
            kinds.extend(DisplayKind::ALL);
        }
    }

    if let Some((ts, overview)) = &sync.overview
        && let Some(kinds) = recreated.get_mut(ts)
    {
        kinds.extend(overview.maps.iter().map(|(kind, _)| *kind));
    }
    for (texture_set, kind, _, _, _) in &sync.tiles {
        if let Some(kinds) = recreated.get_mut(texture_set) {
            kinds.insert(*kind);
        }
    }
}

/// RGBA of the texel the other texture sets show in the mask view
const MASK_VIEW_BLANK: [u8; 4] = [38, 38, 38, 255];

/// Paint callback for one view.
pub struct ViewCallback {
    pub frame: Frame,
    /// Height settings in project texture-set order for a scene frame.
    pub set_heights: Vec<ViewportHeight>,
    /// Scene changes, applied by the first view drawn this frame.
    pub sync: Mutex<Option<SceneSync>>,
    pub rect: egui::Rect,
    /// [`GpuLink::lost`].
    pub lost: Arc<AtomicBool>,
    /// [`GpuLink::dropped`]: where this callback's scene changes go when it is dropped unpainted.
    /// Paint records retained by egui must not keep the window context and its pending updates alive.
    pub(crate) dropped: Weak<DroppedSyncs>,
}

impl Drop for ViewCallback {
    fn drop(&mut self) {
        if let Some(sync) = self.sync.get_mut().unwrap_or_else(PoisonError::into_inner).take()
            && let Some(dropped) = self.dropped.upgrade()
        {
            dropped.keep(sync, &self.lost);
        }
    }
}

impl GpuState {
    pub(crate) fn report_cache_usage(&mut self) {
        let queue_work_pending = self.renderer.has_pending_material_cache_work();
        let inputs_changed = self.renderer.composite_inputs_changed();
        if !queue_work_pending && !inputs_changed {
            return;
        }

        let now = self.ctx.input(|input| input.time);
        if now < self.next_cache_sample_seconds {
            // Catch up after the final paint without polling an idle renderer
            self.ctx.request_repaint_after(std::time::Duration::from_secs_f64(self.next_cache_sample_seconds - now));
            return;
        }

        self.next_cache_sample_seconds = now + CACHE_SAMPLE_INTERVAL_SECONDS;
        if queue_work_pending {
            // A paint submits to the queue and dispatches finished material cache callbacks
            self.ctx.request_repaint_after(std::time::Duration::from_secs_f64(CACHE_SAMPLE_INTERVAL_SECONDS));
        }

        if !inputs_changed {
            return;
        }

        let bytes = self.renderer.sample_composite_input_bytes();
        if self.viewport_cache_bytes.swap(bytes, Ordering::Relaxed) != bytes {
            self.ctx.request_repaint_of(egui::ViewportId::ROOT);
        }
    }
}

impl CallbackTrait for ViewCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen: &ScreenDescriptor,
        _encoder: &mut wgpu::CommandEncoder,
        resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let Some(gpu) = resources.get_mut::<GpuState>() else { return Vec::new() };
        let Some(dropped) = self.dropped.upgrade() else { return Vec::new() };

        // Scene changes of callbacks dropped unpainted (a discarded pass) come first, in the order they were made
        let mut syncs = dropped.take();
        syncs.extend(self.sync.lock().unwrap_or_else(PoisonError::into_inner).take());
        let environment = syncs.iter_mut().filter_map(|sync| sync.env.take()).last();
        #[cfg(not(target_arch = "wasm32"))]
        gpu.environment_job.get_mut().unwrap_or_else(PoisonError::into_inner).update(&mut gpu.renderer, device, queue, &gpu.ctx, environment);
        #[cfg(target_arch = "wasm32")]
        if let Some((name, image)) = environment {
            gpu.renderer.set_environment(device, queue, &name, image.as_deref());
        }
        let mut composite_waiting = false;
        let batch: Vec<_> = syncs.iter().flat_map(|sync| sync.composites.iter().map(|job| (job.ts, job.program.clone()))).collect();
        for mut sync in syncs {
            if let Some((mesh, id)) = &sync.mesh {
                gpu.renderer.set_mesh_with_uv_view(device, queue, mesh, *id, sync.uv_vertices.as_deref());
            }
            #[cfg(not(target_arch = "wasm32"))]
            let apply_started = gpu.diagnostics.as_ref().map(|_| crate::now_ms());
            #[cfg(not(target_arch = "wasm32"))]
            let mut layer_counts = [0; 5];
            #[cfg(not(target_arch = "wasm32"))]
            let counts = apply_started.map(|_| &mut layer_counts);
            #[cfg(target_arch = "wasm32")]
            let counts = None;
            let (reset, errors, waiting) = sync.apply_display_diagnosed(&mut gpu.renderer, device, queue, counts, Some(&gpu.ctx), &batch);
            composite_waiting |= waiting;
            #[cfg(not(target_arch = "wasm32"))]
            if sync.reclaim_warm_storage {
                gpu.renderer.reclaim_material_cache_capacity(device, queue);
            }
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(warmup) = &sync.warm_material
                && warmup.begin()
            {
                gpu.renderer.warm_material_below(device, queue, warmup.ts, &warmup.program, &warmup.job);
                warmup.submitted(queue, Some(&gpu.ctx));
            }
            #[cfg(not(target_arch = "wasm32"))]
            if let Some((diagnostics, started)) = gpu.diagnostics.as_ref().zip(apply_started) {
                diagnostics.lock().unwrap_or_else(PoisonError::into_inner).record_apply(layer_counts, crate::now_ms() - started);
            }
            if waiting {
                gpu.ctx.request_repaint_after(PIPELINE_POLL);
            }
            let submitted = sync.composites.iter().any(|submission| !submission.program.is_neutral() && submission.written());
            if !errors.is_empty() {
                let mut reports = gpu.reports.lock().unwrap_or_else(PoisonError::into_inner);
                for (ts, error) in errors {
                    let message = format!("GPU work failed for texture set {}: {error}", ts + 1);

                    // A GPU error is not redone on the CPU: tell the user, not only the log
                    if texturecraft_render::gpu_memory::is_device_error(&error) && reports.errors.len() < MAX_GPU_ERRORS && !reports.errors.contains(&message) {
                        reports.errors.push(message.clone());
                    }
                    reports.performance.push((sync.mesh_id, message));
                }
                drop(reports);
                gpu.ctx.request_repaint();
            }
            if submitted && let Some(work) = sync.composite_work.take() {
                let trace = work.started.map(|started| (started, crate::now_ms() - started, gpu.reports.clone()));
                #[cfg(not(target_arch = "wasm32"))]
                let diagnostics = gpu.diagnostics.clone().map(|diagnostics| (diagnostics, crate::now_ms()));
                let (mesh, ctx) = (sync.mesh_id, gpu.ctx.clone());
                queue.on_submitted_work_done(move || {
                    #[cfg(not(target_arch = "wasm32"))]
                    if let Some((diagnostics, submitted)) = diagnostics {
                        diagnostics.lock().unwrap_or_else(PoisonError::into_inner).record_layer_queue(crate::now_ms() - submitted);
                    }
                    if let Some((started, cpu_ms, reports)) = trace {
                        let elapsed = crate::now_ms() - started;
                        reports.lock().unwrap_or_else(PoisonError::into_inner).performance.push((
                            mesh,
                            format!(
                                "GPU layer work completed in {elapsed:.0} ms since viewport update started (CPU preparation and submission {cpu_ms:.0} ms)"
                            ),
                        ));
                    }
                    drop(work);
                    ctx.request_repaint();
                });
            }
            record_recreated_uploads(&mut gpu.recreated.lock().unwrap_or_else(PoisonError::into_inner), &reset, &sync);
            for (texture_set, extent, bytes) in &sync.aux {
                gpu.renderer.upload_aux(device, queue, *texture_set, *extent, bytes);
            }
            sync.upload_blank_masks(|set, extent, bytes| gpu.renderer.upload_aux(device, queue, set, extent, bytes));
            for (extent, (sets, bytes)) in &sync.image_aux {
                for &texture_set in sets {
                    gpu.renderer.upload_aux(device, queue, texture_set, *extent, bytes);
                }
            }
            let high = sync.bake_high.as_ref().map_or(Ok(()), |(high, id)| gpu.renderer.set_bake_high(device, queue, high.as_deref(), *id));
            let reach = sync.bake_high_missed.as_ref().map_or(Ok(()), |(id, missed)| gpu.renderer.set_bake_high_missed(queue, *id, missed));
            if let Err(error) = high.and(reach) {
                let mut reports = gpu.reports.lock().unwrap_or_else(PoisonError::into_inner);
                if reports.errors.len() < MAX_GPU_ERRORS && !reports.errors.contains(&error) {
                    reports.errors.push(error);
                }
                gpu.ctx.request_repaint();
            }
            if let Some(count) = sync.bake_cage_count {
                gpu.renderer.truncate_bake_cages(count);
            }
            for (texture_set, cage, topology) in &sync.bake_cages {
                let cage = cage.as_ref().map(|upload| CageGeometry {
                    corners: &upload.corners,
                    edges: &upload.shell.edges,
                    missing_seams: &upload.shell.missing_seams,
                });
                gpu.renderer.set_bake_cage(device, queue, *texture_set, cage, *topology);
            }
            if let Some((mesh_id, seams)) = &sync.missing_seams {
                gpu.renderer.set_missing_seams(device, queue, *mesh_id, seams);
            }
        }

        if !composite_waiting {
            match gpu.renderer.advance_pending_surface(device, queue) {
                Ok(true) => gpu.ctx.request_repaint_after(PIPELINE_POLL),
                Ok(false) => {}
                Err(error) => {
                    let mut reports = gpu.reports.lock().unwrap_or_else(PoisonError::into_inner);
                    if reports.errors.len() < MAX_GPU_ERRORS && !reports.errors.contains(&error) {
                        reports.errors.push(error);
                    }
                    gpu.ctx.request_repaint();
                }
            }
        }

        // Also installs (or rejects) full-size textures WebGPU answered for since last frame
        #[cfg(not(target_arch = "wasm32"))]
        let draw_timing = gpu.diagnostics.as_ref().map(|diagnostics| (diagnostics, crate::now_ms()));
        let draw = gpu.renderer.submit_view_with_heights(device, queue, &self.frame, &self.set_heights);
        #[cfg(not(target_arch = "wasm32"))]
        if let Some((diagnostics, started)) = draw_timing {
            let (bytes, _) = gpu.renderer.material_cache_diagnostics();
            diagnostics.lock().unwrap_or_else(PoisonError::into_inner).record_draw(draw, crate::now_ms() - started, bytes);
        }
        #[cfg(target_arch = "wasm32")]
        let _ = draw;

        gpu.report_cache_usage();
        let failed = gpu.renderer.take_memory_failures();
        if !failed.is_empty() {
            let mut reports = gpu.reports.lock().unwrap_or_else(PoisonError::into_inner);
            for texture_set in failed {
                if !reports.memory.contains(&texture_set) {
                    reports.memory.push(texture_set);
                }
            }

            // This frame's report drain already ran: the next frame shows the toast
            gpu.ctx.request_repaint();
        }
        if gpu.renderer.awaiting_gpu() {
            gpu.ctx.request_repaint();
        }

        let pixels_per_point = screen.pixels_per_point;
        let rect = self.rect;
        let blit_rect = [rect.min.x * pixels_per_point, rect.min.y * pixels_per_point, rect.width() * pixels_per_point, rect.height() * pixels_per_point];
        gpu.renderer.set_blit_rect(queue, self.frame.view_id, blit_rect, screen.size_in_pixels);
        Vec::new()
    }

    fn paint(&self, info: egui::PaintCallbackInfo, pass: &mut wgpu::RenderPass<'static>, resources: &CallbackResources) {
        let Some(gpu) = resources.get::<GpuState>() else { return };
        let Some(_dropped) = self.dropped.upgrade() else { return };

        let [sw, sh] = info.screen_size_px;
        let clip = info.clip_rect_in_pixels();
        if clip.width_px <= 0 || clip.height_px <= 0 || sw == 0 || sh == 0 {
            return;
        }

        pass.set_viewport(0.0, 0.0, sw as f32, sh as f32, 0.0, 1.0);
        pass.set_scissor_rect(clip.left_px.max(0) as u32, clip.top_px.max(0) as u32, clip.width_px as u32, clip.height_px as u32);
        gpu.renderer.blit_prepared(pass, self.frame.view_id);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    #[cfg(not(target_arch = "wasm32"))]
    mod headless_previews;
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) use headless_previews::HeadlessPreviews;
    #[cfg(not(target_arch = "wasm32"))]
    mod gated_preview_device;
    #[cfg(not(target_arch = "wasm32"))]
    use gated_preview_device::GatedPreviewDevice;
    #[cfg(not(target_arch = "wasm32"))]
    mod counting_gpu_brush;
    #[cfg(not(target_arch = "wasm32"))]
    use counting_gpu_brush::CountingGpuBrush;

    use super::*;
    use serde_json::json;
    use texturecraft_engine::execute;
    use texturecraft_engine::geom::primitives;
    #[cfg(not(target_arch = "wasm32"))]
    use texturecraft_render::headless::Headless;

    #[cfg(not(target_arch = "wasm32"))]
    mod headless_brush;
    #[cfg(not(target_arch = "wasm32"))]
    mod pickup_benchmark;
    #[cfg(not(target_arch = "wasm32"))]
    use headless_brush::HeadlessBrush;

    /// The GPU compositor is refused on Direct3D 12 (its FXC shader compile takes minutes) unless
    /// the override is set, and stays refused on software and GL adapters either way.
    #[test]
    fn gpu_composite_is_refused_on_dx12_unless_overridden() {
        use wgpu::{Backend, DeviceType};
        let refusal = |backend, device_type, dx12_override| gpu_composite_refusal(backend, device_type, dx12_override);
        assert!(refusal(Backend::Dx12, DeviceType::DiscreteGpu, false).is_some_and(|reason| reason.contains("TEXTURECRAFT_GPU_COMPOSITE_DX12")));
        assert_eq!(refusal(Backend::Dx12, DeviceType::DiscreteGpu, true), None);
        assert_eq!(refusal(Backend::Vulkan, DeviceType::DiscreteGpu, false), None);
        assert_eq!(refusal(Backend::Metal, DeviceType::IntegratedGpu, false), None);
        assert!(refusal(Backend::Vulkan, DeviceType::Cpu, true).is_some(), "software adapters stay on the CPU path");
        assert!(refusal(Backend::Gl, DeviceType::DiscreteGpu, true).is_some(), "GL stays on the CPU path");
    }

    /// `WGPU_DX12_COMPILER=Dxc` (any case, any DXC spelling wgpu accepts) lifts the Direct3D 12 refusal like the
    /// override does; FXC, unknown values and an override other than `1` do not.
    #[test]
    fn dx12_composite_is_allowed_by_dxc_or_the_override() {
        assert!(dx12_composite_allowed(Some("1"), None));
        assert!(dx12_composite_allowed(None, Some("Dxc")));
        assert!(dx12_composite_allowed(None, Some("DynamicDxc")));
        assert!(dx12_composite_allowed(None, Some("staticdxc")));
        assert!(!dx12_composite_allowed(None, Some("fxc")));
        assert!(!dx12_composite_allowed(None, Some("auto")));
        assert!(!dx12_composite_allowed(Some("0"), None));
        assert!(!dx12_composite_allowed(None, None));
    }

    /// The status text names the refusal (here Direct3D 12) and its remedy instead of the generic reason.
    #[test]
    fn the_status_names_why_the_gpu_compositor_is_off() {
        let mut gpu = link();
        let generic = gpu.gpu_composite_reason(false);
        gpu.composite_refusal = gpu_composite_refusal(wgpu::Backend::Dx12, wgpu::DeviceType::DiscreteGpu, false);
        let refused = gpu.gpu_composite_reason(false);
        assert_ne!(refused, generic, "a refusal replaces the generic reason");
        assert!(refused.contains("WGPU_DX12_COMPILER=Dxc"), "the refusal names its override: {refused}");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn hiding_a_texture_set_lets_the_brush_reach_the_surface_behind_it() {
        use texturecraft_engine::geom::glam::Vec3;

        let check = |device: Option<Arc<dyn brush_device::BrushDevice>>| {
            let mut floor = primitives::plane(2.0, 1);
            floor.materials[0] = "Floor".into();
            let mut mesh = primitives::plane(1.0, 1);
            mesh.materials[0] = "Shelf".into();
            for point in &mut mesh.positions {
                *point = Vec3::new(point.x - 0.5, 0.15, point.z * 2.0);
            }
            mesh.append(&floor).unwrap();

            let mut session = Session::new_project("Overlap", mesh, "two planes", None, 128).unwrap();
            session.viewport = Vec2::splat(400.0);
            session.camera.yaw = 0.0;
            session.camera.pitch = 85.0_f32.to_radians();
            execute(&mut session, "textureSet.select", &json!({"ts": 1})).unwrap();
            if let Some(device) = &device {
                session.brush_device = Some(brush_device::BrushBackend { device: device.clone(), surface: Arc::downgrade(&session.caches[1].gbuf) });
            }
            let layer = session.selected_layer().unwrap();
            execute(&mut session, "tool.brush", &json!({"size": 20, "hardness": 100, "flow": 100})).unwrap();
            execute(&mut session, "tool.material", &json!({"channel": "baseColor", "solo": true, "color": [1.0, 0.0, 0.0]})).unwrap();

            let screen = |session: &Session, x, z| {
                let p = session.camera.project(Vec3::new(x, 0.0, z), 1.0).unwrap();
                Vec2::new(p.x + 1.0, 1.0 - p.y) * (session.viewport * 0.5)
            };
            let alpha = |session: &Session, x, z| {
                let texel = ((Vec2::new(x, z) * 0.5 + Vec2::splat(0.5)) * 128.0).as_uvec2();
                session.doc.pixels.layer(layer, Channel::BaseColor).map_or(0, |image| image.get(texel.x, texel.y)[3])
            };

            for (shelf_visible, z) in [(true, -0.55), (false, 0.0), (true, 0.55)] {
                execute(&mut session, "textureSet.visible", &json!({"ts": 0, "visible": shelf_visible})).unwrap();
                let under_shelf = screen(&session, -0.65, z);
                assert_eq!(session.texture_set_at(under_shelf, session.viewport), Some(usize::from(!shelf_visible)));
                assert!(session.begin_stroke(under_shelf, session.viewport, 1.0).unwrap());
                assert_eq!(session.device_stroke().is_some(), device.is_some());
                session.end_stroke().unwrap();
                assert_eq!(alpha(&session, -0.65, z) > 0, !shelf_visible, "the stroke starts on the floor when the shelf is hidden");

                // The stamp starts on the open floor, but its footprint also reaches under the shelf
                let center = screen(&session, 0.03, z);
                assert!(session.begin_stroke(center, session.viewport, 1.0).unwrap());
                assert_eq!(session.device_stroke().is_some(), device.is_some());
                session.end_stroke().unwrap();
                assert!(alpha(&session, 0.08, z) > 0, "the uncovered part always takes paint");
                assert_eq!(alpha(&session, -0.08, z) > 0, !shelf_visible, "the shelf only occludes the brush when visible");
            }

            assert!(session.log.iter().all(|entry| !entry.message.contains("GPU stroke readback failed")));
        };

        check(None);
        if let Ok(gpu) = Headless::for_tests() {
            check(Some(Arc::new(HeadlessBrush(Mutex::new(gpu)))));
        }
    }

    pub(crate) fn link_with_cache_bytes(bytes: u64) -> GpuLink {
        let link = link();
        link.viewport_cache_bytes.store(bytes, Ordering::Relaxed);
        link
    }

    pub(crate) fn set_gpu_composite_pending(gpu: &GpuLink, pending: bool) {
        gpu.gpu_composite_in_flight.store(usize::from(pending), Ordering::Release);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn retaining_an_empty_composite_queue_keeps_a_settled_sample_current() {
        use texturecraft_engine::core::{Channel, Fill, Layer, LayerKind, Project, Source, TextureSet};

        const SET_COUNT: usize = 3;
        const SIDE: u32 = 64;
        const IDLE_FRAMES: usize = 8;

        let Some(mut gpu) = Headless::for_required_tests() else { return };
        let mesh = texturecraft_engine::geom::primitives::plane(2.0, 1);
        let mut project = Project::new("Cache status", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, SIDE));
        let fill = Fill { sources: [(Channel::BaseColor, Source::Uniform([0.6, 0.3, 0.2]))].into(), ..Default::default() };
        let layer = Layer::new(project.alloc_id(), "Fill", LayerKind::Fill(fill), &[Channel::BaseColor]);
        project.insert_layer(0, layer, None, false).unwrap();
        let mut program = CompositeProgram::try_compile_region(&project, &Default::default(), 0, None).unwrap();
        program.set_coverage(Arc::new(texturecraft_engine::geom::UvGBuffer::new(&mesh, 0, SIDE, SIDE).unwrap()), 0);
        gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[((SIDE, SIDE), 0); SET_COUNT], 1);
        for set in 0..SET_COUNT {
            gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, set, &program).unwrap();
        }

        let idle = SceneSync { release_paint_tiles: true, cpu_texture_sets: vec![SET_COUNT - 1], ..Default::default() };
        idle.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
        let settled_bytes = gpu.renderer.sample_composite_input_bytes();
        assert!(settled_bytes > 0);

        let mut idle_samples = 0;
        for _ in 0..IDLE_FRAMES {
            idle.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
            gpu.renderer.reclaim_material_cache_capacity(&gpu.device, &gpu.queue);
            if gpu.renderer.composite_inputs_changed() {
                assert_eq!(gpu.renderer.sample_composite_input_bytes(), settled_bytes);
                idle_samples += 1;
            }
        }

        eprintln!("{SET_COUNT} resident sets, {IDLE_FRAMES} settled reporting opportunities, {idle_samples} cache walks, {settled_bytes} cached bytes");
        assert_eq!(idle_samples, 0, "an idle viewport should not recount cached inputs");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn project_close_completes_a_deferred_viewport_cache_sample() {
        const SIZE: u32 = 128;
        let Some(mut gpu) = Headless::for_required_tests() else { return };
        let mesh = texturecraft_engine::geom::primitives::plane(2.0, 1);
        let mut session = Session::new_project("Cache", mesh, "builtin:plane", None, SIZE).unwrap();
        execute(&mut session, "layer.add.fill", &json!({"color": [0.6, 0.3, 0.2]})).unwrap();
        session.update();
        let mut program = CompositeProgram::try_compile_region(&session.doc.project, &session.doc.pixels, 0, None).unwrap();
        program.set_coverage(session.caches[0].gbuf.clone(), 0);
        gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[((SIZE, SIZE), 0)], 1);
        gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &program).unwrap();

        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1600.0, 960.0))
            .with_context_setup(crate::framework::install_headless)
            .build_eframe(|context| crate::TextureCraftApp::new(context, session));
        let link = link();
        let mut state = GpuState {
            renderer: gpu.renderer,
            environment_job: Default::default(),
            recreated: link.recreated.clone(),
            reports: link.reports.clone(),
            viewport_cache_bytes: link.viewport_cache_bytes.clone(),
            next_cache_sample_seconds: 0.0,
            ctx: harness.ctx.clone(),
            diagnostics: None,
        };
        state.report_cache_usage();
        let bytes = link.viewport_cache_bytes().unwrap();
        assert!(bytes > 0);
        let deadline = state.next_cache_sample_seconds;
        state.renderer.release_all_composite_inputs();

        let mut renderer = egui_wgpu::Renderer::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm, Default::default());
        renderer.callback_resources.insert(state);
        harness.state_mut().gpu = Some(link);
        assert!(harness.state_mut().run("file.close", serde_json::Value::Null).is_some());
        let mut paint_closed_view = |time| {
            harness.input_mut().time = Some(time);
            harness.step();
            let output = harness.output();
            let jobs = harness.ctx.tessellate(output.shapes.clone(), output.pixels_per_point);
            let screen = ScreenDescriptor { size_in_pixels: [1600, 960], pixels_per_point: output.pixels_per_point };
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            let _ = renderer.update_buffers(&gpu.device, &gpu.queue, &mut encoder, &jobs, &screen);
            harness.state().gpu.as_ref().unwrap().viewport_cache_bytes()
        };

        assert_eq!(paint_closed_view(deadline - 0.1), Some(bytes), "closing preserves the reporting interval");
        assert_eq!(paint_closed_view(deadline + 0.1), Some(0), "the empty viewport publishes the deferred cache sample");
    }

    pub(crate) fn link() -> GpuLink {
        GpuLink {
            composite_clock: crate::now_ms,
            reset: Arc::default(),
            recreated: Arc::default(),
            reports: Arc::default(),
            viewport_cache_bytes: Arc::new(AtomicU64::new(CACHE_NOT_SAMPLED)),
            lost: Arc::default(),
            dropped: Arc::default(),
            mesh_id: 0,
            sets: Vec::new(),
            shift: 0,
            env: Default::default(),
            aux: BTreeMap::new(),
            aux_failed: Arc::default(),
            aux_retried: BTreeMap::new(),
            aux_given_up: BTreeMap::new(),
            aux_image: None,
            aux_id_mask: None,
            sent: HashMap::new(),
            adapter: String::new(),
            compiles: Arc::default(),
            composite_total: 0,
            upload_cursor: None,
            pending_overviews: BTreeSet::new(),
            deferred_overview: None,
            late_overviews: BTreeSet::new(),
            active_overviews: BTreeSet::new(),
            #[cfg(target_arch = "wasm32")]
            webgl: false,
            #[cfg(target_arch = "wasm32")]
            last_overview_frame_ms: None,
            #[cfg(not(target_arch = "wasm32"))]
            overview_job: None,
            #[cfg(not(target_arch = "wasm32"))]
            shelf_start: None,
            activity: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            shelf_warmup: ShelfPipelineWarmup::default(),
            #[cfg(not(target_arch = "wasm32"))]
            warmed_brush: Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            view_layout: Default::default(),
            gpu_composite_enabled: false,
            composite_refusal: None,
            real_gpu: false,
            #[cfg(not(target_arch = "wasm32"))]
            brush_device: None,
            #[cfg(not(target_arch = "wasm32"))]
            depth_device: None,
            #[cfg(not(target_arch = "wasm32"))]
            composite_device: None,
            #[cfg(not(target_arch = "wasm32"))]
            flatten_device: None,
            prefer_gpu_layers: true,
            max_texture_side: u32::MAX,
            memory_budget_mb: 0,
            preview_memory_budget_mb: Arc::default(),
            material_start_preview: true,
            compositors: Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            material_warmup: MaterialWarmup::default(),
            #[cfg(not(target_arch = "wasm32"))]
            diagnostics: None,
            underlay_budget: 0,
            mask_preview: None,
            quick_mask_failed: Arc::default(),
            gpu_composite_in_flight: Arc::default(),
            cpu_composite_started: None,
            cpu_padding_pending: false,
            seam_padding_pending: false,
            bake_scene: BakeSceneLink::new(&AppJobs::new(craft::host::default_jobs(), craft::host::Wake::none())),
        }
    }

    /// A program lit by the environment stops being current when the environment turns or
    /// changes; a program that does not read it keeps no environment and stays current.
    #[test]
    fn a_turned_environment_makes_a_lit_program_stale() {
        let mut s = session(false);
        let lit = LitEnvironment::of(&s);
        assert!(lit.matches(&s));
        s.doc.project.display.env_rotation += 15.0;
        assert!(!lit.matches(&s), "a turned environment");
        let turned = LitEnvironment::of(&s);
        s.doc.project.display.environment = "Night".into();
        assert!(!turned.matches(&s), "another environment");
        assert!(SetCompositor::default().environment.is_none());
    }

    fn session(emissive: bool) -> Session {
        let mut s = Session::new_project("t", primitives::sphere(1.0, 16, 8), "builtin:sphere", None, 128).unwrap();
        if emissive {
            execute(&mut s, "textureSet.channel.add", &json!({"channel": "emissive"})).unwrap();
            execute(&mut s, "layer.add.fill", &json!({})).unwrap();
            execute(&mut s, "layer.fill.set", &json!({"channel": "emissive", "color": [1.0, 0.5, 0.0]})).unwrap();
        }
        s
    }

    #[test]
    fn the_mask_view_uploads_the_mask_for_its_set_and_a_blank_for_the_others() {
        let mut gpu = link();
        let mut s = texturecraft_engine::sample_session(128, 64).unwrap();
        assert!(s.doc.project.texture_sets.len() >= 2, "needs another set to blank");
        let layer = texturecraft_engine::core::LayerId(execute(&mut s, "layer.add.fill", &json!({})).unwrap()["layer"].as_u64().unwrap());
        execute(&mut s, "mask.add.white", &json!({})).unwrap();
        let owner = s.doc.project.locate(layer).unwrap().0;
        let sets = s.doc.project.texture_sets.len();

        let mut viewport = link();
        let uploads = viewport.sync_view(&mut s, Some(AuxView::Mask(layer)), None, 0, 0.0, None);
        let mut blank_sets = Vec::new();
        uploads.upload_blank_masks(|set, (width, height), pixels| {
            assert_eq!(pixels.len(), width as usize * height as usize * 4);
            assert!(pixels.as_chunks::<4>().0.iter().all(|pixel| *pixel == MASK_VIEW_BLANK));
            blank_sets.push(set);
        });
        assert_eq!(blank_sets, (0..sets).filter(|&set| set != owner).collect::<Vec<_>>());
        assert!(uploads.aux.iter().all(|(set, _, _)| *set == owner));
        drop(uploads);

        let out = gpu.sync(&mut s, Some(AuxView::Mask(layer)), None, 0, 0.0);
        assert_eq!(out.aux.len(), sets, "every set gets an aux texture");
        for (set, _, rgba) in &out.aux {
            let blank = rgba.chunks(4).all(|px| px == MASK_VIEW_BLANK);
            assert_eq!(blank, *set != owner, "set {set}: only the other sets are blank");
        }
        drop(out);
        let out = gpu.sync(&mut s, Some(AuxView::Mask(layer)), None, 0, 0.0);
        assert!(out.aux.is_empty(), "nothing is sent again while the view stays");
        drop(out);

        execute(&mut s, "mask.toggle", &json!({"layer": layer.0, "enabled": false})).unwrap();
        let out = gpu.sync(&mut s, Some(AuxView::Mask(layer)), None, 0, 0.0);
        assert_eq!(out.aux.len(), 1, "disabling the displayed mask replaces its old upload");
        let (set, (width, height), rgba) = &out.aux[0];
        assert_eq!(*set, owner);
        assert_eq!(*rgba, MASK_VIEW_BLANK.repeat((width * height) as usize));
        assert_eq!(gpu.aux.len(), sets, "only view keys remain in the link");
        drop(out);
        let out = gpu.sync(&mut s, Some(AuxView::Mask(layer)), None, 0, 0.0);
        assert!(out.aux.is_empty(), "the disabled view needs no repeat upload");
        drop(out);

        execute(&mut s, "mask.toggle", &json!({"layer": layer.0, "enabled": true})).unwrap();
        let out = gpu.sync(&mut s, Some(AuxView::Mask(layer)), None, 0, 0.0);
        assert_eq!(out.aux.len(), 1, "re-enabling the mask uploads its values again");
        assert!(out.aux[0].2.chunks(4).any(|pixel| pixel != MASK_VIEW_BLANK));
    }

    #[test]
    fn a_resized_set_gets_the_shown_image_view_again() {
        let mut gpu = link();
        let mut s = texturecraft_engine::sample_session(128, 64).unwrap();
        let mut png = Vec::new();
        let img = image::RgbaImage::from_pixel(2, 2, image::Rgba([9, 9, 9, 255]));
        image::DynamicImage::ImageRgba8(img).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let name = s.import_resource_bytes("stone.png", png).unwrap();
        execute(&mut s, "viewport.view", &json!({"mode": "image", "image": name})).unwrap();

        let out = gpu.sync(&mut s, Some(AuxView::Image), None, 0, 0.0);

        assert_eq!(out.image_aux.len(), 1, "equal resolutions share a single pixel buffer");

        let (targets, bytes) = out.image_aux.values().next().unwrap();

        assert!(targets.len() > 1);
        assert_eq!(targets.len(), s.caches.len());
        assert!(bytes.as_chunks::<4>().0.iter().all(|pixel| *pixel == [9, 9, 9, 255]));

        drop(out);
        let out = gpu.sync(&mut s, Some(AuxView::Image), None, 0, 0.0);
        assert!(out.image_aux.is_empty(), "nothing is sent again while the view stays");

        drop(out);

        // The renderer recreates a resized set's textures blank, in the same frame as this sync
        let shown = s.doc.project.texture_set(0).unwrap().size().0;
        let resolution = if shown == 256 { 512 } else { 256 };
        execute(&mut s, "textureSet.resolution", &json!({"resolution": resolution})).unwrap();
        let out = gpu.sync(&mut s, Some(AuxView::Image), None, 0, 0.0);
        assert!(out.sets.is_some());
        assert_eq!(out.image_aux.get(&(resolution, resolution)).unwrap().0, [0], "the resized set gets pixels at its new resolution");

        // Switching images leaves the previous decoded image owned only by the session
        let original = Arc::downgrade(s.images.get(&name).unwrap());
        execute(&mut s, "resource.remove", &json!({"name": name})).unwrap();

        assert!(original.upgrade().is_none(), "even a pending upload does not hold the decoded source");
        assert!(gpu.sync(&mut s, None, None, 0, 0.0).image_aux.is_empty());
        assert!(gpu.aux_image.is_none());

        let replacement = Arc::new(ImageRes::new(1, 1, vec![[1.0, 0.0, 0.0, 1.0]], true));
        s.images.insert(name.clone(), replacement);
        execute(&mut s, "viewport.view", &json!({"mode": "image", "image": name})).unwrap();
        let updated = gpu.sync(&mut s, Some(AuxView::Image), None, 0, 0.0);
        assert_eq!(updated.image_aux.len(), 2);
        assert!(updated.image_aux.values().all(|(_, pixels)| pixels.as_chunks::<4>().0.iter().all(|pixel| *pixel == [255, 0, 0, 255])));
    }

    #[test]
    fn the_id_mask_view_uploads_reimported_pixels_even_if_the_address_was_reused() {
        let mut gpu = link();
        let mut session = session(false);
        execute(&mut session, "layer.add.fill", &json!({})).unwrap();
        let selection = execute(&mut session, "effect.add.colorSelection", &json!({})).unwrap();
        let effect = LayerId(selection["effect"].as_u64().unwrap());
        let resource = "selection.png";
        let image = |color| Arc::new(ImageRes::new(1, 1, vec![color], false));
        session.images.insert(resource.into(), image([1.0, 0.0, 0.0, 1.0]));
        execute(&mut session, "effect.set", &json!({"effect": effect.0, "idMap": resource})).unwrap();

        let first = gpu.sync(&mut session, Some(AuxView::IdMask(effect)), None, 0, 0.0);

        assert!(first.aux[0].2.as_chunks::<4>().0.iter().all(|pixel| *pixel == [255, 0, 0, 255]));

        let (set, original) = session.id_mask_image(effect).unwrap();
        let retired = Arc::downgrade(original);
        drop(session.images.remove(resource));

        assert!(retired.upgrade().is_none(), "upload ownership must drop independently of decoded source pixels");

        let replacement = image([0.0, 0.0, 1.0, 1.0]);

        // Simulate an allocator returning the previous address for the new image
        gpu.aux.get_mut(&set).unwrap().1 = Arc::as_ptr(&replacement) as u64;
        session.images.insert(resource.into(), replacement);

        let updated = gpu.sync(&mut session, Some(AuxView::IdMask(effect)), None, 0, 0.0);

        assert_eq!(updated.aux.len(), 1, "replacement pixels must be sent even when the raw address key matches");
        assert!(updated.aux[0].2.as_chunks::<4>().0.iter().all(|pixel| *pixel == [0, 0, 255, 255]));
        assert!(gpu.sync(&mut session, Some(AuxView::IdMask(effect)), None, 0, 0.0).aux.is_empty());

        gpu.sync(&mut session, None, None, 0, 0.0);

        assert!(gpu.sync(&mut session, Some(AuxView::IdMask(effect)), None, 0, 0.0).aux.is_empty(), "an unchanged pick reuses the existing upload");

        let (_, active) = session.id_mask_image(effect).unwrap();
        let active = Arc::downgrade(active);
        drop(session.images.remove(resource));

        assert!(active.upgrade().is_none(), "only the resource store owns the decoded pixels");

        gpu.sync(&mut session, None, None, 0, 0.0);

        assert!(gpu.aux_id_mask.is_none(), "the upload identity expires with the removed image");
    }

    fn kinds(out: &SceneSync) -> BTreeSet<DisplayKind> {
        out.tiles.iter().filter(|t| t.0 == 0).map(|t| t.1).collect()
    }

    #[test]
    fn a_kind_sent_before_a_project_change_is_overwritten_while_its_textures_survive() {
        let mut gpu = link();
        let out = gpu.sync(&mut session(true), None, None, 0, 0.0);
        assert!(kinds(&out).contains(&DisplayKind::Emissive));

        // A same-size project retains the old emissive texture, so it must be overwritten
        let out = gpu.sync(&mut session(false), None, None, 0, 0.0);
        assert!(out.mesh.is_some() && out.sets.is_some());
        assert!(kinds(&out).contains(&DisplayKind::Emissive), "the stale emissive texture is overwritten");
    }

    #[test]
    fn a_kind_uploaded_after_recreation_is_overwritten_by_the_next_project() {
        let mut gpu = link();
        let out = gpu.sync(&mut session(true), None, None, 0, 0.0);
        assert!(kinds(&out).contains(&DisplayKind::Emissive));

        // The renderer recreated set zero and uploaded this sync's emissive tiles
        record_recreated_uploads(&mut gpu.recreated.lock().unwrap(), &[0], &out);
        gpu.reset.store(true, Ordering::Release);

        let out = gpu.sync(&mut session(false), None, None, 0, 0.0);
        assert!(kinds(&out).contains(&DisplayKind::Emissive), "the uploaded emissive texture is overwritten");
    }

    #[test]
    fn a_recreated_set_converts_only_the_kinds_it_has_channels_for() {
        let mut gpu = link();
        gpu.sync(&mut session(true), None, None, 0, 0.0);
        let mut plain = session(false);
        gpu.sync(&mut plain, None, None, 0, 0.0);
        // The recreated set starts neutral, so old display kinds need no upload
        gpu.recreated.lock().unwrap().insert(0, BTreeSet::new());
        gpu.reset.store(true, Ordering::Release);
        let out = gpu.sync(&mut plain, None, None, 0, 0.0);
        assert!(!out.tiles.is_empty());
        assert!(!kinds(&out).contains(&DisplayKind::Emissive), "nothing to overwrite in a neutral texture");
    }

    #[test]
    fn a_fast_cpu_splits_a_large_display_upload_and_delivers_every_tile() {
        let mut gpu = link();
        gpu.material_start_preview = false;
        let mut session = Session::new_project("display uploads", primitives::plane(1.0, 1), "builtin:plane", None, 2048).unwrap();
        session.update();
        let pending = session.caches[0].upload.clone();
        let mut delivered = BTreeSet::new();
        let mut frames = 0;
        while !session.caches[0].upload.is_empty() {
            // Give conversion ample time: only the upload size should interrupt this batch
            let scene = gpu.sync(&mut session, None, None, 0, -1_000_000.0);
            assert!(!scene.tiles.is_empty());
            assert!(scene.tiles.iter().map(|tile| tile.4.len()).sum::<usize>() <= UPLOAD_FRAME_BYTES);
            for (_, kind, x, y, _) in scene.tiles {
                if kind == DisplayKind::BaseColor {
                    assert!(delivered.insert((x, y)));
                }
            }
            frames += 1;
        }
        assert!(frames > 1);
        assert_eq!(delivered, pending);
    }

    #[test]
    fn an_over_budget_frame_services_one_set_and_the_next_frame_services_the_other() {
        let mut gpu = link();
        let mut s = Session::new_project("uploads", primitives::material_ball().unwrap(), "builtin:material_ball", None, 128).unwrap();
        s.update();
        assert_eq!(s.caches.len(), 2);
        s.active_set = 1;
        for expected in [1, 0] {
            let scene = gpu.sync(&mut s, None, None, 0, FRAME_BUDGET_MS);
            assert!(!scene.tiles.is_empty());
            assert!(scene.tiles.iter().all(|tile| tile.0 == expected));
            assert!(s.caches[expected].upload.is_empty());
            if expected == 1 {
                s.caches[1].upload.insert((0, 0));
            }
        }
        assert!(!s.caches[1].upload.is_empty());
        let scene = gpu.sync(&mut s, None, None, 0, FRAME_BUDGET_MS);
        assert!(scene.tiles.iter().all(|tile| tile.0 == 1));
        assert!(s.caches.iter().all(|cache| cache.upload.is_empty()));
    }

    #[test]
    fn zoomed_view_and_brush_reach_the_first_upload_chunk() {
        let mut s = Session::new_project("view", primitives::plane(1.0, 1), "builtin:plane", None, 1024).unwrap();
        s.update();
        let all = texturecraft_engine::compose::all_tiles(1024, 1024);
        let mut gpu = link();

        // At two points per texel the pane covers tiles 12..16 on both axes
        // Divide by the fit fraction because the atlas normally fills 92% of the pane
        let saved = crate::uv_view::SavedUvView { center: [896.0, 896.0], zoom: 4.0 / 0.92, rotation: 0.0, frame_request: false };
        let view = saved.into_view(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(512.0, 512.0)), (1024, 1024));
        let bounds = crate::uv_view::uv_visible_bounds(&view, (1024, 1024));

        let out = gpu.sync_view(&mut s, None, None, 0, FRAME_BUDGET_MS, Some(bounds));
        let coords: BTreeSet<_> = out.tiles.iter().map(|t| (t.2, t.3)).collect();

        for x in 12..16 {
            for y in 12..16 {
                assert!(coords.contains(&(x, y)), "missing visible tile ({x}, {y})");
            }
        }
        assert_eq!(coords.len(), UPLOAD_CHUNK);
        assert_eq!(coords.len() + s.caches[0].upload.len(), all.len());

        s.caches[0].upload.extend(all);
        let brush = Vec2::new(0.96875, 0.34375);
        s.begin_stroke_uv(brush, 1.0).unwrap();
        let out = gpu.sync(&mut s, None, None, 0, FRAME_BUDGET_MS);
        assert_eq!(out.tiles.first().map(|t| (t.2, t.3)), Some((15, 5)));
        s.end_stroke().unwrap();
        s.update();

        s.caches[0].upload.extend(texturecraft_engine::compose::all_tiles(1024, 1024));
        let tap = Vec2::splat(0.96875);
        s.begin_stroke_uv(tap, 1.0).unwrap();
        s.end_stroke().unwrap();
        let out = gpu.sync(&mut s, None, None, 0, FRAME_BUDGET_MS);
        assert_eq!(out.tiles.first().map(|t| (t.2, t.3)), Some((15, 15)), "a tap released in one frame must still reach the first upload");

        let frame = Frame {
            view_id: 0,
            size: [64, 64],
            kind: texturecraft_render::ViewKind::Scene,
            camera: s.camera,
            shade: Default::default(),
            visible: vec![true],
            overlay: Vec::new(),
        };

        // The next view must apply the discarded pass's update because the link counts it as sent
        let callback = ViewCallback {
            frame,
            set_heights: Vec::new(),
            sync: Mutex::new(Some(out)),
            rect: egui::Rect::ZERO,
            lost: gpu.lost.clone(),
            dropped: Arc::downgrade(&gpu.dropped),
        };
        drop(callback);
        let next = gpu.sync(&mut s, None, None, 0, FRAME_BUDGET_MS);

        assert!(next.mesh.is_none(), "a dropped callback does not make the next pass send the whole scene again");
        let mut kept = gpu.dropped.take();
        assert_eq!(kept.len(), 1, "the dropped callback's update waits for the next drawn view");
        let replay = kept.remove(0);
        assert_eq!(replay.tiles.first().map(|t| (t.2, t.3)), Some((15, 15)), "a dropped callback must preserve the dab's priority");
        #[cfg(not(target_arch = "wasm32"))]
        if let Ok(mut gpu) = texturecraft_render::headless::Headless::for_tests() {
            let (_, errors, _) = replay.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
            assert!(errors.is_empty());
            assert!(!s.tile_demand(None).focused(), "a consumed callback clears the released dab's priority");
        }
    }

    #[test]
    fn retained_paint_callbacks_release_the_window_and_its_scene_updates() {
        for window in 0..3 {
            let ctx = egui::Context::default();
            let marker = Arc::new(());
            let window_lifetime = Arc::downgrade(&marker);
            ctx.data_mut(|data| data.insert_temp(egui::Id::unique("window lifetime"), marker));
            let mut gpu = link();
            gpu.dropped = Arc::new(DroppedSyncs::waking(ctx.clone()));
            let mesh = Arc::new(primitives::plane(1.0, 1));
            let queued_mesh = Arc::downgrade(&mesh);
            gpu.dropped.keep(SceneSync { mesh: Some((mesh, window)), ..SceneSync::default() }, &gpu.lost);

            let pending_mesh = Arc::new(primitives::plane(2.0, 1));
            let callback_mesh = Arc::downgrade(&pending_mesh);

            let session = session(false);
            let callback = egui_wgpu::Callback::new_paint_callback(
                egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::splat(64.0)),
                ViewCallback {
                    frame: Frame {
                        view_id: 0,
                        size: [64, 64],
                        kind: texturecraft_render::ViewKind::Scene,
                        camera: session.camera,
                        shade: Default::default(),
                        visible: vec![true],
                        overlay: Vec::new(),
                    },
                    set_heights: Vec::new(),
                    sync: Mutex::new(Some(SceneSync { mesh: Some((pending_mesh, window)), ..SceneSync::default() })),
                    rect: egui::Rect::ZERO,
                    lost: gpu.lost.clone(),
                    dropped: Arc::downgrade(&gpu.dropped),
                },
            );

            // The dock memo retains its egui paint records even for a view that cannot be replayed
            ctx.run_ui(egui::RawInput::default(), |ui| {
                let mark = ctx.pass_mark();
                ui.painter().add(callback.clone());
                let record = ctx.pass_records_since(&mark);
                assert!(record.paints_callback());
                ctx.data_mut(|data| data.insert_temp(egui::Id::unique("dock record"), record));
            })
            .textures_delta
            .clear();

            drop((callback, gpu, ctx));

            assert!(window_lifetime.upgrade().is_none(), "window {window} is still retained");
            assert!(queued_mesh.upgrade().is_none(), "window {window}'s queued mesh is still retained");
            assert!(callback_mesh.upgrade().is_none(), "window {window}'s unpainted callback mesh is still retained");
        }
    }

    #[test]
    fn smaller_viewport_packs_only_the_samples_the_renderer_will_use() {
        use texturecraft_engine::{
            compose::{Composite, tile_bytes},
            texel::TILE,
        };
        let mut gpu = link();
        let mut s = session(false);
        s.update();
        let cache = &mut s.caches[0];
        cache.composite = Composite::new(&Channel::ALL, 128);
        for img in cache.composite.channels.values_mut() {
            let comps = img.comps();
            for y in 0..TILE {
                for x in 0..TILE {
                    let v = ((x + y * TILE) * 13) as u16;
                    img.set(TILE + x, y, &[v, v / 2, u16::MAX - v][..comps]);
                }
            }
        }
        for shift in 0..=TILE.ilog2() {
            s.caches[0].upload = [(1, 0)].into();
            let scene = gpu.sync(&mut s, None, None, shift, 0.0);

            // Changing the display scale recreates the set, including the other ready tiles
            assert_eq!(scene.tiles.iter().filter(|(_, _, x, y, _)| (*x, *y) == (1, 0)).count(), DisplayKind::ALL.len());
            for (_, kind, x, y, bytes) in &scene.tiles {
                let full = tile_bytes(&s.caches[0].composite, &Default::default(), AoMixing::Multiply, *kind, *x, *y);
                let step = 1usize << shift;
                let stride = kind.bytes_per_texel();
                let rows = full.chunks_exact(TILE as usize * stride).step_by(step);
                let expected: Vec<_> = rows.flat_map(|row| row.chunks_exact(stride).step_by(step).flatten().copied()).collect();
                assert!(bytes == &expected, "{kind:?} at shift {shift}");
            }
        }
    }

    #[test]
    fn disabling_the_material_overview_keeps_ordinary_tile_uploads() {
        let mut session = Session::new_project("preview switch", primitives::plane(1.0, 1), "builtin:plane", None, 1024).unwrap();
        let mut link = link();
        link.material_start_preview = false;
        let update = link.sync(&mut session, None, None, 0, FRAME_BUDGET_MS);
        assert!(update.overview.is_none());
        assert!(!update.tiles.is_empty());

        // The upload budget may defer tiles the CPU has already computed
        assert!(link.display_pending(&session));

        link.material_start_preview = true;
        execute(&mut session, "textureSet.resolution", &json!({"resolution":2048})).unwrap();
        let update = link.sync(&mut session, None, None, 0, FRAME_BUDGET_MS);
        assert!(update.overview.is_some());
        link.material_start_preview = false;
        let update = link.sync(&mut session, None, None, 0, FRAME_BUDGET_MS);
        assert_eq!(update.cleared_overviews, [0]);
        assert!(update.overview.is_none());
        assert!(!update.tiles.is_empty());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn opening_and_resizing_show_the_whole_material_before_detail_arrives() {
        use texturecraft_render::{Shade, ViewKind, headless::Headless};
        let mut source = Session::new_project("overview", primitives::plane(1.0, 1), "builtin:plane", None, 1024).unwrap();
        execute(&mut source, "layer.add.fill", &json!({"color":[1.0, 0.0, 0.0]})).unwrap();
        let mut s = Session::from_project_bytes(&source.to_project_bytes().unwrap()).unwrap();
        let mut gpu = link();
        let Ok(mut h) = Headless::for_tests() else { return };
        let frame = Frame {
            view_id: 2,
            size: [128, 128],
            kind: ViewKind::Uv { ts: 0, zoom: 1.0 / 0.92, pan: [0.0; 2], rotation: 0.0 },
            camera: s.camera,
            shade: Shade { view_mode: 1, channel: 0, ..Default::default() },
            visible: vec![true],
            overlay: vec![],
        };
        for size in [1024, 2048] {
            if size != 1024 {
                execute(&mut s, "textureSet.resolution", &json!({"resolution":size})).unwrap();
            }
            let mut frames = 0;
            loop {
                let scene = gpu.sync(&mut s, None, None, 0, FRAME_BUDGET_MS);
                if let Some((mesh, id)) = &scene.mesh {
                    h.renderer.set_mesh(&h.device, &h.queue, mesh, *id);
                }
                let (reset, _, _) = scene.apply_display(&mut h.renderer, &h.device, &h.queue);
                record_recreated_uploads(&mut gpu.recreated.lock().unwrap(), &reset, &scene);
                frames += 1;
                let ready = s.pending_tiles() == 0 && s.caches[0].upload.is_empty();
                if frames <= 2 || ready {
                    let (w, height, rgba) = h.render(&frame).unwrap();
                    for fy in [0.1, 0.5, 0.9] {
                        for fx in [0.1, 0.5, 0.9] {
                            let i = ((((height as f32 * fy) as u32) * w + (w as f32 * fx) as u32) * 4) as usize;
                            assert!(rgba[i] > rgba[i + 1].saturating_add(64), "missing material on frame {frames} at {fx}, {fy}");
                        }
                    }
                    if frames == 1 {
                        assert!(!ready, "read back before the detailed tiles are ready");
                    }
                }
                if ready {
                    break;
                }

                assert!(frames < 2048);
            }
            println!("{size}: whole material visible on first rendered frame, detail finished after {frames} syncs");
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn procedural_stack(size: u32) -> Session {
        let mut session = Session::new_project("GPU stacks", primitives::plane(1.0, 1), "builtin:plane", None, size).unwrap();
        for (color, pattern, channel, low, high) in [
            ([0.7, 0.5, 0.4], "clouds", "baseColor", [-0.1, 0.15, 0.3], [0.8, 0.75, 0.5]),
            ([0.35, 0.6, 0.75], "grunge", "roughness", [0.25; 3], [0.8; 3]),
            ([0.9, 0.7, 0.5], "cells", "metallic", [0.05; 3], [0.85; 3]),
            ([0.3, 0.3, 0.3], "perlin", "height", [-0.1; 3], [0.15; 3]),
        ] {
            let layer = execute(&mut session, "layer.add.fill", &json!({"color":color,"opacity":0.3})).unwrap();
            execute(
                &mut session,
                "layer.fill.set",
                &json!({"layer":layer["layer"], "channel":channel, "procedural":pattern, "scale":7.5, "seed":73, "low":low,"high":high}),
            )
            .unwrap();
            execute(&mut session, "layer.blend", &json!({"layer":layer["layer"],"channel":"all","opacity":0.3})).unwrap();
        }
        execute(&mut session, "layer.add.paint", &json!({})).unwrap();
        session
    }

    /// A GPU error that outlasts the renderer's one retry is reported, and the set stays on the
    /// GPU with its last textures instead of compositing on the CPU
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_gpu_composite_error_is_reported_without_a_cpu_composite() {
        let Some(mut headless) = texturecraft_render::headless::Headless::for_required_tests() else { return };
        let mut session = Session::new_project("plane", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
        execute(&mut session, "layer.add.fill", &json!({"color": [1.0, 0.0, 0.0]})).unwrap();
        let mut link = link();
        link.gpu_composite_enabled = true;
        let scene = link.sync(&mut session, None, None, 0, 0.0);
        headless.renderer.fail_next_gpu_attempts(2);

        let (_, errors, _) = scene.apply_display(&mut headless.renderer, &headless.device, &headless.queue);

        assert!(errors.iter().any(|(_, error)| texturecraft_render::gpu_memory::is_device_error(error)), "{errors:?}");

        // A recreated set records no display kinds from the composite that failed
        let mut recreated = BTreeMap::new();
        record_recreated_uploads(&mut recreated, &[0], &scene);
        assert_eq!(recreated.get(&0), Some(&BTreeSet::new()), "the failed composite wrote nothing");
        let next = link.sync(&mut session, None, None, 0, 0.0);
        assert!(next.composites.is_empty(), "no automatic retry before the material changes");
        assert_ne!(link.compositor_status().0, "Layers: CPU", "the set does not move to the CPU");
    }

    /// A live composite that fails on the device has taken its dirty tiles: the next live composite
    /// redraws the whole set on the GPU, so the dabs the failed one missed show with it
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_failed_live_composite_is_redrawn_with_the_next_dab() {
        const SIZE: u32 = 256;
        let Some(gpu) = Headless::for_required_tests() else { return };
        let brush = Arc::new(HeadlessBrush(Mutex::new(gpu)));
        let mut s = Session::new_project("GPU missed dab", primitives::plane(1.0, 1), "builtin:plane", None, SIZE).unwrap();
        execute(&mut s, "tool.material", &json!({"channel": "baseColor", "solo": true, "color": [1.0, 0.0, 0.0]})).unwrap();

        // Dabs 0.4 of the UV square apart: the second one touches other tiles than the first
        execute(&mut s, "tool.brush", &json!({"size": 4, "spacing": 1000})).unwrap();
        let (first, second) = (Vec2::splat(0.1), Vec2::new(0.9, 0.1));
        let first_texel = (first * SIZE as f32).as_uvec2();
        let mut link = link();
        link.gpu_composite_enabled = true;
        link.brush_device = Some(brush.clone());

        // Inspect the first dab, composite bounds and frame errors after the optional device failure
        let frame = |link: &mut GpuLink, s: &mut Session, fail: bool| -> ([u8; 4], Vec<bool>, Vec<(usize, String)>) {
            let scene = link.sync(s, None, None, 0, 0.0);
            let whole = scene.composites.iter().map(|composite| composite.program.region().is_none()).collect();
            let gpu = &mut *brush.0.lock().unwrap();
            gpu.renderer.fail_next_gpu_attempts(if fail { 2 } else { 0 });
            let (_, errors, _) = scene.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
            gpu.renderer.fail_next_gpu_attempts(0);
            let gpu: &Headless = gpu;
            (read_display(gpu, gpu.renderer.display_textures()[0][0], first_texel.x, first_texel.y), whole, errors)
        };
        let (neutral, _, errors) = frame(&mut link, &mut s, false);
        assert!(errors.is_empty(), "{errors:?}");

        s.brush_device = link.brush_device(&s);
        s.begin_stroke_uv(first, 1.0).unwrap();
        assert!(s.device_stroke().is_some());
        let (_, _, errors) = frame(&mut link, &mut s, true);
        assert!(errors.iter().any(|(_, error)| texturecraft_render::gpu_memory::is_device_error(error)), "{errors:?}");
        assert_ne!(link.compositor_status().0, "Layers: CPU", "the set does not move to the CPU");

        s.continue_stroke_uv(second, 1.0);
        let (shown, whole, errors) = frame(&mut link, &mut s, false);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(whole, [true], "the next composite redraws the whole set, not only the new dab's tiles");
        assert_ne!(shown, neutral, "the dab the failed composite missed shows with the next one");
    }

    /// Tiling: a set whose UV coverage exceeds the device's storage binding stays on the GPU in
    /// the viewport (row bands, UV padding across their edges) and shows what a device holding
    /// it whole shows
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_set_larger_than_a_gpu_binding_composites_on_the_gpu_in_bands() {
        use texturecraft_render::{headless::Headless, readback::Readback, wgpu};
        let mut mesh = primitives::plane(1.0, 1);
        for uv in &mut mesh.uvs {
            *uv = *uv * 0.5 + Vec2::splat(0.25);
        }
        let mut session = Session::new_project("inset UVs", mesh, "builtin:plane", None, 2048).unwrap();
        execute(&mut session, "layer.add.fill", &json!({"color":[1.0,0.0,0.0]})).unwrap();
        execute(&mut session, "layer.add.paint", &json!({})).unwrap();
        let layer = session.selected_layer().unwrap();
        let paint = session.doc.pixels.layer_mut(layer, Channel::BaseColor, (2048, 2048));
        for y in 500..1560 {
            paint.set(512 + y / 3, y, &[0, 0, 65535, 65535]);
        }

        // Once an adapter exists, failure to create the capped device must fail the test
        if Headless::for_required_tests().is_none() {
            return;
        }

        // 2048 rows of 64 coverage words (512 KiB) on a device binding 256 KiB per storage buffer
        let mut composite = |binding: Option<u64>| {
            let limits = |adapter: &wgpu::Adapter| {
                let limits = texturecraft_render::device_limits(adapter);
                wgpu::Limits { max_storage_buffer_binding_size: binding.unwrap_or(limits.max_storage_buffer_binding_size), ..limits }
            };
            let mut headless = Headless::for_tests_with_limits(limits).expect("the available adapter creates the device");
            let mut link = link();
            link.gpu_composite_enabled = true;
            let scene = link.sync(&mut session, None, None, 0, 0.0);
            let (_, errors, _) = scene.apply_display(&mut headless.renderer, &headless.device, &headless.queue);
            assert!(errors.is_empty(), "{errors:?}");
            assert!(!link.compositors[0].failed.load(Ordering::Acquire), "the GPU refused the set");
            assert_eq!(link.compositor_status().0, "Layers: GPU");
            let (width, height, image) =
                Readback::blocking(&headless.device, &headless.queue, headless.renderer.display_textures()[0][0]).expect("the composite reads back");
            ((width, height), image)
        };
        let (banded_extent, banded) = composite(Some(256 << 10));
        let (whole_extent, whole) = composite(None);
        assert_eq!(banded_extent, whole_extent, "both composites show the set at one extent");
        assert!(banded.chunks(4).any(|texel| texel[0] > 200 && texel[2] < 50), "the red fill shows");
        assert!(banded.chunks(4).any(|texel| texel[2] > 200 && texel[0] < 50), "the blue paint shows");
        let differing = banded.iter().zip(&whole).filter(|(banded, whole)| banded != whole).count();
        assert_eq!(differing, 0, "bands differ from the whole set");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn gpu_layers_cover_uv_islands_and_their_padding() {
        use texturecraft_render::{headless::Headless, readback::Readback};
        let Ok(mut headless) = Headless::for_tests() else { return };
        let mut mesh = primitives::plane(1.0, 1);
        for uv in &mut mesh.uvs {
            *uv = *uv * 0.5 + Vec2::splat(0.25);
        }
        let mut session = Session::new_project("inset UVs", mesh, "builtin:plane", None, 128).unwrap();
        execute(&mut session, "layer.add.fill", &json!({"color":[1.0,0.0,0.0]})).unwrap();
        execute(&mut session, "layer.add.paint", &json!({})).unwrap();
        let layer = session.selected_layer().unwrap();
        let paint = session.doc.pixels.layer_mut(layer, Channel::BaseColor, (128, 128));
        paint.set(32, 32, &[0, 0, 65535, 65535]);
        paint.set(33, 32, &[0, 65535, 0, 65535]);
        let geometry_bytes = session.memory().geometry;
        let mut link = link();
        link.gpu_composite_enabled = true;
        let scene = link.sync(&mut session, None, None, 0, 0.0);
        assert!(!scene.composites.is_empty());
        scene.apply_display(&mut headless.renderer, &headless.device, &headless.queue);
        assert!(!link.compositors[0].failed.load(Ordering::Acquire));
        assert_eq!(link.compositor_status().0, "Layers: GPU");
        let (width, _, image) = Readback::blocking(&headless.device, &headless.queue, headless.renderer.display_textures()[0][0]).unwrap();
        let samples = |x: u32, y: u32| {
            let i = (y * width + x) as usize * 4;
            &image[i..i + 4]
        };
        assert_eq!(samples(32, 64), &[255, 0, 0, 255]);
        assert_eq!(samples(31, 64), &[255, 0, 0, 255]);
        assert_ne!(samples(16, 64), &[255, 0, 0, 255]);
        assert_eq!(samples(31, 31), samples(32, 32), "padding across a packed word boundary");
        assert_eq!(samples(33, 31), samples(32, 32), "the leftmost equidistant texel wins");
        assert_eq!(samples(34, 31), samples(33, 32), "the closer texel wins");
        assert_ne!(samples(32, 32), samples(33, 32));
        assert_eq!(session.memory().geometry, geometry_bytes);
        assert!(session.log.iter().any(|entry| entry.source == "Performance" && entry.message.contains("Layers: GPU")));

        execute(&mut session, "effect.add.filter", &json!({"target":"content", "filter":"blur", "radius":32})).unwrap();
        let scene = link.sync(&mut session, None, None, 0, 0.0);
        assert_eq!(scene.composites.len(), 1);
        let (_, errors, _) = scene.apply_display(&mut headless.renderer, &headless.device, &headless.queue);
        assert!(errors.is_empty(), "{errors:?}");
        let (_, _, blurred) = Readback::blocking(&headless.device, &headless.queue, headless.renderer.display_textures()[0][0]).unwrap();
        let edge = (32 * width as usize + 32) * 4;
        assert_ne!(blurred[edge..edge + 4], image[edge..edge + 4], "the GPU applied the blur to the padded island");
        assert_eq!(link.compositor_status().0, "Layers: GPU");
        assert_eq!(session.memory().geometry, geometry_bytes);

        // A refusal still enables the dense padding only on the CPU path
        scene.composites[0].failed.store(true, Ordering::Release);
        let scene = link.sync(&mut session, None, None, 0, 0.0);
        assert!(scene.composites.is_empty());
        assert_eq!(link.compositor_status().0, "Layers: CPU");
        assert!(session.log.iter().any(|entry| entry.message.contains(GPU_COMPOSITE_REFUSED)));
        assert!(session.memory().geometry > geometry_bytes, "only the CPU path allocates the dense padding map");
    }

    #[test]
    fn a_pending_composite_resumes_until_its_material_changes() {
        let mut session = Session::new_project("Pending", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
        execute(&mut session, "layer.add.fill", &json!({"color": [1.0, 0.0, 0.0]})).unwrap();
        let mut state = SetCompositor::default();
        let first = state.plan(&session, 0, 0, CompositeAvailability::default(), None, 0).unwrap().unwrap();

        state.submission(0, first.clone()).defer();
        let resumed = state.plan(&session, 0, 0, CompositeAvailability::default(), None, 0).unwrap().unwrap();

        assert!(Arc::ptr_eq(&first, &resumed));

        execute(&mut session, "layer.add.fill", &json!({"color": [0.0, 0.0, 1.0]})).unwrap();
        state.submission(0, resumed).defer();
        let replacement = state.plan(&session, 0, 0, CompositeAvailability::default(), None, 0).unwrap().unwrap();

        assert!(!Arc::ptr_eq(&first, &replacement));

        let completed = Arc::downgrade(&replacement);
        drop(state.submission(0, replacement));

        assert!(completed.upgrade().is_none(), "the planner retained a program whose frame did not defer it");
    }

    /// A set padded across seams composites on the GPU, from island edges until its padding map
    /// is ready and then across seams, also when the viewport halves its textures
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn seam_padding_composites_on_the_gpu_once_its_map_is_ready() {
        let mut session = Session::new_project("seams", primitives::material_ball().unwrap(), "builtin:material_ball", None, 256).unwrap();
        let mut state = SetCompositor::default();
        execute(&mut session, "layer.add.fill", &json!({"ts":1,"color":[1.0,0.0,0.0]})).unwrap();
        execute(&mut session, "textureSet.settings", &json!({"ts":1,"uvPadding":"3d"})).unwrap();
        assert!(session.caches[1].dilation.needs_seam_padding() && session.caches[1].dilation.seam_crossings().is_none(), "the test needs the map unbuilt");

        let island_edges = state.plan(&session, 1, 0, CompositeAvailability::default(), None, 0).unwrap();

        assert!(island_edges.is_some(), "the GPU draws the set before the padding map is ready");

        session.caches[1].dilation.prepare_on_worker();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while session.caches[1].dilation.seam_crossings().is_none() {
            assert!(std::time::Instant::now() < deadline, "the padding map never became ready");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let across = state.plan(&session, 1, 0, CompositeAvailability::default(), None, 0).unwrap();
        let settled = state.plan(&session, 1, 0, CompositeAvailability::default(), None, 0).unwrap();

        assert!(across.is_some(), "the ready map draws the set again across seams");
        assert!(settled.is_none(), "then the display is current");
        let halved = state.plan(&session, 1, 1, CompositeAvailability::default(), None, 0);
        assert!(matches!(halved, Ok(Some(_))), "a halved display pads across seams on the GPU too");

        let original = Arc::downgrade(&session.caches[1].dilation.seam_crossings().unwrap());
        drop((across, halved));
        execute(&mut session, "textureSet.settings", &json!({"ts":1,"uvPadding":"2d"})).unwrap();
        let disabled = CompositeAvailability { reason: "CPU selected", temporarily_hidden: false };
        assert!(state.plan(&session, 1, 1, disabled, None, 0).is_err());

        assert!(original.upgrade().is_none(), "an idle compositor must release the old seam list when the set stops using it");
    }

    /// The crate's first two material sets of 256² texels padded as `paddings` say, each with a fill, their padding maps
    /// not built, and a single worker thread that runs nothing until the closure it installs returns
    #[cfg(not(target_arch = "wasm32"))]
    fn seam_padded_sets_and_one_worker(paddings: [&str; 2]) -> (Session, GpuLink, rayon::ThreadPool) {
        let mut session = Session::new_project("seams", primitives::crate_scene().unwrap(), "builtin:crate", None, 256).unwrap();
        for (ts, padding) in paddings.into_iter().enumerate() {
            execute(&mut session, "layer.add.fill", &json!({"ts":ts,"color":[1.0,0.0,0.0]})).unwrap();
            execute(&mut session, "textureSet.settings", &json!({"ts":ts,"uvPadding":padding})).unwrap();
            assert!(!session.caches[ts].dilation.is_ready(), "the test needs the padding map of set {ts} unbuilt");
            assert_eq!(session.caches[ts].dilation.needs_seam_padding(), padding == "3d", "the test needs set {ts} padded as {padding}");
        }

        // The scene the link already knows, so the next frame resets nothing and the maps stay unbuilt
        let mut link = link();
        link.mesh_id = session.mesh_id;
        link.sets = session.doc.project.texture_sets.iter().map(|texture_set| (texture_set.size(), texture_set.material)).collect();
        link.compositors = link.sets.iter().map(|_| SetCompositor::default()).collect();
        link.gpu_composite_enabled = true;
        (session, link, rayon::ThreadPoolBuilder::new().num_threads(1).build().unwrap())
    }

    /// Sets the GPU refuses (here after a failed composite) do not each start a padding map: the CPU loop prepares one at a time
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn sets_the_gpu_refuses_do_not_start_their_padding_maps_together() {
        let (mut session, mut link, worker) = seam_padded_sets_and_one_worker(["3d", "3d"]);

        // A set whose last composite failed is refused until its material changes
        for (ts, compositor) in link.compositors.iter_mut().enumerate() {
            let cache = &session.caches[ts];
            compositor.failed_key = Some(CompositeKey { mesh: session.mesh_id, revision: cache.material_revision, size: cache.size, shift: 0 });
        }

        // The frame's CPU compositing of the refused sets would build their maps at once, so only the planning runs
        worker.install(|| {
            link.plan_gpu_composites(&mut session, 0, false, false, &mut SceneSync::default(), 0.0);

            let building = session.caches.iter().filter(|cache| cache.dilation.is_building()).count();
            assert_eq!(building, 0, "the GPU planning started the padding maps of sets it refuses");
        });
    }

    /// A set whose padding is replaced while its map builds (its UV padding mode changed and back) does not
    /// start a second map beside the one still being built
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_replaced_padding_still_holds_back_the_next_map() {
        let (mut session, mut link, worker) = seam_padded_sets_and_one_worker(["3d", "3d"]);

        worker.install(|| {
            session.caches[0].dilation.prepare_on_worker();
            execute(&mut session, "textureSet.settings", &json!({"ts":0,"uvPadding":"2d"})).unwrap();
            execute(&mut session, "textureSet.settings", &json!({"ts":0,"uvPadding":"3d"})).unwrap();
            assert!(session.caches[0].dilation.needs_seam_padding() && !session.caches[0].dilation.is_building(), "the test needs the replacement unbuilt");

            link.plan_gpu_composites(&mut session, 0, false, false, &mut SceneSync::default(), 0.0);

            assert!(link.cpu_padding_pending(), "the GPU set still waits for its map");
            let building = session.caches.iter().filter(|cache| cache.dilation.is_building()).count();
            assert_eq!(building, 0, "a map started while the replaced padding's worker was still building");
        });
    }

    /// A padding map already being built, as the CPU loop starts one, holds back the map of a set the GPU draws
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_padding_map_in_the_making_holds_back_the_next_one() {
        let (mut session, mut link, worker) = seam_padded_sets_and_one_worker(["2d", "3d"]);

        worker.install(|| {
            session.caches[0].dilation.prepare_on_worker();
            link.sync(&mut session, None, None, 0, 0.0);

            assert!(session.caches[0].dilation.is_building(), "the test needs the first map in the making");
            assert!(!session.caches[1].dilation.is_building(), "a second map started while the first was being built");
            assert!(link.cpu_padding_pending(), "the GPU set still waits for its map");
        });
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn pending_underlay_does_not_keep_the_gpu_mask_view_busy() {
        let mut session = Session::new_project("Mask view", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
        execute(&mut session, "layer.add.paint", &json!({})).unwrap();
        execute(&mut session, "mask.add.black", &json!({})).unwrap();
        let layer = session.selected_layer().unwrap();
        let mut link = link();
        link.gpu_composite_enabled = true;
        link.sync(&mut session, None, None, 0, 0.0);
        let cache = &session.caches[0];
        let key = CompositeKey { mesh: session.mesh_id, revision: cache.material_revision, size: cache.size, shift: 0 };
        let worker = rayon::ThreadPoolBuilder::new().num_threads(1).build().unwrap();

        worker.install(|| {
            underlay::Underlay::material(&mut link.compositors[0].underlay, &session, 0, (layer, &[]), key, 1 << 20);
            assert!(link.display_pending(&session), "the material underlay is pending");

            let mask = link.sync(&mut session, Some(AuxView::Mask(layer)), None, 0, 0.0);

            assert!(mask.composites.iter().any(|submission| submission.program.is_mask_preview()));
            assert!(mask.release_paint_tiles, "the mask view frees the tiles of a finished stroke");
            assert!(!link.display_pending(&session), "material work cannot keep the mask display pending");
        });
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn pending_underlay_is_released_when_suffix_compilation_fails() {
        use texturecraft_engine::core::{LayerKind, Procedural, ProceduralKind, Projection, Source};

        let mut session = Session::new_project("Rejected suffix", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
        execute(&mut session, "layer.add.fill", &json!({})).unwrap();
        execute(&mut session, "layer.add.paint", &json!({})).unwrap();
        let paint = session.selected_layer().unwrap();
        execute(&mut session, "layer.add.fill", &json!({})).unwrap();
        let upper = session.selected_layer().unwrap();
        let LayerKind::Fill(fill) = &mut session.doc.project.layer_mut(upper).unwrap().kind else { panic!("expected a fill layer") };
        fill.projection = Projection::Uv { scale: [32_768.0; 2], rotation: 0.0, offset: [0.0; 2] };
        fill.sources.insert(
            Channel::BaseColor,
            Source::Procedural { pattern: Procedural::new(ProceduralKind::Checker), low: [0.0; 3], high: [1.0; 3], ramp: Vec::new() },
        );
        execute(&mut session, "layer.select", &json!({"layer": paint.0})).unwrap();
        let cache = &session.caches[0];
        let key = CompositeKey { mesh: session.mesh_id, revision: cache.material_revision, size: cache.size, shift: 0 };
        let mut state = SetCompositor::default();
        underlay::Underlay::material(&mut state.underlay, &session, 0, (paint, &session.doc.project.texture_sets[0].stack[..1]), key, 1 << 20);

        assert!(state.underlay.is_some());

        let planned = state.plan(&session, 0, 0, CompositeAvailability::default(), None, 1 << 20);

        assert!(planned.is_err(), "the compositor rejects the upper Checker");
        assert!(state.underlay.is_none(), "an unrenderable suffix cannot use the underlay");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn changing_ao_mixing_updates_the_gpu_display() {
        let Some(mut gpu) = Headless::for_required_tests() else { return };
        let mut session = Session::new_project("ao mixing", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
        session.doc.baked.entry(0).or_default().maps.insert(BakedMap::AmbientOcclusion, Arc::new(vec![0.25]));
        session.doc.baked.get_mut(&0).unwrap().resolution = 1;
        let mut link = link();
        link.gpu_composite_enabled = true;
        let mut ambient = |session: &mut Session| {
            let scene = link.sync(session, None, None, 0, 0.0);
            assert_eq!(scene.composites.len(), 1);
            let (_, errors, _) = scene.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
            assert!(errors.is_empty(), "{errors:?}");
            read_display(&gpu, gpu.renderer.display_textures()[0][DisplayKind::Orm as usize], 64, 64)[0]
        };
        let multiplied = ambient(&mut session);

        execute(&mut session, "textureSet.settings", &json!({"aoMixing":"none"})).unwrap();
        let unmixed = ambient(&mut session);

        assert!(unmixed > multiplied, "baked AO should darken the display only in Multiply mode");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn project_open_and_4k_resize_compose_multiple_sets_on_gpu() {
        use texturecraft_render::{headless::Headless, readback::Readback};

        let Ok(mut headless) = Headless::for_tests() else { return };
        let mut original = Session::new_project("multi-material", primitives::material_ball().unwrap(), "builtin:material_ball", None, 2048).unwrap();
        assert_eq!(original.caches.len(), 2);
        for (ts, color) in [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]].into_iter().enumerate() {
            execute(&mut original, "textureSet.settings", &json!({"ts":ts,"uvPadding":"2d"})).unwrap();
            execute(&mut original, "textureSet.select", &json!({"ts":ts})).unwrap();
            execute(&mut original, "layer.add.fill", &json!({"color":color})).unwrap();
        }
        let mut session = Session::from_project_bytes(&original.to_project_bytes().unwrap()).unwrap();
        drop(original);
        let mut link = link();
        link.gpu_composite_enabled = true;
        link.material_start_preview = false;

        for size in [2048, 4096] {
            if size == 4096 {
                execute(&mut session, "textureSet.resolution", &json!({"ts":0,"resolution":size})).unwrap();
            }
            let scene = link.sync(&mut session, None, None, 0, 0.0);
            let expected: &[usize] = if size == 2048 { &[0, 1] } else { &[0] };
            assert_eq!(scene.composites.iter().map(|submission| submission.ts).collect::<Vec<_>>(), expected);
            assert!(scene.tiles.is_empty());
            assert!(scene.overview.is_none());
            let (recreated, errors, _) = scene.apply_display(&mut headless.renderer, &headless.device, &headless.queue);
            assert!(errors.is_empty(), "{errors:?}");
            record_recreated_uploads(&mut link.recreated.lock().unwrap(), &recreated, &scene);
            headless.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None }).unwrap();
            let textures = headless.renderer.display_textures();
            assert_eq!(textures[0][0].width(), size);
            assert_eq!(textures[1][0].width(), 2048);
            assert_eq!(link.compositor_status().0, "Layers: GPU");
            assert!(!link.display_pending(&session));
        }

        for (ts, color) in [[255, 0, 0, 255], [0, 255, 0, 255]].into_iter().enumerate() {
            let (width, _, rgba) = Readback::blocking(&headless.device, &headless.queue, headless.renderer.display_textures()[ts][0]).unwrap();
            let cache = &session.caches[ts];
            assert_eq!(width, cache.gbuf.width);
            let covered = cache.gbuf.tri.iter().position(|&tri| tri != texturecraft_engine::geom::NO_TRI).unwrap();
            assert_eq!(&rgba[covered * 4..covered * 4 + 4], &color);
        }
        execute(&mut session, "textureSet.select", &json!({"ts":1})).unwrap();
        assert!(link.sync(&mut session, None, None, 0, 0.0).composites.is_empty(), "selection retains all uploaded materials");
        execute(&mut session, "effect.add.filter", &json!({"target":"content","filter":"blur","radius":8})).unwrap();
        let scene = link.sync(&mut session, None, None, 0, 0.0);
        assert_eq!(scene.composites.len(), 1);
        assert_eq!(scene.composites[0].ts, 1, "only the blurred set needs to be recomposited");
        assert_eq!(link.compositor_status().0, "Layers: GPU");

        // A failed GPU submission for the second set leaves the first on the GPU
        scene.composites[0].failed.store(true, Ordering::Release);
        let _ = session.caches[1].dilation.source(0, 0);
        let before = session.caches[0].revision;
        let scene = link.sync(&mut session, None, None, 0, 0.0);
        assert_eq!(link.compositor_status().0, "Layers: GPU + CPU");
        assert!(scene.composites.is_empty());
        assert!(!scene.tiles.is_empty());
        assert!(scene.tiles.iter().all(|(ts, ..)| *ts == 1));
        assert_eq!(session.caches[0].revision, before, "GPU sets skip desktop CPU composition");
        assert!(session.log.iter().any(|entry| entry.message.contains("Layers: CPU for texture set 2")));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn every_builtin_material_uses_gpu_layers() {
        let mut rejected = Vec::new();
        for material in texturecraft_engine::materials::MATERIALS {
            let mut session = Session::new_project("Material shelf", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
            if material.id == "moss" {
                // Adding sheen must keep an existing stack on the GPU
                for _ in 0..32 {
                    execute(&mut session, "layer.add.fill", &json!({"color": [0.12, 0.19, 0.06]})).unwrap();
                }
            }
            execute(&mut session, "material.apply", &json!({"material": material.id})).unwrap();
            let mut link = link();
            link.gpu_composite_enabled = true;
            let update = link.sync(&mut session, None, None, 0, 0.0);
            let (status, reason) = link.compositor_status();

            // Planned on the GPU is what counts here; each GPU path's pixels are its oracle tests'
            if status != "Layers: GPU" || update.composites.len() != 1 || !update.tiles.is_empty() {
                rejected.push(format!("{}: {status} ({reason})", material.id));
            }
        }
        assert!(rejected.is_empty(), "built-in materials fell back to CPU: {rejected:#?}");
    }

    #[cfg(not(target_arch = "wasm32"))]
    /// Plan `session`'s view as the viewport does (the mask view of `aux`): Err unless the GPU
    /// composites it, with no CPU tiles and nothing left to the CPU's aux upload.
    fn plan_library_preview(link: &mut GpuLink, session: &mut Session, aux: Option<AuxView>) -> Result<(), String> {
        let ts = session.ts();
        let update = link.sync(session, aux, None, 0, 0.0);
        let mask = matches!(aux, Some(AuxView::Mask(_)));
        let expected_status = if mask { "Mask: GPU" } else { "Layers: GPU" };
        let (status, reason) = link.compositor_status();
        let uses_expected_route = status == expected_status
            && update
                .composites
                .iter()
                .any(|submission| submission.ts == ts && submission.program.is_mask_preview() == mask && !submission.program.is_neutral())
            && update.tiles.is_empty()
            && update.aux.iter().all(|(set, ..)| *set != ts);
        if uses_expected_route { Ok(()) } else { Err(format!("{status} ({reason}); expected a non-neutral {expected_status} update")) }
    }

    /// The mask view of `layer` on the baked sample as the viewport shows it: planned on the GPU,
    /// submitted through `SceneSync::apply_display`, and read back from the aux texture; it must
    /// show visible coverage and match the CPU's mask view (the GPU's own rounding aside).
    #[cfg(not(target_arch = "wasm32"))]
    fn assert_submitted_mask_view_matches_the_cpu(session: &mut Session, layer: LayerId, label: &str) {
        use texturecraft_render::readback::Readback;
        const CLOSE_LEVELS: u8 = 2;
        const FLIPPED_SHARE: usize = 200;

        let Some(mut gpu) = Headless::for_required_tests() else { return };
        let mut link = link();
        link.gpu_composite_enabled = true;
        session.view = ViewMode::Mask(layer);
        let update = link.sync(session, Some(AuxView::Mask(layer)), None, 0, 0.0);
        let planned = update
            .composites
            .iter()
            .any(|submission| submission.ts == session.ts() && submission.program.is_mask_preview() && !submission.program.is_neutral());
        assert!(planned && link.compositor_status().0 == "Mask: GPU", "{label}: {:?}", link.compositor_status());
        if let Some((mesh, id)) = &update.mesh {
            gpu.renderer.set_mesh(&gpu.device, &gpu.queue, mesh, *id);
        }

        let (_, errors, _) = update.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);

        assert!(errors.is_empty(), "{label}: {errors:?}");
        let texture = gpu.renderer.aux_texture(session.ts()).unwrap_or_else(|| panic!("{label}: no mask texture"));
        let (width, height, rgba) = Readback::blocking(&gpu.device, &gpu.queue, texture).unwrap_or_else(|| panic!("{label}: mask readback"));
        let expected = session.mask_view_rgba(layer, (width, height)).unwrap_or_else(|| panic!("{label}: no CPU mask view"));
        let actual = rgba.as_chunks::<4>().0;
        let visible = actual.iter().filter(|[gray, ..]| *gray > 8).count();
        assert!(visible * 100 >= actual.len(), "{label}: only {visible} of {} texels show the mask", actual.len());
        assert!(actual.iter().any(|texel| texel[0] != actual[0][0]), "{label}: the mask view is flat");
        let differing = actual.iter().zip(expected.as_chunks::<4>().0).filter(|(gpu, cpu)| gpu[0].abs_diff(cpu[0]) > CLOSE_LEVELS).count();
        assert!(differing * FLIPPED_SHARE <= actual.len(), "{label}: {differing} of {} texels differ from the CPU", actual.len());
    }

    /// A real smart mask preset applied to a layer's mask as the shelf does shows on the GPU
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_smart_mask_preset_renders_its_mask_view_on_the_gpu() {
        const SIZE: u32 = 128;
        let mut session = texturecraft_engine::sample_session(SIZE, SIZE).unwrap();
        session.active_set = 1;
        execute(&mut session, "material.apply", &json!({"material": "gold_polished"})).unwrap();
        let layer = session.selected_layer().unwrap();

        execute(&mut session, "mask.smart.apply", &json!({"name": "dust_top", "layer": layer.0})).unwrap();

        assert_submitted_mask_view_matches_the_cpu(&mut session, layer, "dust_top smart mask");
    }

    /// A Dirt generator on the earlier model (its level, softness and noise given, as projects saved
    /// before the reference app's controls have them) added to a black mask through the control
    /// protocol shows on the GPU; a default generator starts on those controls, which compose on
    /// the CPU
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_earlier_model_dirt_generator_renders_its_mask_view_on_the_gpu() {
        const SIZE: u32 = 128;
        let mut session = texturecraft_engine::sample_session(SIZE, SIZE).unwrap();
        session.active_set = 1;
        execute(&mut session, "material.apply", &json!({"material": "gold_polished"})).unwrap();
        let layer = session.selected_layer().unwrap();
        execute(&mut session, "mask.add.black", &json!({"layer": layer.0})).unwrap();

        let earlier = texturecraft_engine::core::Generator::new(texturecraft_engine::core::GeneratorKind::Dirt);
        let params = json!({"target": "mask", "layer": layer.0, "generator": "Dirt", "level": earlier.level, "softness": earlier.softness, "noise": earlier.noise_amount});
        execute(&mut session, "effect.add.generator", &params).unwrap();

        assert_submitted_mask_view_matches_the_cpu(&mut session, layer, "earlier-model Dirt generator");
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn set_island_padding(session: &mut Session) {
        for set in 0..session.set_count() {
            execute(session, "textureSet.settings", &json!({"ts": set, "uvPadding": "2d"})).unwrap();
        }
    }

    /// Checks material and mask routing on the baked sample with GPU-supported island padding.
    /// Default generators that require the CPU must report the reason in the mask view.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn builtin_library_and_default_generators_composite_on_the_gpu_on_the_baked_sample() {
        use texturecraft_engine::{core::GeneratorKind, materials::MATERIALS, smart_masks::SMART_MASKS};

        const SIZE: u32 = 256;
        let mut session = texturecraft_engine::sample_session(SIZE, SIZE).unwrap();
        set_island_padding(&mut session);

        execute(&mut session, "layer.add.fill", &json!({"color": [1.0, 0.0, 1.0], "roughness": 0.123})).unwrap();
        let mut link = link();
        link.gpu_composite_enabled = true;
        plan_library_preview(&mut link, &mut session, None).unwrap();

        let mut failures = Vec::new();
        for material in MATERIALS {
            execute(&mut session, "material.apply", &json!({"material": material.id})).unwrap();
            if let Err(reason) = plan_library_preview(&mut link, &mut session, None) {
                failures.push(format!("{}: {reason}", material.id));
            }
            session.undo().unwrap();
        }

        // The pedestal has edges, cavities and differently oriented faces
        session.active_set = 1;
        execute(&mut session, "material.apply", &json!({"material": "gold_polished"})).unwrap();
        let layer = session.selected_layer().unwrap();

        // The mask composes on the GPU, in the material and in the mask view
        let mut check_mask = |session: &mut Session, name: &str| {
            session.view = ViewMode::Material;
            if let Err(reason) = plan_library_preview(&mut link, session, None) {
                failures.push(format!("{name} on the material: {reason}"));
            }
            session.view = ViewMode::Mask(layer);
            if let Err(reason) = plan_library_preview(&mut link, session, Some(AuxView::Mask(layer))) {
                failures.push(format!("{name} in the mask view: {reason}"));
            }
        };
        for mask in SMART_MASKS {
            execute(&mut session, "mask.smart.apply", &json!({"name": mask.id, "layer": layer.0})).unwrap();
            check_mask(&mut session, mask.id);
        }

        // Every default generator composes on the GPU
        for generator in GeneratorKind::ALL {
            execute(&mut session, "mask.remove", &json!({"layer": layer.0})).unwrap();
            execute(&mut session, "mask.add.black", &json!({"layer": layer.0})).unwrap();
            let name = format!("{generator:?}");
            execute(&mut session, "effect.add.generator", &json!({"target": "mask", "layer": layer.0, "generator": name})).unwrap();
            check_mask(&mut session, &name);
        }

        // A generator the GPU does not evaluate as the CPU does (a wear level that is not a number) composes on the CPU, saying why
        let effects = &mut session.doc.project.layer_mut(layer).unwrap().mask.as_mut().unwrap().effects;
        if let Some(texturecraft_engine::core::EffectKind::Generator(generator)) = effects.last_mut().map(|effect| &mut effect.kind) {
            *generator = texturecraft_engine::core::Generator::new(GeneratorKind::Dirt);
            generator.wear.as_mut().unwrap().level = f32::NAN;
        }
        session.touched();
        session.view = ViewMode::Mask(layer);
        link.sync(&mut session, Some(AuxView::Mask(layer)), None, 0, 0.0);
        assert_eq!(link.compositor_status(), ("Mask: CPU", "A mask generator uses CPU compositing."));

        assert!(failures.is_empty(), "GPU library sweep errors: {failures:#?}");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn moss_and_leather_display_procedurals_and_sheen_on_gpu() {
        use texturecraft_render::{headless::Headless, readback::Readback};

        let Ok(mut gpu) = Headless::for_tests() else { return };
        for (material, kind) in [("moss", DisplayKind::Sheen), ("leather", DisplayKind::BaseColor)] {
            let mut session = Session::new_project("Material shelf", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
            execute(&mut session, "material.apply", &json!({"material": material})).unwrap();
            let mut link = link();
            link.gpu_composite_enabled = true;
            let update = link.sync(&mut session, None, None, 0, 0.0);
            assert_eq!(link.compositor_status().0, "Layers: GPU", "{material}: {}", link.compositor_status().1);
            let (_, errors, _) = update.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
            assert!(errors.is_empty(), "{material}: {errors:?}");
            session.update();

            let (width, height, bytes) = Readback::blocking(&gpu.device, &gpu.queue, gpu.renderer.display_textures()[0][kind as usize]).unwrap();
            assert_eq!((width, height), (128, 128), "{material}: full-resolution material texture");
            let cpu = display_tile_bytes(&session.caches[0].composite, &Default::default(), AoMixing::Multiply, kind, 0, 0, 0);
            for (x, y) in [(9, 7), (12, 21), (33, 55), (47, 15)] {
                let actual = &bytes[(y * width as usize + x) * 4..][..4];
                let expected = &cpu[(y * 64 + x) * 4..][..4];
                assert!(actual.iter().zip(expected).all(|(a, b)| a.abs_diff(*b) <= 2), "{material}: {actual:?} vs {expected:?}");
            }
            if material == "moss" {
                assert!(bytes.as_chunks::<4>().0.iter().any(|p| p[3] > 0), "Moss has visible sheen");
            } else {
                assert!(bytes.as_chunks::<4>().0.iter().any(|p| p != &bytes[..4]), "Leather has visible procedural grain");
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn gpu_layers_pack_the_extended_material_channels() {
        use texturecraft_render::{headless::Headless, readback::Readback};

        let mut session = Session::new_project("Material channels", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
        execute(&mut session, "layer.add.fill", &json!({})).unwrap();
        for (channel, color) in [
            (Channel::Specular, [0.05, 0.20, 0.65]),
            (Channel::Glossiness, [0.24; 3]),
            (Channel::Emissive, [0.12, 0.28, 0.67]),
            (Channel::ScatterWeight, [0.47; 3]),
            (Channel::CoatWeight, [0.72; 3]),
            (Channel::CoatRoughness, [0.36; 3]),
            (Channel::AnisotropyLevel, [0.64; 3]),
            (Channel::AnisotropyAngle, [0.81; 3]),
            (Channel::SheenColor, [0.11, 0.25, 0.39]),
            (Channel::SheenWeight, [0.44; 3]),
            (Channel::SheenRoughness, [0.17; 3]),
            (Channel::CoatNormal, [0.25, 0.75, 0.85]),
            (Channel::Transmission, [0.57; 3]),
        ] {
            execute(&mut session, "textureSet.channel.add", &json!({"channel": channel.id()})).unwrap();
            execute(&mut session, "layer.fill.set", &json!({"channel": channel.id(), "color": color})).unwrap();
        }

        let mut link = link();
        link.gpu_composite_enabled = true;
        let update = link.sync(&mut session, None, None, 0, 0.0);
        assert_eq!(link.compositor_status().0, "Layers: GPU", "{}", link.compositor_status().1);
        let Ok(mut gpu) = Headless::for_tests() else { return };
        let (_, errors, _) = update.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
        assert!(errors.is_empty(), "{errors:?}");
        session.update();
        let textures = gpu.renderer.display_textures();
        for kind in DisplayKind::ALL {
            if kind == DisplayKind::BaseColor {
                continue;
            }

            let (width, height, actual) = Readback::blocking(&gpu.device, &gpu.queue, textures[0][kind as usize]).unwrap();
            assert_eq!((width, height), (128, 128), "{kind:?}");
            let expected = display_tile_bytes(&session.caches[0].composite, &Default::default(), AoMixing::Multiply, kind, 0, 0, 0);
            let stride = kind.bytes_per_texel();
            let (x, y) = (9, 15);
            let actual = &actual[(y * width as usize + x) * stride..][..stride];
            let expected = &expected[(y * 64 + x) * stride..][..stride];
            assert_eq!(actual, expected, "{kind:?}");
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn built_in_sample_composes_both_smart_materials_on_gpu_after_open_and_resize() {
        use texturecraft_render::{headless::Headless, readback::Readback};

        let mut session = Session::closed().unwrap();
        execute(&mut session, "project.sample", &json!({})).unwrap();
        set_island_padding(&mut session);

        assert_eq!(session.caches.len(), 2);
        let mut link = link();
        link.gpu_composite_enabled = true;
        link.material_start_preview = false;
        let mut headless = Headless::for_tests().ok();
        let opened = std::time::Instant::now();

        // The sample's own size; the resolution change below exercises the resize
        {
            let size = 2048;
            let started = std::time::Instant::now();
            let update = link.sync(&mut session, None, None, 0, 0.0);
            let planned: Vec<_> = update.composites.iter().map(|submission| submission.ts).collect();
            assert_eq!(planned, [0, 1], "{}", link.compositor_status().1);
            assert!(update.tiles.is_empty());
            assert_eq!(link.compositor_status().0, "Layers: GPU");
            if let Some(gpu) = &mut headless {
                let (reset, errors, _) = update.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
                assert!(errors.is_empty(), "{errors:?}");
                record_recreated_uploads(&mut link.recreated.lock().unwrap(), &reset, &update);
                gpu.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None }).unwrap();
                let textures = gpu.renderer.display_textures();
                assert_eq!(textures[0][0].width(), size);
                assert_eq!(textures[0][2].width(), size, "baked normals reach the GPU display");
                assert_eq!(textures[1][0].width(), 2048);
                println!("{size}: {:?} on {}", started.elapsed(), gpu.adapter_name);
            }
            assert!(!link.display_pending(&session));
        }
        if let Some(gpu) = &mut headless {
            for ts in 0..2 {
                let (width, _, rgba) = Readback::blocking(&gpu.device, &gpu.queue, gpu.renderer.display_textures()[ts][0]).unwrap();
                let cache = &session.caches[ts];
                assert_eq!(width, cache.gbuf.width);
                let mut samples =
                    cache.gbuf.tri.iter().enumerate().step_by(101).filter(|(_, tri)| **tri != texturecraft_engine::geom::NO_TRI).map(|(i, _)| rgba[i * 4]);
                let first = samples.next().unwrap();
                assert!(samples.any(|red| red != first), "visible smart-material variation in set {ts}");
                execute(&mut session, "textureSet.resolution", &json!({"ts":ts,"resolution":128})).unwrap();
            }

            // Compare a few baked and generated sample pixels at 128²
            let update = link.sync(&mut session, None, None, 0, 0.0);
            let (_, errors, _) = update.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
            assert!(errors.is_empty(), "{errors:?}");
            session.update();
            for ts in 0..2 {
                let cache = &session.caches[ts];
                let indices: Vec<_> = cache
                    .gbuf
                    .tri
                    .iter()
                    .enumerate()
                    .step_by(101)
                    .filter_map(|(index, &tri)| (tri != texturecraft_engine::geom::NO_TRI).then_some(index))
                    .collect();
                let tiles = [(0, 0), (0, 1), (1, 0), (1, 1)];
                for (map, kind) in DisplayKind::ALL.into_iter().take(3).enumerate() {
                    let (width, _, bytes) = Readback::blocking(&gpu.device, &gpu.queue, gpu.renderer.display_textures()[ts][map]).unwrap();
                    assert_eq!(width, 128);
                    let cpu: BTreeMap<_, _> = tiles
                        .into_iter()
                        .map(|(x, y)| ((x, y), display_tile_bytes(&cache.composite, session.baked(ts).unwrap(), AoMixing::Multiply, kind, x, y, 0)))
                        .collect();
                    let stride = kind.bytes_per_texel();
                    let compare = |i: usize| {
                        let (x, y) = (i % 128, i / 128);
                        let local = (y % 64 * 64 + x % 64) * stride;
                        let cpu = &cpu[&((x / 64) as u32, (y / 64) as u32)][local..local + stride];
                        let gpu = &bytes[i * stride..(i + 1) * stride];
                        match kind {
                            DisplayKind::Normal => u16::from_le_bytes([cpu[4], cpu[5]]).abs_diff(u16::from_le_bytes([gpu[4], gpu[5]])) <= 2,
                            DisplayKind::Orm => cpu[0].abs_diff(gpu[0]) <= 1,
                            _ => cpu[..3].iter().zip(gpu).all(|(a, b)| a.abs_diff(*b) <= 8),
                        }
                    };
                    let agreeing = indices.iter().filter(|&&i| compare(i)).count();
                    assert!(agreeing * 20 >= indices.len() * 19, "{kind:?}, set {ts}: {agreeing}/{} covered samples agree", indices.len());
                }
            }
        }
        println!("sample compositing checks completed in {:?}", opened.elapsed());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    #[ignore = "dense native 8K GPU regression; run on an adapter with sufficient VRAM"]
    fn painted_sample_resizes_and_composites_at_4k_and_8k_on_gpu() {
        use texturecraft_engine::{
            bake::Progress,
            texel::{TILE, TILE_AREA},
        };
        use texturecraft_render::{headless::Headless, readback::Readback};

        let Ok(mut gpu) = Headless::for_tests() else { return };
        let name = gpu.adapter_name.to_lowercase();
        if name.contains("llvmpipe") || name.contains("lavapipe") || name.contains("warp") || gpu.device.limits().max_texture_dimension_2d < 8192 {
            return;
        }

        let mut session = Session::closed().unwrap();
        execute(&mut session, "project.sample", &json!({})).unwrap();
        set_island_padding(&mut session);

        let layer = *session.doc.project.texture_sets[0].stack.last().unwrap();
        let paint = session.doc.pixels.layer_mut(layer, Channel::BaseColor, (2048, 2048));
        let red = Arc::new([65535, 0, 0, 65535].repeat(TILE_AREA));
        let blue = Arc::new([0, 0, 65535, 65535].repeat(TILE_AREA));
        for y in 0..paint.tiles_y() {
            for x in 0..paint.tiles_x() {
                paint.set_tile(x, y, Some(if y < paint.tiles_y() / 2 { red.clone() } else { blue.clone() }));
            }
        }
        let mut link = link();
        link.gpu_composite_enabled = true;
        link.material_start_preview = false;

        // A large redraw submits one strip per viewport frame. Waiting on the queue
        // alone finishes that strip but leaves the old display in place.
        fn present(link: &mut GpuLink, session: &mut Session, gpu: &mut Headless, mut frame: SceneSync) {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(180);
            loop {
                let (reset, errors, waiting) = frame.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
                assert!(errors.is_empty(), "{errors:?}");
                record_recreated_uploads(&mut link.recreated.lock().unwrap(), &reset, &frame);
                gpu.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None }).unwrap();
                if !waiting {
                    assert!(frame.composites.iter().all(CompositeSubmission::written));
                    return;
                }
                assert!(std::time::Instant::now() < deadline, "material redraw did not finish");
                frame = link.sync(session, None, None, 0, 0.0);
                assert!(!frame.composites.is_empty(), "lost the pending GPU redraw");
                assert!(frame.tiles.is_empty(), "redraw switched to CPU tiles");
            }
        }

        let initial = link.sync(&mut session, None, None, 0, 0.0);
        present(&mut link, &mut session, &mut gpu, initial);

        for size in [4096, 8192] {
            let started = std::time::Instant::now();
            let task = session.resize_task(0, size).unwrap();
            let out = crate::resize_on_gpu(task, &Progress::new(), &gpu.device, &gpu.queue).unwrap();
            session.apply_resize(out).unwrap();
            let resize = started.elapsed();
            let dimensions = format!("to {size} × {size}:");
            assert!(
                session.log.iter().any(|entry| entry.message.contains(&dimensions) && entry.message.contains("GPU 1 images")),
                "expected one GPU-resampled image at {size} × {size}"
            );
            let paint = session.doc.pixels.layer(layer, Channel::BaseColor).unwrap();
            assert!(paint.bytes() > 64 << 20);
            assert_eq!(paint.get(size / 2, size / 4), [65535, 0, 0, 65535]);
            assert_eq!(paint.get(size / 2, size * 3 / 4), [0, 0, 65535, 65535]);

            use std::time::Instant;
            let started = Instant::now();
            let update = link.sync(&mut session, None, None, 0, 0.0);
            assert_eq!(update.composites.iter().map(|submission| submission.ts).collect::<Vec<_>>(), [0], "{}", link.compositor_status().1);
            assert!(update.tiles.is_empty());
            present(&mut link, &mut session, &mut gpu, update);
            let compose = started.elapsed();
            assert_eq!(link.compositor_status().0, "Layers: GPU");
            assert!(!link.display_pending(&session));
            let (width, height, rgba) = Readback::blocking(&gpu.device, &gpu.queue, gpu.renderer.display_textures()[0][0]).unwrap();
            assert_eq!((width, height), (size, size));
            let cache = &session.caches[0];
            for (rows, color) in [(size / 5..size / 3, [255, 0, 0, 255]), (size * 2 / 3..size * 4 / 5, [0, 0, 255, 255])] {
                let index =
                    rows.flat_map(|y| y * size..(y + 1) * size).find(|&i| cache.gbuf.tri[i as usize] != texturecraft_engine::geom::NO_TRI).unwrap() as usize;
                assert_eq!(&rgba[index * 4..index * 4 + 4], &color);
            }
            println!("painted {size} on {}: resize {resize:?}, GPU composite {compose:?} (document tile edge {TILE})", gpu.adapter_name);
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn gpu_layers_keep_sparse_paint_and_return_to_cpu_when_requested() {
        use texturecraft_render::{headless::Headless, readback::Readback};

        let Ok(mut gpu) = Headless::for_tests() else { return };
        let mut s = procedural_stack(1024);
        use texturecraft_engine::core::{Effect, EffectKind, Filter, Mask, MaskBackground, Projection, Source};
        let masked = s.doc.project.texture_sets[0].stack[1];
        let fill_id = s.doc.project.alloc_id();
        let invert_id = s.doc.project.alloc_id();
        let levels_id = s.doc.project.alloc_id();
        let masked = s.doc.project.layers.get_mut(&masked).unwrap();
        let mut mask = Mask::new(MaskBackground::Black);
        mask.effects.push(Effect::new(
            fill_id,
            EffectKind::Fill { source: Source::Uniform([0.22; 3]), projection: Projection::default(), sampling: Default::default() },
        ));
        mask.effects.push(Effect::new(invert_id, EffectKind::Filter(Filter::Invert)));
        masked.mask = Some(mask);
        masked.content_effects.push(Effect::new(levels_id, EffectKind::Filter(Filter::Clamp { min: 0.05, max: 0.75 })));
        let layer = s.selected_layer().unwrap();
        s.doc.pixels.layer_mut(layer, Channel::BaseColor, (1024, 1024)).set(70, 92, &[65535, 0, 0, 65535]);
        s.doc.pixels.layer_mut(layer, Channel::Height, (1024, 1024)).set(70, 92, &[65535, 65535]);
        execute(&mut s, "tool.material", &json!({"channel":"baseColor", "solo":true, "color":[0.9,0.02,0.02]})).unwrap();

        let mut link = link();
        link.gpu_composite_enabled = true;
        let scene = link.sync(&mut s, None, None, 0, 0.0);
        assert!(!scene.composites.is_empty());
        assert!(scene.tiles.is_empty());
        scene.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
        assert!(!link.compositors[0].failed.load(Ordering::Acquire), "the compute pass ran");
        assert!(!link.display_pending(&s));
        assert!(link.sync(&mut s, None, None, 0, 0.0).composites.is_empty(), "idle frames reuse the material");

        let textures = gpu.renderer.display_textures();
        let (width, height, image) = Readback::blocking(&gpu.device, &gpu.queue, textures[0][0]).unwrap();
        assert_eq!((width, height), (1024, 1024));
        let pixel = ((92 * width + 70) * 4) as usize;
        assert_eq!(&image[pixel..pixel + 4], &[255, 0, 0, 255]);
        assert!(!image[pixel + 4..pixel + 8].starts_with(&[255, 0, 0]), "a one-texel stroke does not spill into the next texel");
        assert_eq!(textures[0][3].width(), 1024, "height has a full-size texture too");

        let dab = Vec2::splat(0.95);
        let dab_pixel = ((972 * width + 972) * 4) as usize;
        let before_dab = image[dab_pixel..dab_pixel + 4].to_vec();
        s.begin_stroke_uv(dab, 1.0).unwrap();
        let scene = link.sync(&mut s, None, None, 0, FRAME_BUDGET_MS);
        assert!(!scene.composites.is_empty());
        assert!(scene.tiles.is_empty(), "live layer compositing stays on the GPU");
        scene.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
        assert!(!link.compositors[0].failed.load(Ordering::Acquire));
        let (_, _, live) = Readback::blocking(&gpu.device, &gpu.queue, gpu.renderer.display_textures()[0][0]).unwrap();
        assert_ne!(&live[dab_pixel..dab_pixel + 4], before_dab);
        assert_eq!(&live[pixel..pixel + 4], &[255, 0, 0, 255], "the regional dispatch leaves distant texels alone");
        assert!(link.sync(&mut s, None, None, 0, FRAME_BUDGET_MS).composites.is_empty(), "an unchanged stroke does not redispatch");
        s.cancel_stroke();
        let restored = link.sync(&mut s, None, None, 0, FRAME_BUDGET_MS);
        restored.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
        let (_, _, cancelled) = Readback::blocking(&gpu.device, &gpu.queue, gpu.renderer.display_textures()[0][0]).unwrap();
        assert_eq!(&cancelled[dab_pixel..dab_pixel + 4], before_dab);
        s.begin_stroke_uv(dab, 1.0).unwrap();
        s.end_stroke().unwrap();
        let mut resumed = false;
        for _ in 0..8 {
            let scene = link.sync(&mut s, None, None, 0, 0.0);
            scene.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
            if !scene.composites.is_empty() {
                resumed = true;
                break;
            }
        }
        assert!(resumed, "the GPU can read committed sparse paint");

        link.prefer_gpu_layers = false;
        let cpu = link.sync(&mut s, None, None, 0, 0.0);
        assert!(cpu.composites.is_empty());
        assert!(link.display_pending(&s) || !cpu.tiles.is_empty());
        link.prefer_gpu_layers = true;
        assert!(!link.sync(&mut s, None, None, 0, 0.0).composites.is_empty());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn solid_fill_hides_the_lower_material_until_its_mask_reveals_it() {
        use texturecraft_render::readback::Readback;
        let Ok(mut gpu) = Headless::for_tests() else { return };
        let mut session = Session::new_project("Fill over blur", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
        execute(&mut session, "layer.add.fill", &json!({"color": [0.85, 0.1, 0.2]})).unwrap();
        execute(&mut session, "effect.add.filter", &json!({"target":"content", "filter":"blur", "intensity":0.3})).unwrap();
        let mut link = link();
        link.gpu_composite_enabled = true;
        let draw = |link: &mut GpuLink, session: &mut Session, gpu: &mut Headless| {
            let scene = link.sync(session, None, None, 0, 0.0);
            let cached = scene.composites[0].program.has_material_below();
            let (_, errors, waiting) = scene.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
            assert!(errors.is_empty(), "fill or mask draw failed: {errors:?}");
            assert!(!waiting, "fill or mask draw is still pending");
            let rgba = Readback::blocking(&gpu.device, &gpu.queue, gpu.renderer.display_textures()[0][0]).unwrap().2;
            (cached, rgba[..4].to_vec())
        };
        let (_, red) = draw(&mut link, &mut session, &mut gpu);
        execute(&mut session, "layer.add.fill", &json!({"color":[0.05, 0.8, 0.25]})).unwrap();
        let (reads_below, green) = draw(&mut link, &mut session, &mut gpu);

        assert!(green[1] > green[0] && red[0] > red[1]);
        assert!(!reads_below, "the solid fill draws independently");
        execute(&mut session, "mask.add.white", &json!({})).unwrap();
        let (reads_below, white_mask) = draw(&mut link, &mut session, &mut gpu);

        assert_eq!(white_mask, green);
        assert!(!reads_below, "an untouched white mask still covers the stack");
        execute(&mut session, "tool.material", &json!({"maskValue":0.0})).unwrap();
        session.begin_stroke_uv([0.5, 0.5].into(), 1.0).unwrap();
        session.end_stroke().unwrap();
        let (reads_below, _) = draw(&mut link, &mut session, &mut gpu);

        assert!(reads_below, "a painted fill mask can use the lower material cache");
        execute(&mut session, "edit.undo", &json!({})).unwrap();
        execute(&mut session, "mask.invertBackground", &json!({})).unwrap();
        let (_, black_mask) = draw(&mut link, &mut session, &mut gpu);

        assert_eq!(black_mask, red);
    }

    /// A soloed layer composites on the GPU from the isolated copy the CPU draws: the stack with
    /// every other layer hidden (a folder's siblings too, an instance's source kept), with Ignore
    /// Mask its own mask switched off, and the mask view stays the document's.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_soloed_layer_composites_on_the_gpu_like_the_stack_with_the_others_hidden() {
        use texturecraft_engine::core::{Effect, EffectKind, Fill, Layer, LayerKind, Mask, MaskBackground, Projection, Source};
        use texturecraft_render::{headless::Headless, readback::Readback};

        let Ok(mut gpu) = Headless::for_tests() else { return };
        let render = |gpu: &mut Headless, session: &mut Session, aux: Option<AuxView>| {
            let mut link = link();
            link.gpu_composite_enabled = true;
            let scene = link.sync(session, aux, None, 0, 0.0);
            assert!(!scene.composites.is_empty(), "the view composites on the GPU");
            scene.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
            let texture = if aux.is_some() { gpu.renderer.aux_texture(0).unwrap() } else { gpu.renderer.display_textures()[0][0] };
            Readback::blocking(&gpu.device, &gpu.queue, texture).unwrap().2
        };
        let half_mask = |session: &mut Session| {
            let mut mask = Mask::new(MaskBackground::Black);
            let fill = EffectKind::Fill { source: Source::Uniform([0.5; 3]), projection: Projection::default(), sampling: Default::default() };
            mask.effects.push(Effect::new(session.doc.project.alloc_id(), fill));
            mask
        };

        // Exercise solo selection across a masked fill, folder and instance
        let build = || {
            let mut session = Session::new_project("Solo", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
            for color in [[0.7, 0.5, 0.4], [0.35, 0.6, 0.75]] {
                execute(&mut session, "layer.add.fill", &json!({"color": color, "opacity": 0.6})).unwrap();
            }
            let stack = session.doc.project.texture_sets[0].stack.clone();
            let first = *stack.iter().find(|id| matches!(session.doc.project.layers[*id].kind, LayerKind::Fill(_))).unwrap();
            let mask = half_mask(&mut session);
            session.doc.project.layers.get_mut(&first).unwrap().mask = Some(mask);
            let project = &mut session.doc.project;
            let folder = project.alloc_id();
            project.insert_layer(0, Layer::new(folder, "Folder", LayerKind::folder(), &[Channel::BaseColor]), None, false).unwrap();
            let inner = project.alloc_id();
            let fill = Fill { sources: [(Channel::BaseColor, Source::Uniform([0.2, 0.7, 0.4]))].into(), ..Default::default() };
            project.insert_layer(0, Layer::new(inner, "Inner", LayerKind::Fill(fill), &[Channel::BaseColor]), Some(folder), true).unwrap();
            let instance = project.alloc_id();
            project.insert_layer(0, Layer::new(instance, "Instance", LayerKind::Instance { source: first }, &[Channel::BaseColor]), None, false).unwrap();
            let mask = half_mask(&mut session);
            session.doc.project.layers.get_mut(&inner).unwrap().mask = Some(mask);
            (session, [first, folder, inner, instance])
        };
        let (_, [first, folder, inner, instance]) = build();
        let whole = render(&mut gpu, &mut build().0, None);

        // (soloed layer, Ignore Mask, the top-level layers left visible, the mask it switches off)
        let cases = [
            (first, false, vec![first], None),
            (first, true, vec![first], Some(first)),
            (inner, false, vec![folder], None),
            (instance, false, vec![instance, first], None),
        ];
        for (layer, ignore_mask, shown, unmasked) in cases {
            let (mut soloed, _) = build();
            soloed.set_solo(Some(texturecraft_engine::Solo { layer, ignore_mask }));
            let solo = render(&mut gpu, &mut soloed, None);

            let (mut hidden, _) = build();
            for id in hidden.doc.project.texture_sets[0].stack.clone().into_iter().filter(|id| !shown.contains(id)) {
                hidden.doc.project.layers.get_mut(&id).unwrap().visible = false;
            }
            if let Some(mask) = unmasked.and_then(|id| hidden.doc.project.layers.get_mut(&id).unwrap().mask.as_mut()) {
                mask.enabled = false;
            }
            assert_eq!(solo, render(&mut gpu, &mut hidden, None), "solo {layer:?}, ignore mask {ignore_mask}: the soloed layer alone");
            assert_ne!(solo, whole);
        }

        // The mask view reads the document's mask, soloed or not
        let (mut soloed, _) = build();
        soloed.set_solo(Some(texturecraft_engine::Solo { layer: inner, ignore_mask: true }));
        assert_eq!(render(&mut gpu, &mut soloed, Some(AuxView::Mask(inner))), render(&mut gpu, &mut build().0, Some(AuxView::Mask(inner))));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn gpu_compositing_retries_after_editing_a_failed_material() {
        let mut session = procedural_stack(128);
        let mut link = link();
        link.gpu_composite_enabled = true;
        let first = link.sync(&mut session, None, None, 0, 0.0);
        let failed = first.composites[0].failed.clone();
        failed.store(true, Ordering::Release);
        for _ in 0..2 {
            assert!(link.sync(&mut session, None, None, 0, 0.0).composites.is_empty());
            assert_eq!(link.compositor_status(), ("Layers: CPU", GPU_COMPOSITE_REFUSED));
        }

        execute(&mut session, "layer.add.fill", &json!({"color": [0.45, 0.15, 0.35]})).unwrap();
        let updated = link.sync(&mut session, None, None, 0, 0.0);
        assert!(!updated.composites.is_empty(), "editing the failed material gives the GPU a fresh attempt");
        failed.store(true, Ordering::Release);
        assert_eq!(link.compositor_status().0, "Layers: GPU", "a stale completion cannot reject the updated material");
    }

    /// A set the GPU composites gets its material overview from the composite device on a
    /// worker thread: the frame that asks for it does not wait, the overview that arrives
    /// matches the CPU composite at the texels the GPU reads (UV islands padded as on the CPU),
    /// and it never replaces a composite that reached the set first
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_gpu_set_overview_composites_on_the_device_off_the_ui_thread() {
        use texturecraft_engine::compose::tile_bytes;
        use texturecraft_engine::texel::TILE;

        let Some(mut gpu) = Headless::for_required_tests() else { return };
        let device = Arc::new(HeadlessPreviews::new(&gpu));
        let size = 1024;
        let build = || {
            let mut mesh = primitives::plane(1.0, 1);
            for uv in &mut mesh.uvs {
                *uv = *uv * 0.5 + Vec2::splat(0.25);
            }
            let mut session = Session::new_project("overview", mesh, "builtin:plane", None, size).unwrap();
            execute(&mut session, "layer.add.fill", &json!({"color": [1.0, 0.0, 0.0]})).unwrap();
            execute(&mut session, "layer.add.paint", &json!({})).unwrap();
            let layer = session.selected_layer().unwrap();
            let paint = session.doc.pixels.layer_mut(layer, Channel::BaseColor, (size, size));
            for y in 0..size {
                for x in 0..size {
                    let value = ((x * 131 + y * 61) % size * 65535 / size) as u16;
                    paint.set(x, y, &[value, 65535 - value, 20000, 65535]);
                }
            }
            session
        };
        let mut session = build();
        let mut overviews = link();
        overviews.gpu_composite_enabled = true;
        overviews.composite_device = Some(device.clone());

        // A view that composites no layers on the GPU (the mesh map) keeps the set on the CPU
        let view = Some(AuxView::MeshMap(BakedMap::AmbientOcclusion));
        let first = overviews.sync(&mut session, view, None, 0, 0.0);
        assert!(first.overview.is_none() && first.tiles.is_empty(), "the frame that asks for the overview does not wait for it, its tiles do");
        assert!(overviews.overview_job.is_some());
        let mut late = None;
        for _ in 0..6000 {
            std::thread::sleep(std::time::Duration::from_millis(5));
            let scene = overviews.sync(&mut session, view, None, 0, 0.0);
            if scene.overview.is_some() {
                late = Some(scene);
                break;
            }

            assert!(scene.tiles.is_empty(), "the set's tiles wait for its overview");
        }
        let late = late.expect("the overview arrives");
        assert!(late.late_overview && device.composited.load(Ordering::Relaxed) > 0, "the overview comes from the device");

        // The CPU composite at full size, at every overview texel's set texel
        let (ts, overview) = late.overview.as_ref().unwrap();
        assert_eq!((*ts, overview.size), (0, (size / 8, size / 8)));
        let mut cpu = build();
        cpu.update();
        let cache = &cpu.caches[0];
        let empty = Default::default();
        let ao_mixing = cpu.doc.project.texture_sets[0].ao_mixing;
        let padding = texturecraft_engine::session::DISPLAY_PADDING;
        let island = size / 4 - padding..size * 3 / 4 + padding;
        for (kind, map) in &overview.maps {
            let stride = kind.bytes_per_texel();
            let (mut differing, mut compared) = (0, 0);
            for y in 0..size / 8 {
                for x in 0..size / 8 {
                    let (sx, sy) = (x * 8, y * 8);

                    // The island and its padding: the CPU leaves the texels past it uncomposited
                    if !(island.contains(&sx) && island.contains(&sy)) {
                        continue;
                    }

                    compared += 1;
                    let tile = tile_bytes(&cache.composite, &empty, ao_mixing, *kind, sx / TILE, sy / TILE);
                    let at = (((sy % TILE) * TILE + sx % TILE) as usize) * stride;
                    let gpu_texel = &map[((y * size / 8 + x) as usize) * stride..][..stride];
                    differing += usize::from(gpu_texel.iter().zip(&tile[at..at + stride]).any(|(g, c)| g.abs_diff(*c) > 2));
                }
            }
            assert!(differing * 100 <= compared, "{kind:?}: {differing} of {compared} texels differ");
        }

        // A composite that reached the set first keeps its full-size textures
        let mut late = late;
        late.tiles.clear();
        let mut on_gpu = link();
        on_gpu.gpu_composite_enabled = true;
        on_gpu.sync(&mut session, None, None, 0, 0.0).apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
        late.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
        let base = &gpu.renderer.display_textures()[0][DisplayKind::BaseColor as usize];
        assert_eq!((base.width(), base.height()), (size, size), "the late overview does not replace the composite");
    }

    /// While the user works, the active set's overview waits apart from the pending ones (which
    /// hold back their set's uploads). Once the user is idle it runs, without blurring the tiles
    /// uploaded meanwhile.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_active_sets_overview_waits_for_idle_and_keeps_the_tiles_uploaded_meanwhile() {
        let Some(mut gpu) = Headless::for_required_tests() else { return };
        let size = 512;
        let mut session = Session::new_project("deferred", primitives::plane(1.0, 1), "builtin:plane", None, size).unwrap();
        execute(&mut session, "layer.add.fill", &json!({"color": [1.0, 0.0, 0.0]})).unwrap();
        let mut link = link();
        link.activity.set_active(true);
        let first = link.sync(&mut session, None, None, 0, 0.0);
        assert!(!first.tiles.is_empty(), "the set's tiles upload while the user works");
        first.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);

        link.pending_overviews.insert(0);
        let active = link.sync(&mut session, None, None, 0, 0.0);
        assert!(active.overview.is_none() && !link.pending_overviews.contains(&0), "the overview waits apart, so the set's uploads go on");
        active.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);

        // An edit leaves tiles to show, as painting does, then the user is idle
        execute(&mut session, "layer.add.fill", &json!({"color": [0.0, 1.0, 0.0]})).unwrap();
        link.activity.set_active(false);
        let idle = link.sync(&mut session, None, None, 0, 0.0);
        assert!(idle.overview.as_ref().is_some_and(|(ts, _)| *ts == 0) && idle.late_overview, "the overview runs once the user is idle");
        idle.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
        let base = &gpu.renderer.display_textures()[0][DisplayKind::BaseColor as usize];
        assert_eq!(base.width(), size, "the overview does not replace the tiles uploaded meanwhile");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn deferred_overviews_protect_uploaded_tiles_for_each_active_set() {
        let mut session = Session::new_project("Two deferred materials", primitives::material_ball().unwrap(), "builtin:material_ball", None, 512).unwrap();
        let mut link = link();
        link.activity.set_active(true);
        for set in [0, 1] {
            execute(&mut session, "textureSet.select", &json!({"ts": set})).unwrap();
            execute(&mut session, "textureSet.settings", &json!({"ts": set, "uvPadding": "2d"})).unwrap();
            execute(&mut session, "layer.add.fill", &json!({"color": [1.0, 0.0, 0.0]})).unwrap();
            link.pending_overviews.insert(set);
            let frame = link.sync(&mut session, None, None, 0, 0.0);
            assert!(frame.overview.is_none());
            assert_eq!(link.deferred_overview, Some(set));
        }

        execute(&mut session, "textureSet.select", &json!({"ts": 0})).unwrap();
        execute(&mut session, "layer.add.fill", &json!({})).unwrap();
        link.activity.set_active(false);
        let first = link.sync(&mut session, None, None, 0, 0.0);

        assert!(first.overview.is_some_and(|(set, _)| set == 0));
        assert!(first.late_overview, "a set displaced from the deferred slot may already display real tiles");
    }

    /// A set the GPU composites shows its material overview from the composite device while its
    /// first composite still waits for its pipelines
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_gpu_composited_set_shows_its_overview_before_its_composite() {
        let Some(mut gpu) = Headless::for_required_tests() else { return };
        let device = Arc::new(HeadlessPreviews::new(&gpu));
        let size = 1024;
        let mut session = Session::new_project("overview", primitives::plane(1.0, 1), "builtin:plane", None, size).unwrap();
        execute(&mut session, "layer.add.fill", &json!({"color": [1.0, 0.0, 0.0]})).unwrap();
        let mut link = link();
        link.gpu_composite_enabled = true;
        link.composite_device = Some(device.clone());

        // The renderer answers every composite "pipelines pending", as while they compile
        let mut frame = |link: &mut GpuLink, session: &mut Session| {
            let mut scene = link.sync(session, None, None, 0, 0.0);
            assert!(scene.composites.iter().all(|submission| submission.ts == 0 && !submission.program.is_neutral()));
            for submission in std::mem::take(&mut scene.composites) {
                submission.defer();
            }
            scene.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
            scene.overview.is_some()
        };
        let mut arrived = frame(&mut link, &mut session);
        assert!(link.compositors[0].uses_gpu() && link.overview_job.is_some(), "the GPU set's overview starts on the device");
        for _ in 0..6000 {
            if arrived {
                break;
            }

            std::thread::sleep(std::time::Duration::from_millis(5));
            arrived = frame(&mut link, &mut session);
        }
        assert!(arrived && device.composited.load(Ordering::Relaxed) > 0, "the overview arrives from the device");
        let base = &gpu.renderer.display_textures()[0][DisplayKind::BaseColor as usize];
        assert_eq!((base.width(), base.height()), (size / 8, size / 8), "the set shows the overview before its composite");

        // Then its composite replaces the overview
        for _ in 0..6000 {
            link.sync(&mut session, None, None, 0, 0.0).apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
            if gpu.renderer.display_textures()[0][DisplayKind::BaseColor as usize].width() == size {
                break;
            }

            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let base = &gpu.renderer.display_textures()[0][DisplayKind::BaseColor as usize];
        assert_eq!((base.width(), base.height()), (size, size), "the composite replaces the overview");

        // An overview still waiting once the composite is accepted is dropped
        link.pending_overviews.insert(0);
        link.sync(&mut session, None, None, 0, 0.0);
        assert!(link.overview_job.is_none() && !link.pending_overviews.contains(&0), "no overview waits once the composite is accepted");
    }

    /// Preview work waits while the user paints and runs once the user is idle
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_preview_requested_during_a_stroke_starts_once_the_user_is_idle_and_completes() {
        use texturecraft_render::gpu_preview::{PreparedPreview, PreviewCompositor, PreviewInputs, PreviewResult};

        let Some(gpu) = Headless::for_required_tests() else { return };
        let mut session = Session::new_project("idle", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
        execute(&mut session, "layer.add.fill", &json!({"color": [1.0, 0.0, 0.0]})).unwrap();
        let baked = Default::default();
        let inputs = PreviewInputs {
            project: &session.doc.project,
            ts: 0,
            pixels: &session.doc.pixels,
            mesh: &session.mesh,
            gbuf: &session.caches[0].gbuf,
            baked: &baked,
            images: &session.images,
            shift: 0,
            padding: None,
        };
        let prepared = PreparedPreview::maps(&inputs, &[DisplayKind::BaseColor]).unwrap();

        // A stroke's frame marks the user active before the preview is requested
        let activity = crate::user_activity::UserActivity::default();
        activity.set_active(true);
        let tries = std::sync::atomic::AtomicUsize::new(0);
        let mut compositor = PreviewCompositor::default();
        let result = std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(100));
                assert_eq!(tries.load(Ordering::Acquire), 0, "no preview work starts during the stroke");
                activity.set_active(false);
            });
            preview_composite_device::run_when_idle(&activity, None, &prepared, |prepared| {
                tries.fetch_add(1, Ordering::AcqRel);
                compositor.run(&gpu.device, &gpu.queue, prepared)
            })
        });
        assert!(matches!(result, Ok(PreviewResult::Maps((_, maps))) if maps.len() == 1), "the preview completes once the user is idle");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_selected_sets_planned_composite_is_first_even_when_it_is_the_last_set() {
        let mut session = Session::new_project("priority", primitives::material_ball().unwrap(), "builtin:material_ball", None, 128).unwrap();
        for ts in 0..2 {
            // Seam padding chooses CPU compositing for the base of this mesh
            execute(&mut session, "textureSet.settings", &json!({"ts": ts, "uvPadding": "2d"})).unwrap();
            execute(&mut session, "textureSet.select", &json!({"ts": ts})).unwrap();
            execute(&mut session, "layer.add.fill", &json!({"color": [1.0, 0.0, 0.0]})).unwrap();
        }
        let mut link = link();
        link.gpu_composite_enabled = true;
        link.real_gpu = true;
        let scene = link.sync(&mut session, None, None, 0, 0.0);
        assert!(scene.prewarm_first);
        assert_eq!(scene.composites.iter().map(|submission| submission.ts).collect::<Vec<_>>(), [1, 0]);

        link.prefer_gpu_layers = false;
        let scene = link.sync(&mut session, None, None, 0, 0.0);
        assert!(!scene.prewarm_first && scene.prewarm_brush.is_empty() && scene.prewarm_shelf.is_none());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_projection_without_a_stencil_warms_the_visible_uv_coverage_kernel() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        let mut session = Session::new_project("Projection", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
        Arc::make_mut(&mut session.caches[0].gbuf).shared_surfaces = true;
        execute(&mut session, "tool.select", &json!({"tool": "projection"})).unwrap();
        let mut link = link();
        link.gpu_composite_enabled = true;
        link.real_gpu = true;
        link.brush_device = Some(Arc::new(HeadlessBrush(Mutex::new(gpu))));
        link.view_layout = crate::state::ViewLayout::Only2D;

        let scene = link.sync(&mut session, None, None, 0, 0.0);
        let coverage = BrushPipelineKey::from_settings(&session.tool.brush, false, false, false);

        assert!(scene.prewarm_brush.contains(&(coverage, true)), "the visible UV stroke needs the coverage-only kernel");
    }

    /// With the clone or smudge tool picked, the frame asks the renderer to compile the active
    /// GPU set's live pickup variant ahead; other tools and CPU sets do not
    #[test]
    fn a_pickup_tool_prewarms_the_active_gpu_sets_live_variant() {
        let mut session = Session::new_project("prewarm", primitives::plane(1.0, 1), "builtin:plane", None, 256).unwrap();
        execute(&mut session, "layer.add.fill", &json!({"color": [1.0, 0.0, 0.0]})).unwrap();
        let mut link = link();
        link.gpu_composite_enabled = true;
        for (tool, prewarmed) in
            [(texturecraft_engine::Tool::Paint, None), (texturecraft_engine::Tool::Clone, Some(0)), (texturecraft_engine::Tool::Smudge, Some(0))]
        {
            session.tool.tool = tool;
            assert_eq!(link.sync(&mut session, None, None, 0, 0.0).prewarm_pickup, prewarmed, "{tool:?}");
        }
        link.gpu_composite_enabled = false;
        assert_eq!(link.sync(&mut session, None, None, 0, 0.0).prewarm_pickup, None, "a CPU set has no GPU variant");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_display_callback_starts_the_pickup_variant_before_the_first_stroke() {
        let Some(mut gpu) = Headless::for_required_tests() else { return };
        gpu.renderer = Renderer::new(&gpu.device, &gpu.queue, wgpu::TextureFormat::Rgba8Unorm);
        let mut session = Session::new_project("Pickup", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
        execute(&mut session, "layer.add.fill", &json!({"color": [1.0, 0.0, 0.0]})).unwrap();
        let mut link = link();
        link.gpu_composite_enabled = true;
        let (device, queue) = (&gpu.device, &gpu.queue);
        gpu.renderer.set_asynchronous_compile(true);
        let initial = link.sync(&mut session, None, None, 0, 0.0);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            let (_, errors, waiting) = initial.apply_display(&mut gpu.renderer, device, queue);
            assert!(errors.is_empty(), "{errors:?}");
            if !waiting {
                break;
            }

            assert!(std::time::Instant::now() < deadline, "initial composite did not finish");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        execute(&mut session, "tool.select", &json!({"tool": "clone"})).unwrap();
        let scene = link.sync(&mut session, None, None, 0, 0.0);
        let compiles = gpu.renderer.pipeline_compiles();

        // Keep the round open even if the worker finishes before the assertion
        compiles.start();
        scene.apply_display(&mut gpu.renderer, device, queue);

        let submitted = compiles.progress().unwrap().total > 1;
        compiles.finish();
        assert!(submitted, "selecting Clone schedules the live compositor variant");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !gpu.renderer.prewarm_pickup_composite(device, 0) {
            assert!(std::time::Instant::now() < deadline, "pickup compile did not finish");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_display_callback_starts_each_idle_shelf_program() {
        let Some(mut gpu) = Headless::for_required_tests() else { return };
        gpu.renderer = Renderer::new(&gpu.device, &gpu.queue, wgpu::TextureFormat::Rgba8Unorm);
        let session = Session::new_project("Shelf", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
        let mut link = link();
        link.shelf_start = Some(egui::Context::default());
        link.activity.set_active(true);
        let mut scene = SceneSync::default();
        gpu.renderer.set_asynchronous_compile(true);
        let compiles = gpu.renderer.pipeline_compiles();

        link.plan_pipeline_warmup(&session, &mut scene);
        assert!(link.shelf_start.is_some() && scene.prewarm_shelf.is_none(), "active input holds shelf work");
        link.activity.set_active(false);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let programs = loop {
            link.plan_pipeline_warmup(&session, &mut scene);
            if let Some(programs) = scene.prewarm_shelf.take() {
                break programs;
            }

            assert!(std::time::Instant::now() < deadline, "shelf programs were never prepared");
            std::thread::yield_now();
        };
        assert_eq!(programs.len(), 2, "Blur and Dirt are prepared");
        scene.prewarm_shelf = Some(programs.clone());

        // Keep the round open even if the workers finish before the assertion
        compiles.start();
        scene.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
        let submitted = compiles.progress().unwrap().total > 1;
        compiles.finish();

        assert!(submitted, "the idle display callback schedules shelf programs");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while compiles.progress().is_some() {
            assert!(std::time::Instant::now() < deadline, "shelf compiles did not finish");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        compiles.start();
        for program in programs.iter() {
            gpu.renderer.prewarm_composite(&gpu.device, program);
        }

        let no_new_compiles = compiles.progress().unwrap().total == 1;
        compiles.finish();
        assert!(no_new_compiles, "both shelf programs are already compiled");
    }

    /// The previews' composite device and the resize's stroke-replay brush follow the GPU
    /// compositing settings: CPU selected or an adapter that refuses gives neither
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn preview_and_resize_devices_follow_the_gpu_compositing_settings() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        let mut link = link();
        link.composite_device = Some(Arc::new(HeadlessPreviews::new(&gpu)));
        link.brush_device = Some(Arc::new(HeadlessBrush(Mutex::new(gpu))));
        for (enabled, preferred, on) in [(true, true, true), (false, true, false), (true, false, false)] {
            (link.gpu_composite_enabled, link.prefer_gpu_layers) = (enabled, preferred);
            assert_eq!((link.composite_device().is_some(), link.resize_brush_device().is_some()), (on, on), "enabled {enabled}, preferred {preferred}");
        }
    }

    /// Dropping an overview job (a reset, a shift change, the preview turned off, the set's
    /// composite accepted) stops its worker before it composites
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_dropped_overview_job_stops_before_it_composites() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        let (open, gate) = std::sync::mpsc::channel();
        let log = Arc::new(Mutex::new(Vec::new()));
        let device = Arc::new(GatedPreviewDevice(HeadlessPreviews::new(&gpu), Mutex::new(gate), log.clone()));
        let worker = Arc::downgrade(&device);
        let mut session = Session::new_project("overview", primitives::plane(1.0, 1), "builtin:plane", None, 512).unwrap();
        execute(&mut session, "layer.add.fill", &json!({"color": [1.0, 0.0, 0.0]})).unwrap();
        let job = OverviewJob::start(0, session.overview_snapshot(0, 128).unwrap(), device);

        // The worker waits at the gate until the job is gone; its device goes when it exits
        drop(job);
        drop(open);
        let started = std::time::Instant::now();
        while worker.strong_count() > 0 {
            assert!(started.elapsed() < std::time::Duration::from_secs(600), "the worker exits");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        // The worker did reach the device, and the renderer stopped it instead of compositing
        assert_eq!(*log.lock().unwrap(), ["reached the device", "cancelled"], "the dropped job stops before it composites");
    }

    /// A GPU aux view that failed to draw is not taken as current: the next frame draws it once
    /// more, and a second failure keeps the error until the view changes
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_failed_aux_view_is_drawn_once_more() {
        let Some(mut headless) = texturecraft_render::headless::Headless::for_required_tests() else { return };
        let mut link = link();
        link.real_gpu = true;
        let mut session = session(false);
        let view = Some(AuxView::MeshMap(BakedMap::AmbientOcclusion));
        let first = link.sync(&mut session, None, None, 0, 0.0);
        let (_, errors, _) = first.apply_display(&mut headless.renderer, &headless.device, &headless.queue);
        assert!(errors.is_empty(), "{errors:?}");

        let mut draws = Vec::new();
        for _ in 0..3 {
            let scene = link.sync(&mut session, view, None, 0, 0.0);
            draws.push(scene.aux_views.iter().any(|(ts, _)| *ts == 0));

            // Two failures outlast the renderer's one retry
            headless.renderer.fail_next_gpu_attempts(2);
            scene.apply_display(&mut headless.renderer, &headless.device, &headless.queue);
            headless.renderer.fail_next_gpu_attempts(0);
        }
        assert_eq!(draws, [true, true, false], "a failed view is drawn once more, then waits for a change");
    }

    /// Returning to a mesh map after another view was shown gives it its one more draw again
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_view_shown_again_gets_its_retry_again() {
        let Some(mut headless) = texturecraft_render::headless::Headless::for_required_tests() else { return };
        let mut link = link();
        link.real_gpu = true;
        let mut session = session(false);
        let first = link.sync(&mut session, None, None, 0, 0.0);
        let (_, errors, _) = first.apply_display(&mut headless.renderer, &headless.device, &headless.queue);
        assert!(errors.is_empty(), "{errors:?}");

        let ambient = Some(AuxView::MeshMap(BakedMap::AmbientOcclusion));
        let other = Some(AuxView::MeshMap(BakedMap::Curvature));
        let mut draws = Vec::new();

        // Switching views must leave the ambient view eligible for a fresh retry
        for (view, fails) in [(ambient, true), (ambient, false), (other, false), (ambient, true), (ambient, false)] {
            let scene = link.sync(&mut session, view, None, 0, 0.0);
            draws.push(scene.aux_views.iter().any(|(ts, _)| *ts == 0));
            headless.renderer.fail_next_gpu_attempts(if fails { 2 } else { 0 });
            scene.apply_display(&mut headless.renderer, &headless.device, &headless.queue);
            headless.renderer.fail_next_gpu_attempts(0);
        }
        assert_eq!(draws, [true; 5], "a view shown again after another one is drawn once more");
    }

    /// The GPU memory budget setting reaches the preview renderer (thumbnails, overviews, shelf
    /// and orb previews) as it reaches the viewport's
    #[test]
    fn the_preview_renderer_follows_the_memory_budget_setting() {
        let mut link = link();
        let mut session = session(false);
        link.memory_budget_mb = 512;
        drop(link.sync(&mut session, None, None, 0, 0.0));
        assert_eq!(link.preview_memory_budget_mb.load(Ordering::Relaxed), 512);
    }

    /// A removed set's running overview gives up the one overview slot for the remaining sets
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_removed_sets_overview_job_is_dropped() {
        let mut link = link();
        let mut session = session(false);
        drop(link.sync(&mut session, None, None, 0, 0.0));

        // The GPU still has a second set whose overview runs
        link.sets.push(link.sets[0]);
        let (_running, result) = std::sync::mpsc::channel();
        link.overview_job = Some(OverviewJob { ts: 1, result, cancel: Arc::default() });
        drop(link.sync(&mut session, None, None, 0, 0.0));
        assert!(link.overview_job.is_none(), "the removed set's overview job is dropped");
    }

    /// A stroke on the active set stops an overview that started before it: the overview would
    /// hold the set's tile uploads, the focused tile's included, until it finished
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_brush_stops_the_active_sets_running_overview() {
        let mut link = link();
        let mut s = session(false);
        execute(&mut s, "layer.add.paint", &json!({})).unwrap();
        drop(link.sync(&mut s, None, None, 0, 0.0));
        let (_running, result) = std::sync::mpsc::channel();
        link.overview_job = Some(OverviewJob { ts: s.ts(), result, cancel: Arc::default() });
        drop(link.sync(&mut s, None, None, 0, 0.0));
        assert!(link.overview_job.is_some(), "without a brush the overview keeps running");

        s.begin_stroke_uv(Vec2::splat(0.5), 1.0).unwrap();
        drop(link.sync(&mut s, None, None, 0, 0.0));
        assert!(link.overview_job.is_none(), "the stroke's set stops its overview");
    }

    /// Layer-panel thumbnails of a 4K stack composited on the test GPU (the engine's
    /// `bench_layer_thumbs_4k` with a device): each kind of picture after a warm-up pass
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    #[ignore]
    fn bench_gpu_layer_thumbs_4k() {
        use texturecraft_engine::compose::ThumbTarget;
        use texturecraft_engine::thumbs::{GbufCache, ThumbSnapshot};

        let Some(gpu) = Headless::for_required_tests() else { return };
        let mut s = Session::new_project("perf", primitives::sphere(1.0, 64, 32), "builtin:sphere", None, 4096).unwrap();
        s.viewport = Vec2::new(800.0, 800.0);
        let run = |s: &mut Session, id: &str, params: serde_json::Value| execute(s, id, &params).unwrap();
        run(&mut s, "layer.add.fill", json!({"color": [0.6, 0.5, 0.4], "roughness": 0.6}));
        run(&mut s, "layer.fill.set", json!({"channel": "baseColor", "procedural": "clouds", "low": [0.2, 0.2, 0.2], "high": [0.8, 0.7, 0.6]}));
        run(&mut s, "layer.fill.set", json!({"channel": "height", "procedural": "cells", "low": [-0.2, -0.2, -0.2], "high": [0.2, 0.2, 0.2]}));
        run(&mut s, "layer.add.fill", json!({"color": [0.1, 0.3, 0.6]}));
        run(&mut s, "layer.fill.set", json!({"channel": "roughness", "procedural": "grunge"}));
        run(&mut s, "mask.add.black", json!(null));
        run(&mut s, "effect.add.generator", json!({"generator": "position", "level": 0.5}));
        run(&mut s, "effect.add.filter", json!({"filter": "blur", "radius": 8}));
        run(&mut s, "layer.add.fill", json!({"roughness": 0.3}));
        run(&mut s, "layer.fill.set", json!({"channel": "baseColor", "procedural": "wood"}));
        run(&mut s, "layer.fill.projection", json!({"projection": "triplanar", "scale": 2}));
        run(&mut s, "mask.add.black", json!(null));
        run(&mut s, "effect.add.fill", json!({"procedural": "scratches", "scale": 6}));
        run(&mut s, "layer.add.fill", json!({"color": [0.2, 0.2, 0.2], "metallic": 1.0}));
        run(&mut s, "mask.add.black", json!(null));
        run(&mut s, "effect.add.generator", json!({"generator": "dirt"}));
        run(&mut s, "layer.add.fill", json!({"roughness": 0.8}));
        run(&mut s, "layer.fill.set", json!({"channel": "roughness", "procedural": "marble"}));
        run(&mut s, "layer.add.group", json!(null));
        run(&mut s, "layer.add.fill", json!({"color": [0.9, 0.9, 0.2]}));
        run(&mut s, "mask.add.black", json!(null));
        run(&mut s, "effect.add.generator", json!({"generator": "direction"}));
        run(&mut s, "effect.add.levels", json!({"inLow": 0.3, "inHigh": 0.7}));
        let top_layer = s.doc.project.texture_sets[0].stack.last().copied().unwrap();
        run(&mut s, "layer.select", json!({"layer": top_layer.0}));
        run(&mut s, "layer.add.paint", json!(null));
        run(&mut s, "tool.brush", json!({"size": 6, "hardness": 80}));
        run(&mut s, "tool.stroke", json!({"points": [[200, 300], [600, 500]]}));
        run(&mut s, "layer.add.paint", json!(null));

        // A layer painted over the whole set in two channels (the stroke above covers little)
        let painted = s.selected_layer().unwrap();
        for channel in [Channel::BaseColor, Channel::Roughness] {
            let paint = s.doc.pixels.layer_mut(painted, channel, (4096, 4096));
            let components = if channel == Channel::BaseColor { 4 } else { 2 };
            for y in 0..4096 {
                for x in 0..4096 {
                    let value = ((x * 131 + y * 61) % 4096 * 16) as u16;
                    paint.set(x, y, &[value, 65535, value, 65535][..components]);
                }
            }
        }
        s.update();

        let device: Arc<dyn texturecraft_engine::composite_device::CompositeDevice> = Arc::new(HeadlessPreviews::new(&gpu));
        let snap = ThumbSnapshot::new(&s, s.ts(), &mut GbufCache::default(), Some(device)).unwrap();
        let p = &s.doc.project;
        let mut targets = Vec::new();
        for l in p.layers.values() {
            let kind = if l.id == painted { "painted" } else { "content" };
            targets.push((kind, ThumbTarget::Content { layer: l.id, channel: Channel::BaseColor }));
            if l.mask.is_some() {
                targets.push(("mask", ThumbTarget::Mask { layer: l.id }));
            }
            for e in l.mask.iter().flat_map(|m| m.effects.iter()).chain(l.content_effects.iter()) {
                targets.push(("stage", ThumbTarget::Stage { effect: e.id, channel: Channel::BaseColor }));
            }
        }
        let warm = std::time::Instant::now();
        for (_, target) in &targets {
            snap.render(*target).unwrap();
        }
        eprintln!("GPU layer thumbnails, 4096 set, {} layers: warm-up (pipelines) {:.0} ms", p.layers.len(), warm.elapsed().as_secs_f64() * 1e3);
        let mut per: BTreeMap<&str, (f64, usize, f64)> = BTreeMap::new();
        let all = std::time::Instant::now();
        for (kind, target) in &targets {
            let t = std::time::Instant::now();
            snap.render(*target).unwrap();
            let ms = t.elapsed().as_secs_f64() * 1e3;
            let entry = per.entry(kind).or_default();
            *entry = (entry.0 + ms, entry.1 + 1, entry.2.max(ms));
        }
        for (kind, (sum, n, max)) in per {
            eprintln!("  {kind:8} {n:3} x avg {:.2} ms, max {max:.2} ms", sum / n as f64);
        }
        eprintln!("  every target once: {:.1} ms ({} pictures)", all.elapsed().as_secs_f64() * 1e3, targets.len());
    }

    /// Every library filter's shelf preview composites on the GPU as on the CPU, at a size of
    /// partial tiles; a refused filter composites on the CPU
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn filter_previews_composite_on_the_gpu_as_on_the_cpu() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        let device = HeadlessPreviews::new(&gpu);
        let size = 72;
        for library_filter in texturecraft_engine::filter_lib::FILTERS {
            let id = library_filter.id;
            let on_gpu = texturecraft_engine::preview::filter(id, size, Some(&device)).unwrap().unwrap();
            let on_cpu = texturecraft_engine::preview::filter(id, size, None).unwrap().unwrap();
            let differing = on_gpu
                .iter()
                .zip(&on_cpu)
                .filter(|(gpu, cpu)| match (gpu, cpu) {
                    (Some(gpu), Some(cpu)) => {
                        let base = gpu.base.iter().zip(&cpu.base).any(|(g, c)| (g - c).abs() > 0.02);
                        base || (gpu.metallic - cpu.metallic).abs() > 0.01
                            || (gpu.roughness - cpu.roughness).abs() > 0.01
                            || (gpu.height - cpu.height).abs() > 0.01
                    }
                    (gpu, cpu) => gpu.is_some() != cpu.is_some(),
                })
                .count();
            assert!(differing * 100 <= on_cpu.len(), "{id}: {differing} of {} pixels differ", on_cpu.len());
        }
        let composited = device.composited.load(Ordering::Relaxed);
        eprintln!("{composited} of {} filter previews composited on the GPU", texturecraft_engine::filter_lib::FILTERS.len());
        assert!(composited > 0);
    }

    /// A GPU brush start that runs out of memory frees the cached inputs and tries once more; a
    /// second failure fails the stroke instead of painting it on the CPU
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_gpu_brush_start_retries_once_then_fails_the_stroke() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        let brush = Arc::new(HeadlessBrush(Mutex::new(gpu)));
        let mut s = Session::new_project("GPU brush", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
        execute(&mut s, "tool.material", &json!({"channel": "baseColor", "color": [1.0, 0.0, 0.0]})).unwrap();
        let mut link = link();
        link.gpu_composite_enabled = true;
        link.brush_device = Some(brush.clone());
        link.sync(&mut s, None, None, 0, 0.0);
        s.brush_device = link.brush_device(&s);
        let layer = s.selected_layer().unwrap();

        brush.0.lock().unwrap().renderer.fail_next_gpu_attempts(1);
        s.begin_stroke_uv(Vec2::splat(0.5), 1.0).unwrap();
        assert!(s.device_stroke().is_some(), "the retry starts the stroke on the GPU");
        s.cancel_stroke();

        brush.0.lock().unwrap().renderer.fail_next_gpu_attempts(2);
        let error = s.begin_stroke_uv(Vec2::splat(0.5), 1.0).unwrap_err().to_string();
        assert!(error.contains("The stroke was not applied") && error.contains("simulated"), "{error}");
        assert!(!s.stroke_active(), "no CPU stroke stands in for the GPU");
        assert!(s.doc.pixels.layer(layer, Channel::BaseColor).is_none());
    }

    /// A 3D path with a control point the camera no longer sees paints on the GPU brush as on
    /// the CPU: its surface samples skip the view test, its screen samples keep it
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_3d_path_with_a_hidden_point_paints_on_the_gpu_as_on_the_cpu() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        let started = Arc::new(CountingGpuBrush(HeadlessBrush(Mutex::new(gpu)), Default::default()));
        let paint = |device: Option<Arc<dyn brush_device::BrushDevice>>| {
            let mut session = Session::new_project("GPU path", primitives::sphere(1.0, 32, 16), "builtin:sphere", None, 128).unwrap();
            session.update();
            execute(&mut session, "layer.add.paint", &json!({})).unwrap();
            execute(&mut session, "tool.material", &json!({"channel": "baseColor", "solo": true, "color": [1.0, 0.0, 0.0]})).unwrap();
            execute(&mut session, "tool.brush", &json!({"size": 10, "hardness": 60})).unwrap();
            let viewport = Vec2::splat(400.0);
            let points: Vec<_> = [140.0, 200.0, 260.0].map(|x| session.pick(Vec2::new(x, 200.0), viewport).unwrap().pos).into();

            // Turned so the last point lies on the sphere's far side
            session.camera.set_angles(session.camera.yaw - 1.4, session.camera.pitch);
            session.brush_device = device.map(|device| brush_device::BrushBackend { device, surface: Arc::downgrade(&session.caches[0].gbuf) });
            session.tool.path.points = points;
            let report = execute(&mut session, "tool.path", &json!({"viewport": [400, 400], "commit": true})).unwrap();
            let effect = texturecraft_engine::core::LayerId(report["committed"]["effect"].as_u64().unwrap());
            assert!(
                !session.log.entries().iter().any(|entry| entry.message.starts_with("Brush: CPU") || entry.message.starts_with("GPU brush could not start")),
                "{:?}",
                session.log.entries().iter().map(|entry| entry.message.clone()).collect::<Vec<_>>()
            );
            session.doc.pixels.layer(effect, Channel::BaseColor).unwrap().clone()
        };

        let cpu = paint(None);
        let gpu = paint(Some(started.clone()));
        assert!(started.1.load(std::sync::atomic::Ordering::Relaxed) > 0, "the path paints on the GPU brush");
        let (mut covered, mut differing) = (0, 0);
        for y in 0..128 {
            for x in 0..128 {
                let (expected, actual) = (cpu.get(x, y), gpu.get(x, y));
                covered += usize::from(expected.iter().chain(&actual).any(|&value| value != 0));
                differing += usize::from(expected.iter().zip(&actual).any(|(a, b)| a.abs_diff(*b) > 257));
            }
        }
        assert!(covered > 100, "the path paints ({covered} texels)");
        assert!(differing * 100 <= covered, "{differing} of {covered} texels differ");
    }

    /// A resize repaints recorded world and texture-space strokes on the GPU brush as the CPU
    /// replay does
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn recorded_strokes_repaint_on_the_gpu_as_on_the_cpu() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        let started = Arc::new(CountingGpuBrush(HeadlessBrush(Mutex::new(gpu)), Default::default()));
        let brush: Arc<dyn brush_device::BrushDevice> = started.clone();
        let paint = || {
            let mut session = Session::new_project("GPU replay", primitives::sphere(1.0, 32, 16), "builtin:sphere", None, 128).unwrap();
            execute(&mut session, "layer.add.paint", &json!({})).unwrap();
            execute(&mut session, "tool.material", &json!({"channel": "baseColor", "solo": true, "color": [1.0, 0.0, 0.0]})).unwrap();
            let viewport = Vec2::splat(400.0);
            session.stroke_points(&[viewport * 0.4, viewport * 0.6], viewport).unwrap();
            session.begin_stroke_uv(Vec2::new(0.2, 0.3), 1.0).unwrap();
            session.continue_stroke_uv(Vec2::new(0.4, 0.35), 0.6);
            session.end_stroke().unwrap();
            session
        };

        let [cpu, gpu] = [None, Some(brush)].map(|device| {
            let mut session = paint();
            let layer = session.selected_layer().unwrap();
            session.brush_device = device.map(|device| brush_device::BrushBackend { device, surface: std::sync::Weak::new() });
            let out = session.resize_task(0, 256).unwrap().run(&texturecraft_engine::bake::Progress::new()).unwrap();
            session.apply_resize(out).unwrap();
            session.doc.pixels.layer(layer, Channel::BaseColor).unwrap().clone()
        });

        let (mut covered, mut differing) = (0, 0);
        for y in 0..256 {
            for x in 0..256 {
                let (expected, actual) = (cpu.get(x, y), gpu.get(x, y));
                covered += usize::from(expected.iter().chain(&actual).any(|&value| value != 0));
                differing += usize::from(expected.iter().zip(&actual).any(|(a, b)| a.abs_diff(*b) > 257));
            }
        }
        assert_eq!(started.1.load(std::sync::atomic::Ordering::Relaxed), 2, "both strokes repaint on the GPU");
        assert!(covered > 500, "both strokes repaint ({covered} texels)");
        assert!(differing * 200 <= covered, "{differing} of {covered} texels differ");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_failed_released_stroke_announces_its_error() {
        use egui_kittest::kittest::NodeT as _;

        let Some(gpu) = Headless::for_required_tests() else { return };
        let session = Session::new_project("Readback failure", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
        let mut harness =
            egui_kittest::Harness::builder().with_context_setup(crate::framework::install_headless).build_eframe(|cc| crate::TextureCraftApp::new(cc, session));
        let app = harness.state_mut();
        let device = Arc::new(HeadlessBrush(Mutex::new(gpu)));
        app.session.brush_device = Some(brush_device::BrushBackend { device, surface: Arc::downgrade(&app.session.caches[0].gbuf) });
        app.session.begin_stroke_uv(Vec2::splat(0.5), 1.0).unwrap();
        let _task = app.session.prepare_paint_release().unwrap();
        let (release, worker) = crate::paint_release::tests::held(app.session.project_id, app.session.releasing_stroke().unwrap());
        app.paint_release = release;

        worker.send(Err("test readback failure".into())).unwrap();
        // The window's status node says a posted notice once and keeps the text only a moment: listen frame by frame
        let mut heard: Vec<String> = Vec::new();
        for _ in 0..10 {
            harness.step();
            heard.extend(harness.root().children_recursive().filter_map(|node| {
                let live = node.accesskit_node().live();
                (live != egui::accesskit::Live::Off).then(|| node.accesskit_node().label().map(|label| label.replace('\u{200b}', ""))).flatten()
            }));
        }

        assert!(!harness.state().session.stroke_active());
        let shown = harness.state().notices.shown();
        let toast =
            shown.iter().find(|notice| notice.error && notice.text.contains("test readback failure")).expect("the failure is posted as an error notice");
        // The framework's notice center announces an error notice assertively, through the window's status node
        let announced = heard.iter().any(|said| said.contains(&toast.text));
        assert!(announced, "the failed stroke's error is announced in a live region away from focus");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn paint_is_committed_when_the_release_thread_cannot_start() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        let session = Session::new_project("Release fallback", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
        let context = egui::Context::default();
        let mut app = crate::TextureCraftApp::new(&eframe::CreationContext::_new_kittest(context.clone()), session);
        let layer = app.session.selected_layer().unwrap();
        app.session.brush_device =
            Some(brush_device::BrushBackend { device: Arc::new(HeadlessBrush(Mutex::new(gpu))), surface: Arc::downgrade(&app.session.caches[0].gbuf) });
        app.session.begin_stroke_uv(Vec2::splat(0.5), 1.0).unwrap();
        assert!(app.session.device_stroke().is_some());
        crate::paint_release::FAIL_PAINT_WORKER_START.set(true);

        app.release_paint(&context, crate::paint_release::AfterPaintCommit::Scripted).unwrap();
        app.poll_paint_release(&context);

        assert!(!app.session.stroke_active());
        assert!(app.profiler.stroke_end);
        assert!(app.session.doc.pixels.layer(layer, Channel::BaseColor).is_some());
        app.session.undo().unwrap();
        assert!(app.session.doc.pixels.layer(layer, Channel::BaseColor).is_none());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn released_gpu_paint_survives_the_next_stroke_undo_and_save() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        let mut s = Session::new_project("Released paint", primitives::plane(1.0, 1), "builtin:plane", None, 256).unwrap();
        let layer = s.selected_layer().unwrap();
        let brush = Arc::new(HeadlessBrush(Mutex::new(gpu)));
        s.brush_device = Some(brush_device::BrushBackend { device: brush, surface: Arc::downgrade(&s.caches[0].gbuf) });
        let mut reference = Vec::new();
        for asynchronous in [false, true] {
            for (index, x) in [0.45, 0.53].into_iter().enumerate() {
                s.begin_stroke_uv(Vec2::new(x, 0.5), 1.0).unwrap();
                s.continue_stroke_uv(Vec2::new(x + 0.04, 0.5), 1.0);
                if asynchronous {
                    let task = s.prepare_paint_release().unwrap();
                    assert!(s.stroke_uv_points(&[Vec2::splat(0.7)]).is_err());
                    assert!(s.stroke_points(&[s.viewport * 0.5], s.viewport).is_err());
                    assert!(s.device_stroke().is_some(), "the device preview remains drawable");
                    let result = std::thread::spawn(move || task.run()).join().unwrap().unwrap();
                    s.finish_paint_release(result).unwrap();
                } else {
                    s.end_stroke().unwrap();
                }
                let image = s.doc.pixels.layer(layer, Channel::BaseColor).unwrap().clone();
                if asynchronous {
                    assert_eq!(&image, &reference[index]);
                } else {
                    reference.push(image);
                }
            }
            if !asynchronous {
                s.undo().unwrap();
                s.undo().unwrap();
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("released.tcraft");
        execute(&mut s, "file.saveCopy", &json!({"path":path})).unwrap();
        s.undo().unwrap();

        assert_eq!(s.doc.pixels.layer(layer, Channel::BaseColor), Some(&reference[0]));
        s.undo().unwrap();

        assert!(s.doc.pixels.layer(layer, Channel::BaseColor).is_none());
        s.redo().unwrap();
        s.redo().unwrap();

        assert_eq!(s.doc.pixels.layer(layer, Channel::BaseColor), Some(&reference[1]));
        execute(&mut s, "file.open", &json!({"path":path})).unwrap();

        assert_eq!(s.doc.pixels.layer(layer, Channel::BaseColor), Some(&reference[1]));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn gpu_brush_previews_empty_layer_and_survives_switch_to_cpu() {
        use texturecraft_render::readback::Readback;

        let Some(gpu) = Headless::for_required_tests() else { return };
        let brush = Arc::new(HeadlessBrush(Mutex::new(gpu)));
        let mut s = Session::new_project("GPU brush", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
        let layer = s.selected_layer().unwrap();
        execute(&mut s, "tool.material", &json!({"channel": "baseColor", "solo": true, "color": [1.0, 0.0, 0.0]})).unwrap();
        let mut link = link();
        link.gpu_composite_enabled = true;
        link.brush_device = Some(brush.clone());

        let display_at_center = |scene: SceneSync| -> Vec<u8> {
            let Headless { renderer, device, queue, .. } = &mut *brush.0.lock().unwrap();
            let (_, errors, _) = scene.apply_display(renderer, device, queue);
            assert!(errors.is_empty(), "{errors:?}");
            let (w, h, rgba) = Readback::blocking(device, queue, renderer.display_textures()[0][0]).unwrap();
            let center = ((h / 2 * w + w / 2) * 4) as usize;
            rgba[center..center + 4].to_vec()
        };
        let neutral = display_at_center(link.sync(&mut s, None, None, 0, 0.0));

        s.brush_device = link.brush_device(&s);
        s.begin_stroke_uv(Vec2::splat(0.5), 1.0).unwrap();
        assert!(s.device_stroke().is_some());
        assert!(s.display_stroke_pixels(0, None).is_none());
        assert!(s.doc.pixels.layer(layer, Channel::BaseColor).is_none());
        let frame = link.sync(&mut s, None, None, 0, 0.0);
        assert!(!frame.composites.is_empty());
        assert!(frame.tiles.is_empty());
        let painted = display_at_center(frame);
        assert_ne!(painted, neutral);

        s.cancel_stroke();
        assert_eq!(display_at_center(link.sync(&mut s, None, None, 0, 0.0)), neutral);
        s.begin_stroke_uv(Vec2::splat(0.5), 1.0).unwrap();
        assert!(s.device_stroke().is_some());
        link.prefer_gpu_layers = false;
        let fallback = link.sync(&mut s, None, None, 0, 0.0);
        assert!(fallback.composites.is_empty());
        assert!(s.device_stroke().is_none());
        let cpu_preview = s.display_stroke_pixels(0, None).unwrap();
        let pixel = cpu_preview.layer(layer, Channel::BaseColor).unwrap().get(64, 64);
        assert!(pixel[0] > 0 && pixel.last().copied().unwrap() > 0);
        s.end_stroke().unwrap();
        assert_eq!(s.doc.pixels.layer(layer, Channel::BaseColor).unwrap().get(64, 64), pixel);
        link.prefer_gpu_layers = true;
        assert_eq!(display_at_center(link.sync(&mut s, None, None, 0, 0.0)), painted);
        s.undo().unwrap();
        assert!(s.doc.pixels.layer(layer, Channel::BaseColor).is_none());
        assert_eq!(display_at_center(link.sync(&mut s, None, None, 0, 0.0)), neutral);
        s.brush_device = link.brush_device(&s);
        s.begin_stroke_uv(Vec2::splat(0.5), 1.0).unwrap();
        assert!(s.device_stroke().is_some());
        assert_eq!(display_at_center(link.sync(&mut s, None, None, 0, 0.0)), painted);
        s.end_stroke().unwrap();
        assert_eq!(s.doc.pixels.layer(layer, Channel::BaseColor).unwrap().get(64, 64), pixel);
        assert_eq!(display_at_center(link.sync(&mut s, None, None, 0, 0.0)), painted);

        use texturecraft_engine::core::{LayerKind, Procedural, ProceduralKind, Projection, Source};

        let mut s = Session::new_project("CPU underlay", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
        execute(&mut s, "layer.add.fill", &json!({"color": [0.0, 0.0, 1.0]})).unwrap();
        let lower = s.selected_layer().unwrap();
        let LayerKind::Fill(fill) = &mut s.doc.project.layers.get_mut(&lower).unwrap().kind else {
            panic!("expected a fill layer");
        };

        let blue = [0.0, 0.0, 1.0];

        // The shader's coordinate guard leaves this high-frequency fill on the CPU
        fill.projection = Projection::Uv { scale: [32_768.0; 2], rotation: 0.0, offset: [0.0; 2] };
        fill.sources
            .insert(Channel::BaseColor, Source::Procedural { pattern: Procedural::new(ProceduralKind::Checker), low: blue, high: blue, ramp: Vec::new() });
        execute(&mut s, "layer.add.paint", &json!({})).unwrap();
        execute(&mut s, "tool.material", &json!({"channel": "baseColor", "solo": true, "color": [1.0, 0.0, 0.0]})).unwrap();
        assert!(CompositeProgram::try_compile_with_brush(&s.doc.project, &s.doc.pixels, 0, None, None).is_err(), "the complete stack must fall back");

        let mut link = self::link();
        link.gpu_composite_enabled = true;
        link.brush_device = Some(brush.clone());
        let fallback = link.sync(&mut s, None, None, 0, 0.0);
        assert!(fallback.composites.is_empty() && link.brush_device(&s).is_none());
        let apply = |frame: SceneSync| {
            let Headless { renderer, device, queue, .. } = &mut *brush.0.lock().unwrap();
            let (_, errors, _) = frame.apply_display(renderer, device, queue);
            assert!(errors.is_empty(), "{errors:?}");
        };
        apply(fallback);
        link.underlay_budget = CompositeProgram::material_underlay_limit(&brush.0.lock().unwrap().device.limits());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let background = loop {
            let frame = link.sync(&mut s, None, None, 0, 0.0);
            if !frame.composites.is_empty() {
                assert!(link.brush_device(&s).is_none(), "a queued hybrid composite cannot preview a device stroke yet");
                drop(frame);
                let retry = link.sync(&mut s, None, None, 0, 0.0);
                assert!(!retry.composites.is_empty(), "a dropped hybrid frame needs to be submitted again");
                break display_at_center(retry);
            }

            apply(frame);
            assert!(std::time::Instant::now() < deadline && link.display_pending(&s), "selection must warm the underlay");
            std::thread::yield_now();
        };
        assert_eq!(background, [0, 0, 255, 255]);
        let cached = link.compositors[0].underlay.as_ref().unwrap().ready().unwrap();

        s.brush_device = link.brush_device(&s);
        s.begin_stroke_uv(Vec2::splat(0.5), 1.0).unwrap();
        assert!(s.device_stroke().is_some(), "a lower CPU layer cannot move this stroke off the device");
        let frame = link.sync(&mut s, None, None, 0, 0.0);
        assert!(!frame.composites.is_empty() && frame.tiles.is_empty());
        let live = display_at_center(frame);
        assert_ne!(live, background);
        s.end_stroke().unwrap();
        assert_eq!(display_at_center(link.sync(&mut s, None, None, 0, 0.0)), live);
        assert!(Arc::ptr_eq(&cached, &link.compositors[0].underlay.as_ref().unwrap().ready().unwrap()));
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn read_center(gpu: &Headless, texture: &wgpu::Texture) -> [u8; 4] {
        read_pixel(gpu, texture, texture.width() / 2, texture.height() / 2)
    }

    /// Texel (`x`, `y`) of a display texture; a neutral program displays one texel for all.
    #[cfg(not(target_arch = "wasm32"))]
    fn read_display(gpu: &Headless, texture: &wgpu::Texture, x: u32, y: u32) -> [u8; 4] {
        if texture.width() == 1 { read_pixel(gpu, texture, 0, 0) } else { read_pixel(gpu, texture, x, y) }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn read_pixel(gpu: &Headless, texture: &wgpu::Texture, x: u32, y: u32) -> [u8; 4] {
        let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("GPU test pixel"),
            size: 4,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture, mip_level: 0, origin: wgpu::Origin3d { x, y, z: 0 }, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo { buffer: &buffer, layout: wgpu::TexelCopyBufferLayout::default() },
            wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
        );
        gpu.queue.submit([encoder.finish()]);
        let (send, receive) = std::sync::mpsc::channel();
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |mapped| send.send(mapped).unwrap());
        gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        receive.recv().unwrap().unwrap();
        let pixel = buffer.slice(..).get_mapped_range().unwrap();
        pixel[..4].try_into().unwrap()
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn check_gpu_mask_stroke(size: u32, gpu: Headless) {
        let brush = Arc::new(HeadlessBrush(Mutex::new(gpu)));
        let mut s = Session::new_project("GPU mask", primitives::plane(1.0, 1), "builtin:plane", None, size).unwrap();
        execute(&mut s, "layer.add.fill", &json!({"color": [1.0, 0.0, 0.0]})).unwrap();
        let layer = s.selected_layer().unwrap();
        execute(&mut s, "mask.add.black", &json!({})).unwrap();
        let mut link = link();
        link.gpu_composite_enabled = true;
        link.brush_device = Some(brush.clone());

        let display = |scene: SceneSync, mask_view: bool, dispatch: bool| {
            assert_eq!(scene.composites.len(), usize::from(dispatch), "unexpected GPU program count");
            if let Some(CompositeSubmission { program, .. }) = scene.composites.first() {
                assert_eq!(program.is_mask_preview(), mask_view);
            }
            assert!(scene.tiles.is_empty() && scene.aux.is_empty(), "the active set does not upload CPU pixels");
            let gpu = &mut *brush.0.lock().unwrap();
            let (_, errors, _) = scene.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
            assert!(errors.is_empty(), "{size}²: {errors:?}");
            let texture = if mask_view { gpu.renderer.aux_texture(0).unwrap() } else { gpu.renderer.display_textures()[0][0] };
            read_center(gpu, texture)
        };

        let mut original_material = None;
        for mask_view in [false, true] {
            let aux = mask_view.then_some(AuxView::Mask(layer));
            s.view = if mask_view { ViewMode::Mask(layer) } else { ViewMode::Material };
            let initial = display(link.sync(&mut s, aux, None, 0, 0.0), mask_view, true);
            if mask_view {
                assert_eq!(initial, [0, 0, 0, 255]);
            } else {
                original_material = Some(initial);
            }

            s.brush_device = link.brush_device(&s);
            s.begin_stroke_uv(Vec2::splat(0.5), 1.0).unwrap();
            assert!(s.device_stroke().is_some(), "{size}², mask view {mask_view}");
            let painted = display(link.sync(&mut s, aux, None, 0, 0.0), mask_view, true);
            assert_ne!(painted, initial);
            assert!(s.doc.pixels.masks.is_empty(), "live GPU painting keeps the document untouched");
            assert!(link.sync(&mut s, aux, None, 0, 0.0).composites.is_empty(), "stationary brush does not redispatch");

            // A stroke paints the gray it began with, as staging, the CPU preview and the commit do
            s.tool.mask_value = 0.35;
            assert!(link.sync(&mut s, aux, None, 0, 0.0).composites.is_empty(), "a mid-stroke gray change leaves the stroke as it is");
            s.cancel_stroke();
            assert_eq!(display(link.sync(&mut s, aux, None, 0, 0.0), mask_view, true), initial);

            s.brush_device = link.brush_device(&s);
            s.begin_stroke_uv(Vec2::splat(0.5), 1.0).unwrap();
            assert!(s.device_stroke().is_some());
            let gray = display(link.sync(&mut s, aux, None, 0, 0.0), mask_view, true);
            assert_ne!(gray, painted, "the next stroke paints the new gray");
            assert_ne!(gray, initial);
            s.tool.mask_value = 1.0;
            s.end_stroke().unwrap();
            let committed = s.doc.pixels.masks.values().next().expect("a paint effect must persist the stroke").get(size / 2, size / 2);
            assert!(committed[0] > 0 && committed[1] > 0);
            let final_pixel = display(link.sync(&mut s, aux, None, 0, 0.0), mask_view, true);
            assert!(final_pixel.iter().zip(gray).all(|(a, b)| a.abs_diff(b) <= 1), "{final_pixel:?} vs {gray:?}");
            if mask_view {
                // The material display must still compose when leaving the independent mask view
                s.view = ViewMode::Material;
                assert_ne!(Some(display(link.sync(&mut s, None, None, 0, 0.0), false, true)), original_material);
            } else {
                s.undo().unwrap();
                assert!(s.doc.pixels.masks.is_empty());
            }
            s.tool.mask_value = 1.0;
        }
    }

    /// A mask stroke painting an image's gray runs on the GPU brush: in the material and the mask
    /// view the live stroke shows the gray its release commits, and the Eraser ignores the image.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_mask_image_stroke_previews_its_gray_on_the_gpu() {
        let Ok(gpu) = Headless::for_tests() else { return };
        let brush = Arc::new(HeadlessBrush(Mutex::new(gpu)));
        let texels = [(64, 64), (52, 60), (70, 75), (64, 50)];
        let display = |link: &mut GpuLink, s: &mut Session, aux: Option<AuxView>| -> [[u8; 4]; 4] {
            let scene = link.sync(s, aux, None, 0, 0.0);
            let gpu = &mut *brush.0.lock().unwrap();
            let (_, errors, _) = scene.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
            assert!(errors.is_empty(), "{errors:?}");
            let texture = if aux.is_some() { gpu.renderer.aux_texture(0).unwrap() } else { gpu.renderer.display_textures()[0][0] };
            texels.map(|(x, y)| read_display(gpu, texture, x, y))
        };
        let close = |a: [u8; 4], b: [u8; 4]| a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 1);
        for mask_view in [false, true] {
            let mut s = Session::new_project("Image mask", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
            execute(&mut s, "layer.add.fill", &json!({"color": [1.0, 0.0, 0.0]})).unwrap();
            execute(&mut s, "mask.add.black", &json!({})).unwrap();
            execute(&mut s, "tool.brush", &json!({"size": 40})).unwrap();
            let grays = texturecraft_engine::formats::gray16_png(2, 2, [0.2, 0.9, 0.5, 0.7].into_iter()).unwrap();
            let image = s.import_resource_bytes("gray.png", grays).unwrap();
            execute(&mut s, "tool.material", &json!({"maskImage": image, "maskValue": 1.0})).unwrap();
            let layer = s.selected_layer().unwrap();
            let aux = mask_view.then_some(AuxView::Mask(layer));
            if mask_view {
                s.view = ViewMode::Mask(layer);
            }
            let mut link = link();
            link.gpu_composite_enabled = true;
            link.brush_device = Some(brush.clone());
            let before = display(&mut link, &mut s, aux);

            s.brush_device = link.brush_device(&s);
            s.begin_stroke_uv(Vec2::splat(0.5), 1.0).unwrap();
            assert!(s.device_stroke().is_some(), "mask view {mask_view}: the image stroke runs on the device");
            let live = display(&mut link, &mut s, aux);
            assert!(s.doc.pixels.masks.is_empty(), "live GPU painting keeps the document untouched");

            // Changing the gray mid-stroke leaves the stroke's image
            execute(&mut s, "tool.material", &json!({"maskImage": null, "maskValue": 0.0})).unwrap();
            s.end_stroke().unwrap();
            let committed = display(&mut link, &mut s, aux);

            assert_ne!(live[0], before[0], "mask view {mask_view}: the stroke shows while it is drawn");
            for ((x, y), (live, committed)) in texels.into_iter().zip(live.into_iter().zip(committed)) {
                assert!(close(live, committed), "mask view {mask_view}, texel {x},{y}: live {live:?}, committed {committed:?}");
            }
            let (_, mask) = s.doc.pixels.masks.iter().next().expect("the stroke persists");
            let [value, coverage] = mask.get(64, 64)[..2].try_into().unwrap();
            assert!(coverage > 0);
            let gray = f32::from(value) / f32::from(coverage);
            let image_gray =
                texturecraft_engine::compose::MaskGray::Image { name: image.clone(), image: s.images.get(&image).unwrap().clone() }.at(64, 64, (128, 128));
            assert!((gray - image_gray).abs() < 0.02, "the stroke paints the image's gray {image_gray}, got {gray}");

            // Erasing reads no gray: the Eraser runs on the device with the image still loaded
            execute(&mut s, "tool.material", &json!({"maskImage": image, "maskValue": 1.0})).unwrap();
            execute(&mut s, "tool.eraser", &json!({})).unwrap();
            display(&mut link, &mut s, aux);
            s.brush_device = link.brush_device(&s);
            s.begin_stroke_uv(Vec2::splat(0.5), 1.0).unwrap();
            assert!(s.device_stroke().is_some_and(|stroke| stroke.erase));
            let live = display(&mut link, &mut s, aux);
            s.end_stroke().unwrap();
            assert!(close(live[0], display(&mut link, &mut s, aux)[0]), "mask view {mask_view}: the erase shows what it commits");
            let erased = s.doc.pixels.masks.values().next().unwrap().get(64, 64)[1];
            assert!(erased < coverage, "the eraser removes coverage: {erased} of {coverage}");
        }
    }

    /// A mask image in the tool is a mask gray: a layer stroke paints channel values, so the GPU
    /// brush shows it live and the release keeps what the stroke showed.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_layer_stroke_with_a_mask_image_loaded_previews_on_the_gpu() {
        use texturecraft_render::readback::Readback;

        let Ok(gpu) = Headless::for_tests() else { return };
        let brush = Arc::new(HeadlessBrush(Mutex::new(gpu)));
        let mut s = Session::new_project("Layer with a mask image", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
        let layer = s.selected_layer().unwrap();
        execute(&mut s, "tool.material", &json!({"channel": "baseColor", "solo": true, "color": [1.0, 0.0, 0.0]})).unwrap();
        let grays = texturecraft_engine::formats::gray16_png(2, 2, [0.2, 0.9, 0.5, 0.7].into_iter()).unwrap();
        let image = s.import_resource_bytes("gray.png", grays).unwrap();
        execute(&mut s, "tool.material", &json!({"maskImage": image})).unwrap();
        let mut link = link();
        link.gpu_composite_enabled = true;
        link.brush_device = Some(brush.clone());
        let display_at_center = |scene: SceneSync| -> Vec<u8> {
            let Headless { renderer, device, queue, .. } = &mut *brush.0.lock().unwrap();
            let (_, errors, _) = scene.apply_display(renderer, device, queue);
            assert!(errors.is_empty(), "{errors:?}");
            let (w, h, rgba) = Readback::blocking(device, queue, renderer.display_textures()[0][0]).unwrap();
            let center = ((h / 2 * w + w / 2) * 4) as usize;
            rgba[center..center + 4].to_vec()
        };
        let neutral = display_at_center(link.sync(&mut s, None, None, 0, 0.0));

        s.brush_device = link.brush_device(&s);
        s.begin_stroke_uv(Vec2::splat(0.5), 1.0).unwrap();
        assert!(s.device_stroke().is_some(), "the layer stroke previews from the device");
        let frame = link.sync(&mut s, None, None, 0, 0.0);
        assert!(!frame.composites.is_empty());
        let live = display_at_center(frame);
        assert_ne!(live, neutral, "the stroke shows while it is drawn");

        s.end_stroke().unwrap();
        assert!(s.doc.pixels.layer(layer, Channel::BaseColor).is_some());
        let committed = display_at_center(link.sync(&mut s, None, None, 0, 0.0));
        assert!(committed.iter().zip(&live).all(|(a, b)| a.abs_diff(*b) <= 1), "{committed:?} vs {live:?}");
    }

    /// The Eraser on a paint layer and on a mask runs on the GPU brush, and its live preview shows
    /// what the release commits: on every painted channel, on the enabled ones only, and on a
    /// mask in the material and the mask view.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn gpu_eraser_previews_what_it_commits_on_layers_and_masks() {
        let Ok(gpu) = Headless::for_tests() else { return };
        let brush = Arc::new(HeadlessBrush(Mutex::new(gpu)));
        let display = |link: &mut GpuLink, s: &mut Session, aux: Option<AuxView>| -> [u8; 4] {
            let scene = link.sync(s, aux, None, 0, 0.0);
            let gpu = &mut *brush.0.lock().unwrap();
            let (_, errors, _) = scene.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
            assert!(errors.is_empty(), "{errors:?}");
            let texture = if aux.is_some() { gpu.renderer.aux_texture(0).unwrap() } else { gpu.renderer.display_textures()[0][0] };
            read_center(gpu, texture)
        };
        let close = |a: [u8; 4], b: [u8; 4]| a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 1);

        // (case, paints a mask, erases Height only, mask view)
        let cases =
            [("layer", false, false, false), ("layer, Height only", false, true, false), ("mask", true, false, false), ("mask view", true, false, true)];
        for (case, on_mask, height_only, mask_view) in cases {
            let mut s = Session::new_project("GPU eraser", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
            if on_mask {
                execute(&mut s, "layer.add.fill", &json!({"color": [1.0, 0.0, 0.0]})).unwrap();
                execute(&mut s, "mask.add.black", &json!({})).unwrap();
            } else {
                execute(&mut s, "tool.material", &json!({"channel": "baseColor", "solo": true, "color": [0.9, 0.3, 0.1]})).unwrap();
                execute(&mut s, "tool.material", &json!({"channel": "height", "value": 0.4, "enabled": true})).unwrap();
            }
            let layer = s.selected_layer().unwrap();
            let aux = mask_view.then_some(AuxView::Mask(layer));
            if mask_view {
                s.view = ViewMode::Mask(layer);
            }
            execute(&mut s, "tool.brush", &json!({"size": 40})).unwrap();
            s.stroke_uv_points(&[Vec2::splat(0.5)]).unwrap();
            let mut link = link();
            link.gpu_composite_enabled = true;
            link.brush_device = Some(brush.clone());
            let painted = display(&mut link, &mut s, aux);

            execute(&mut s, "tool.eraser", &json!({})).unwrap();
            execute(&mut s, "tool.brush", &json!({"opacity": 60})).unwrap();
            if height_only {
                execute(&mut s, "tool.material", &json!({"channel": "baseColor", "enabled": false})).unwrap();
            }
            s.brush_device = link.brush_device(&s);
            s.begin_stroke_uv(Vec2::splat(0.5), 1.0).unwrap();
            assert!(s.device_stroke().is_some_and(|stroke| stroke.erase), "{case}: the Eraser runs on the device");
            let live = display(&mut link, &mut s, aux);
            s.end_stroke().unwrap();
            let committed = display(&mut link, &mut s, aux);

            if height_only {
                assert!(close(live, painted), "{case}: Base Color stays as the commit leaves it: {live:?} vs {painted:?}");
            } else {
                assert_ne!(live, painted, "{case}: the erase shows while it is drawn");
            }
            assert!(close(live, committed), "{case}: live {live:?}, committed {committed:?}");
        }
    }

    /// A path repaints its curve through the GPU brush while it is edited and committed, and
    /// paints what the CPU rasteriser paints.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_path_paints_its_curve_with_the_gpu_brush() {
        const EIGHT_BIT_STEP: u16 = 257;
        let Ok(gpu) = Headless::for_tests() else { return };
        let brush = Arc::new(HeadlessBrush(Mutex::new(gpu)));
        let new_session = || {
            let mut s = Session::new_project("GPU path", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
            execute(&mut s, "tool.material", &json!({"channel": "baseColor", "solo": true, "color": [0.2, 0.6, 0.9]})).unwrap();
            execute(&mut s, "tool.brush", &json!({"size": 10})).unwrap();
            s
        };
        let paint_path = |s: &mut Session| {
            execute(s, "tool.path", &json!({"uvPoints": [[0.2, 0.5], [0.5, 0.45], [0.8, 0.5]], "commit": true})).unwrap();
        };
        let base_color =
            |s: &Session| s.doc.pixels.layers.iter().find(|((_, channel), _)| *channel == Channel::BaseColor).map(|(_, image)| image.clone()).unwrap();
        let mut cpu = new_session();
        paint_path(&mut cpu);
        let mut s = new_session();
        let mut link = link();
        link.gpu_composite_enabled = true;
        link.brush_device = Some(brush.clone());
        link.sync(&mut s, None, None, 0, 0.0);
        s.brush_device = link.brush_device(&s);

        paint_path(&mut s);

        assert!(s.log.iter().any(|entry| entry.message.starts_with("Brush: GPU")), "the path's curve runs on the device");
        let (expected, actual) = (base_color(&cpu), base_color(&s));
        let (mut covered, mut differing) = (0, 0);
        for y in 0..expected.height() {
            for x in 0..expected.width() {
                let (expected, actual) = (expected.get(x, y), actual.get(x, y));
                covered += usize::from(expected.last() != Some(&0) || actual.last() != Some(&0));
                differing += usize::from(expected.iter().zip(actual.iter()).any(|(a, b)| a.abs_diff(*b) > EIGHT_BIT_STEP));
            }
        }
        assert!(covered > 0 && differing * 1000 <= covered, "{differing}/{covered} texels differ");
    }

    /// A stroke with symmetry runs on the GPU brush in the 2D and the 3D view: its mirrored copy
    /// shows live where the release commits it.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn symmetric_strokes_preview_their_copies_on_the_gpu() {
        const SIZE: u32 = 128;
        let Ok(gpu) = Headless::for_tests() else { return };
        let brush = Arc::new(HeadlessBrush(Mutex::new(gpu)));
        for in_3d in [false, true] {
            let mut s = Session::new_project("GPU symmetry", primitives::plane(1.0, 1), "builtin:plane", None, SIZE).unwrap();
            s.camera.set_angles(0.0, 1.45);
            s.camera.ortho = true;
            s.camera.distance = 1.8;
            s.viewport = Vec2::splat(400.0);
            let layer = s.selected_layer().unwrap();
            execute(&mut s, "tool.material", &json!({"channel": "baseColor", "solo": true, "color": [0.1, 0.7, 0.2]})).unwrap();
            execute(&mut s, "tool.brush", &json!({"size": 20, "symmetryOn": true, "symmetryX": true})).unwrap();
            let screen = Vec2::new(144.0, 200.0);
            let uv = if in_3d { s.pick(screen, s.viewport).unwrap().uv } else { Vec2::new(0.25, 0.5) };
            let texels = [uv, Vec2::new(1.0 - uv.x, uv.y)].map(|uv| (uv * SIZE as f32).as_uvec2().min(texturecraft_engine::geom::glam::UVec2::splat(SIZE - 1)));
            let mut link = link();
            link.gpu_composite_enabled = true;
            link.brush_device = Some(brush.clone());
            let display = |link: &mut GpuLink, s: &mut Session| -> [[u8; 4]; 2] {
                let scene = link.sync(s, None, None, 0, 0.0);
                let gpu = &mut *brush.0.lock().unwrap();
                let (_, errors, _) = scene.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
                assert!(errors.is_empty(), "{errors:?}");
                let texture = gpu.renderer.display_textures()[0][0];
                texels.map(|texel| read_display(gpu, texture, texel.x, texel.y))
            };
            let neutral = display(&mut link, &mut s);

            s.brush_device = link.brush_device(&s);
            if in_3d {
                assert!(s.begin_stroke(screen, s.viewport, 1.0).unwrap());
            } else {
                s.begin_stroke_uv(uv, 1.0).unwrap();
            }
            assert!(s.device_stroke().is_some(), "3D {in_3d}: the symmetric stroke runs on the device");
            let live = display(&mut link, &mut s);
            s.end_stroke().unwrap();
            let committed = display(&mut link, &mut s);

            let pixels = s.doc.pixels.layer(layer, Channel::BaseColor).unwrap();
            let painted = texels.iter().all(|texel| pixels.get(texel.x, texel.y).last().is_some_and(|&coverage| coverage > 0));
            assert!(painted, "3D {in_3d}: the commit paints the stroke and its copy");
            assert!(live.iter().zip(neutral).all(|(live, neutral)| *live != neutral), "3D {in_3d}: both the stroke and its copy show live: {live:?}");
            let close = |a: &[u8; 4], b: &[u8; 4]| a.iter().zip(b).all(|(a, b)| a.abs_diff(*b) <= 1);
            assert!(live.iter().zip(&committed).all(|(a, b)| close(a, b)), "3D {in_3d}: live {live:?}, committed {committed:?}");
        }
    }

    /// One device stroke feeds every texture set of its size drawing the painted layer: an
    /// instance on another set shows the stroke live as it shows the release.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_gpu_stroke_feeds_an_instance_on_another_texture_set() {
        const SIZE: u32 = 128;
        let Ok(gpu) = Headless::for_tests() else { return };
        let brush = Arc::new(HeadlessBrush(Mutex::new(gpu)));
        let mut s = Session::new_project("GPU instance stroke", primitives::material_ball().unwrap(), "builtin:material_ball", None, SIZE).unwrap();
        for ts in 0..s.caches.len() {
            execute(&mut s, "textureSet.settings", &json!({"ts":ts,"uvPadding":"2d"})).unwrap();
        }

        let paint = s.selected_layer().unwrap();
        execute(&mut s, "layer.instance", &json!({"layer": paint.0, "ts": 1})).unwrap();
        execute(&mut s, "textureSet.select", &json!({"ts": 0})).unwrap();
        execute(&mut s, "layer.select", &json!({"layer": paint.0})).unwrap();
        execute(&mut s, "tool.material", &json!({"channel": "baseColor", "solo": true, "color": [0.9, 0.1, 0.6]})).unwrap();
        execute(&mut s, "tool.brush", &json!({"size": 10})).unwrap();
        let covered = |s: &Session, ts: usize, index: usize| s.caches[ts].gbuf.tri.get(index).is_some_and(|&tri| tri != texturecraft_engine::geom::NO_TRI);
        let index = (0..(SIZE * SIZE) as usize).find(|&index| covered(&s, 0, index) && covered(&s, 1, index)).expect("both sets cover a texel");
        let (x, y) = (index as u32 % SIZE, index as u32 / SIZE);
        let mut link = link();
        link.gpu_composite_enabled = true;
        link.brush_device = Some(brush.clone());
        let display = |link: &mut GpuLink, s: &mut Session| -> [[u8; 4]; 2] {
            let scene = link.sync(s, None, None, 0, 0.0);
            let gpu = &mut *brush.0.lock().unwrap();
            let (_, errors, _) = scene.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
            assert!(errors.is_empty(), "{errors:?}");
            let gpu: &Headless = gpu;
            [0, 1].map(|ts| read_display(gpu, gpu.renderer.display_textures()[ts][0], x, y))
        };
        let before = display(&mut link, &mut s);

        s.brush_device = link.brush_device(&s);
        s.begin_stroke_uv(Vec2::new(x as f32 + 0.5, y as f32 + 0.5) / SIZE as f32, 1.0).unwrap();
        assert!(s.device_stroke().is_some(), "an instance on a set of the same size keeps the stroke on the device");
        let live = display(&mut link, &mut s);
        let (stroke_id, fed_revision) = (s.pending_display_stroke(1).unwrap().0, s.caches[1].material_revision);
        s.end_stroke().unwrap();
        assert!(s.finished_display_stroke(1, stroke_id, fed_revision).is_some(), "the fed set recomposites the stroke's region on release");
        let committed = display(&mut link, &mut s);

        assert!(live.iter().zip(before).all(|(live, before)| *live != before), "both sets show the stroke live: {live:?}");
        for (live, committed) in live.into_iter().zip(committed) {
            assert!(live.into_iter().zip(committed).all(|(a, b)| a.abs_diff(b) <= 1), "live {live:?}, committed {committed:?}");
        }
    }

    /// A stroke carrying picked-up values (here the brush material's pattern) paints its alpha on
    /// the GPU brush, and the GPU compositor shows the carried values live as its release commits.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_pickup_stroke_composites_live_on_the_gpu() {
        let Ok(gpu) = Headless::for_tests() else { return };
        let brush = Arc::new(HeadlessBrush(Mutex::new(gpu)));
        let mut s = Session::new_project("GPU pickup preview", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
        execute(&mut s, "tool.material", &json!({"material": "copper"})).unwrap();
        execute(&mut s, "tool.brush", &json!({"size": 40})).unwrap();
        let mut link = link();
        link.gpu_composite_enabled = true;
        link.brush_device = Some(brush.clone());
        let display = |link: &mut GpuLink, s: &mut Session| -> [u8; 4] {
            let scene = link.sync(s, None, None, 0, 0.0);
            let gpu = &mut *brush.0.lock().unwrap();
            let (_, errors, _) = scene.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
            assert!(errors.is_empty(), "{errors:?}");
            let texture = gpu.renderer.display_textures()[0][0];
            read_center(gpu, texture)
        };
        let neutral = display(&mut link, &mut s);

        s.brush_device = link.brush_device(&s);
        s.begin_stroke_uv(Vec2::splat(0.5), 1.0).unwrap();
        assert!(s.device_stroke().is_some(), "the brush material's pattern paints on the GPU brush");
        let live = display(&mut link, &mut s);
        assert_eq!(link.compositor_status().0, "Layers: GPU", "the live pickup stroke composites on the GPU");
        s.end_stroke().unwrap();
        let committed = display(&mut link, &mut s);

        assert_ne!(live, neutral, "the stroke shows while it is drawn");
        assert!(live.iter().zip(committed).all(|(a, b)| a.abs_diff(b) <= 1), "live {live:?}, committed {committed:?}");
    }

    /// The Projection tool in the 2D view runs on the GPU brush: the stencil the 3D camera lays
    /// colours the live stroke as its release does.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_2d_view_projection_stroke_previews_its_stencil_on_the_gpu() {
        let Ok(gpu) = Headless::for_tests() else { return };
        let brush = Arc::new(HeadlessBrush(Mutex::new(gpu)));
        let (mut session, layer) = projection_session(128, false, "tool.projection");
        let uvs = [144.0, 200.0, 256.0].map(|x| session.pick(Vec2::new(x, 200.0), session.viewport).unwrap().uv);
        let mut link = link();
        link.gpu_composite_enabled = true;
        link.brush_device = Some(brush.clone());
        let display = |link: &mut GpuLink, session: &mut Session| -> [[u8; 4]; 3] {
            let scene = link.sync(session, None, None, 0, 0.0);
            let gpu = &mut *brush.0.lock().unwrap();
            if let Some((mesh, id)) = &scene.mesh {
                gpu.renderer.set_mesh(&gpu.device, &gpu.queue, mesh, *id);
            }
            let (_, errors, _) = scene.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
            assert!(errors.is_empty(), "{errors:?}");
            let texture = gpu.renderer.display_textures()[0][0];
            let extent = texture.width();
            uvs.map(|uv| {
                let pixel = (uv * extent as f32).as_uvec2();
                read_pixel(gpu, texture, pixel.x.min(extent - 1), pixel.y.min(extent - 1))
            })
        };
        let baseline = display(&mut link, &mut session);

        session.brush_device = link.brush_device(&session);
        session.begin_stroke_uv(uvs[0], 1.0).unwrap();
        for uv in &uvs[1..] {
            session.continue_stroke_uv(*uv, 1.0);
        }
        assert!(session.device_stroke().is_some(), "the 2D view projection runs on the device");
        let live = display(&mut link, &mut session);
        assert!(session.doc.pixels.layer(layer, Channel::BaseColor).is_none(), "live GPU painting keeps the document untouched");
        session.end_stroke().unwrap();
        let committed = display(&mut link, &mut session);

        assert_ne!(live[1], baseline[1]);
        assert!(live[1][0] > live[1][1] && live[2][1] > live[2][0], "the material takes the stencil's two ink colors: {live:?}");
        for (live, committed) in live.into_iter().zip(committed) {
            assert!(live.into_iter().zip(committed).all(|(a, b)| a.abs_diff(b) <= 2), "live {live:?}, committed {committed:?}");
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn gpu_mask_brush_previews_commits_and_cancels_in_both_views() {
        let Ok(gpu) = Headless::for_tests() else { return };
        check_gpu_mask_stroke(128, gpu);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    #[ignore = "native 4K/8K GPU regression; requires an adapter with sufficient VRAM"]
    fn smoke_gpu_mask_brush_at_4k_and_8k() {
        for size in [4096, 8192] {
            check_gpu_mask_stroke(size, Headless::for_tests().unwrap());
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn quick_mask_tracks_delayed_base_color_and_keeps_its_brush_on_gpu() {
        let Ok(gpu) = Headless::for_tests() else { return };
        let brush = Arc::new(HeadlessBrush(Mutex::new(gpu)));
        let mut s = Session::new_project("Mixed Quick Mask", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
        execute(&mut s, "layer.add.fill", &json!({"color": [0.0, 0.5, 0.0]})).unwrap();
        s.update();
        execute(&mut s, "tool.paint", &json!({})).unwrap();
        execute(&mut s, "viewport.quickMask", &json!({"enabled": true})).unwrap();
        execute(&mut s, "viewport.quickMask.edit", &json!({"editing": true})).unwrap();
        let mut link = link();
        link.gpu_composite_enabled = true;
        link.brush_device = Some(brush.clone());
        let aux = Some(AuxView::QuickMask);
        let display = |scene: &SceneSync| {
            let gpu = &mut *brush.0.lock().unwrap();
            if let Some((mesh, id)) = &scene.mesh {
                gpu.renderer.set_mesh(&gpu.device, &gpu.queue, mesh, *id);
            }
            let (_, errors, _) = scene.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
            assert!(errors.is_empty(), "{errors:?}");
            read_pixel(gpu, gpu.renderer.aux_texture(0).unwrap(), 32, 32)
        };
        let mut attempted = link.sync(&mut s, aux, None, 0, 0.0);
        let CompositeSubmission { failed, .. } = attempted.composites.pop().expect("material was queued for GPU composition");
        assert!(attempted.composites.is_empty());
        failed.store(true, Ordering::Release);
        display(&attempted);
        drop(attempted);

        let mut first = link.sync(&mut s, aux, None, 0, 0.0);
        assert_eq!(link.compositor_status().0, "Layers: CPU");
        assert!(!first.quick_masks.is_empty());
        assert!(first.tiles.iter().any(|(_, kind, ..)| *kind == DisplayKind::BaseColor));

        // Simulate a frame where CPU composition finished but the BaseColor upload remains queued
        first.tiles.retain(|(_, kind, ..)| *kind != DisplayKind::BaseColor);
        let before = display(&first);
        let revision = (s.caches[0].revision, s.caches[0].material_revision, s.quick_mask.revision);
        s.caches[0].upload.insert((0, 0));
        let second = link.sync(&mut s, aux, None, 0, 0.0);
        assert_eq!(revision, (s.caches[0].revision, s.caches[0].material_revision, s.quick_mask.revision));
        assert!(second.tiles.iter().any(|(_, kind, ..)| *kind == DisplayKind::BaseColor));
        assert_eq!(second.quick_masks.len(), 1);
        assert_ne!(display(&second), before);

        s.camera.set_angles(0.0, 1.45);
        s.camera.ortho = true;
        s.camera.distance = 1.8;
        s.viewport = Vec2::splat(400.0);
        s.brush_device = link.brush_device(&s);
        assert!(s.begin_stroke(Vec2::new(144.0, 200.0), s.viewport, 1.0).unwrap());
        let live = link.sync(&mut s, aux, None, 0, 0.0);
        assert!(s.quick_mask_stroke(0).is_some_and(|stroke| stroke.device.is_some()));
        display(&live);
        assert!(s.continue_stroke(Vec2::new(256.0, 200.0), 1.0));
        let live = link.sync(&mut s, aux, None, 0, 0.0);
        assert!(s.quick_mask_stroke(0).is_some_and(|stroke| stroke.device.is_some()));
        display(&live);

        // The explicit CPU preference still materializes coverage before the CPU overlay
        link.prefer_gpu_layers = false;
        let fallback = link.sync(&mut s, aux, None, 0, 0.0);
        assert!(fallback.release_quick_mask && fallback.quick_masks.is_empty() && !fallback.aux.is_empty());
        assert!(s.quick_mask_stroke(0).is_some_and(|stroke| stroke.device.is_none()));
        s.end_stroke().unwrap();
        assert!(s.quick_mask.masks[&0].allocated_count() > 0);
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn check_gpu_quick_mask(size: u32, gpu: Headless, cpu_fallback: bool) {
        use texturecraft_engine::texel::from_u16;

        let brush = Arc::new(HeadlessBrush(Mutex::new(gpu)));
        let mut s = Session::new_project("GPU Quick Mask", primitives::plane(1.0, 1), "builtin:plane", None, size).unwrap();
        execute(&mut s, "layer.add.fill", &json!({"color": [0.0, 0.5, 0.0]})).unwrap();
        execute(&mut s, "layer.add.paint", &json!({})).unwrap();
        let layer = s.selected_layer().unwrap();
        execute(&mut s, "mask.add.white", &json!({})).unwrap();
        execute(&mut s, "tool.brush", &json!({"size": 15, "hardness": 100, "opacity": 100, "flow": 100})).unwrap();
        execute(&mut s, "tool.material", &json!({"channel": "baseColor", "solo": true, "color": [0.0, 0.0, 1.0]})).unwrap();
        let mut link = link();
        link.gpu_composite_enabled = true;
        link.brush_device = Some(brush.clone());
        let center = Vec2::splat(0.5);
        let outside = Vec2::new(0.8, 0.5);
        let aux = Some(AuxView::QuickMask);
        let display = |scene: SceneSync, inspect_aux: bool| {
            let gpu = &mut *brush.0.lock().unwrap();
            if let Some((mesh, id)) = &scene.mesh {
                gpu.renderer.set_mesh(&gpu.device, &gpu.queue, mesh, *id);
            }
            let (reset, errors, _) = scene.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
            assert!(errors.is_empty(), "{size}²: {errors:?}");
            let _ = reset;
            for (ts, extent, bytes) in &scene.aux {
                gpu.renderer.upload_aux(&gpu.device, &gpu.queue, *ts, *extent, bytes);
            }
            let tex = if inspect_aux { gpu.renderer.aux_texture(0).unwrap() } else { gpu.renderer.display_textures()[0][0] };
            [center, outside].map(|uv| {
                let p = (uv * tex.width() as f32).as_uvec2();
                read_pixel(gpu, tex, p.x, p.y)
            })
        };
        let base = display(link.sync(&mut s, None, None, 0, 0.0), false);
        s.view = ViewMode::Mask(layer);
        let layer_mask = display(link.sync(&mut s, Some(AuxView::Mask(layer)), None, 0, 0.0), true);
        assert_eq!(layer_mask[0], [255; 4]);

        execute(&mut s, "viewport.quickMask", &json!({"enabled": true})).unwrap();
        execute(&mut s, "viewport.quickMask.edit", &json!({"editing": true})).unwrap();
        let overlay = link.sync(&mut s, aux, None, 0, 0.0);
        assert_eq!(link.compositor_status().0, "Layers: GPU");
        assert_eq!(overlay.quick_masks.len(), 1);
        assert!(overlay.tiles.is_empty() && overlay.aux.is_empty());
        let blocked = display(overlay, true);
        assert!(blocked[0][0] > base[0][0] && blocked[0][1] < base[0][1]);
        let edit = |s: &mut Session, link: &mut GpuLink, tool: &str| {
            execute(s, tool, &json!({})).unwrap();
            s.brush_device = link.brush_device(s);
            s.begin_stroke_uv(center, 1.0).unwrap();
            assert!(s.quick_mask_stroke(0).is_some_and(|stroke| stroke.device.is_some()));
            let scene = link.sync(s, aux, None, 0, 0.0);
            assert!(scene.composites.is_empty() && scene.tiles.is_empty() && scene.aux.is_empty());
            let preview = display(scene, true);
            s.end_stroke().unwrap();
            assert!(s.doc.pixels.layer(layer, Channel::BaseColor).is_none());
            let committed = display(link.sync(s, aux, None, 0, 0.0), true);
            assert_eq!(preview, committed);
            committed
        };
        let clear = edit(&mut s, &mut link, "tool.paint");
        assert!(clear[0].into_iter().zip(base[0]).all(|(a, b)| a.abs_diff(b) <= 1));
        assert_eq!(clear[1], blocked[1]);
        assert_eq!(edit(&mut s, &mut link, "tool.eraser"), blocked);
        assert_eq!(edit(&mut s, &mut link, "tool.paint"), clear);
        execute(&mut s, "viewport.quickMask.invert", &json!({})).unwrap();
        let inverted = display(link.sync(&mut s, aux, None, 0, 0.0), true);
        assert_eq!(inverted, [blocked[0], clear[0]]);

        if cpu_fallback {
            link.prefer_gpu_layers = false;
            assert!(link.brush_device(&s).is_none());
            let scene = link.sync(&mut s, aux, None, 0, 0.0);
            assert!(scene.quick_masks.is_empty() && !scene.aux.is_empty());
            assert_eq!(link.compositor_status().0, "Layers: CPU");
            display(scene, true);
            link.prefer_gpu_layers = true;
            assert_eq!(display(link.sync(&mut s, aux, None, 0, 0.0), true), inverted);
            assert_eq!(link.compositor_status().0, "Layers: GPU");
        }

        execute(&mut s, "viewport.quickMask.edit", &json!({"editing": false})).unwrap();
        assert_eq!(s.view, ViewMode::Mask(layer));
        assert_eq!(display(link.sync(&mut s, Some(AuxView::Mask(layer)), None, 0, 0.0), true), layer_mask);
        s.view = ViewMode::Material;
        s.target = StackTarget::Content;
        display(link.sync(&mut s, None, None, 0, 0.0), false);
        let paint = |s: &mut Session, link: &mut GpuLink, uv| {
            s.brush_device = link.brush_device(s);
            s.begin_stroke_uv(uv, 1.0).unwrap();
            assert!(s.device_stroke().is_some());
            let scene = link.sync(s, None, None, 0, 0.0);
            assert!(scene.tiles.is_empty());
            let pixels = display(scene, false);
            s.end_stroke().unwrap();
            let _ = display(link.sync(s, None, None, 0, 0.0), false);
            pixels
        };
        assert_eq!(paint(&mut s, &mut link, center)[0], base[0], "inverted Quick Mask blocks the painted center");
        let painted = paint(&mut s, &mut link, outside);
        assert!(painted[1][2] > painted[1][1], "inverted Quick Mask allows painting outside");
        execute(&mut s, "viewport.quickMask", &json!({"enabled": false})).unwrap();
        let unlimited = paint(&mut s, &mut link, center);
        assert!(unlimited[0][2] > unlimited[0][1]);
        let center = s.doc.pixels.layer(layer, Channel::BaseColor).unwrap().get(size / 2, size / 2);
        assert!(from_u16(center[3]) > 0.9);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn quick_mask_edits_and_limits_gpu_strokes_without_switching_material_to_cpu() {
        let Ok(gpu) = Headless::for_tests() else { return };
        check_gpu_quick_mask(128, gpu, true);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    #[ignore = "native 4K/8K GPU regression; requires an adapter with sufficient VRAM"]
    fn smoke_gpu_quick_mask_at_4k_and_8k() {
        for size in [4096, 8192] {
            check_gpu_quick_mask(size, Headless::for_tests().unwrap(), false);
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn projection_session(size: u32, mask_view: bool, tool: &str) -> (Session, LayerId) {
        let mut session = Session::new_project("GPU projection", primitives::plane(1.0, 1), "builtin:plane", None, size).unwrap();
        session.camera.set_angles(0.0, 1.45);
        session.camera.ortho = true;
        session.camera.distance = 1.8;
        session.viewport = Vec2::splat(400.0);
        if mask_view {
            execute(&mut session, "layer.add.fill", &json!({"color": [1.0, 0.0, 0.0]})).unwrap();
            execute(&mut session, "mask.add.black", &json!({})).unwrap();
        }
        let layer = session.selected_layer().unwrap();
        if mask_view {
            session.view = ViewMode::Mask(layer);
        }

        // Three authored sRGB bands with distinct colors and alpha, away from sample boundaries
        let stencil = image::RgbaImage::from_fn(24, 24, |x, _| {
            image::Rgba(match x / 8 {
                0 => [241, 107, 35, 0],
                1 => [204, 24, 32, 128],
                _ => [31, 194, 113, 240],
            })
        });
        let mut png = Vec::new();
        stencil.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let name = session.import_resource_bytes("projection-bands.png", png).unwrap();
        assert!(session.images[&name].srgb);
        execute(&mut session, tool, &json!({})).unwrap();
        execute(&mut session, "tool.stencil", &json!({"image": name, "scale": 0.48, "rotation": 15, "center": [0.04, -0.02]})).unwrap();
        execute(&mut session, "tool.material", &json!({"channel": "baseColor", "solo": true, "color": [0.25, 0.8, 1.0], "maskValue": 0.65})).unwrap();
        execute(&mut session, "tool.brush", &json!({"size": 12, "hardness": 100, "opacity": 83, "spacing": 20})).unwrap();
        (session, layer)
    }

    #[cfg(not(target_arch = "wasm32"))]
    /// `tool` paints through the stencil: the Projection tool paints its colors, the Paint tool
    /// its own color scaled by the stencil's stored gray times alpha.
    fn check_gpu_projection_stroke(size: u32, gpu: Headless, cpu_oracle: bool, tool: &str) {
        use texturecraft_engine::texel::TILE;

        let brush = Arc::new(HeadlessBrush(Mutex::new(gpu)));
        let screen = [144.0, 200.0, 256.0].map(|x| Vec2::new(x, 200.0));
        let dab = |session: &mut Session| {
            assert!(session.begin_stroke(screen[0], session.viewport, 1.0).unwrap());
            for point in &screen[1..] {
                assert!(session.continue_stroke(*point, 1.0));
            }
        };
        let texel = |uv: Vec2, extent: u32| {
            let pixel = (uv * extent as f32).as_uvec2();
            (pixel.x.min(extent - 1), pixel.y.min(extent - 1))
        };
        for mask_view in [false, true] {
            let (mut session, layer) = projection_session(size, mask_view, tool);
            let uvs = screen.map(|point| session.pick(point, session.viewport).unwrap().uv);
            let aux = mask_view.then_some(AuxView::Mask(layer));
            let mut link = link();
            link.gpu_composite_enabled = true;
            link.brush_device = Some(brush.clone());
            let display = |scene: SceneSync| {
                assert_eq!(scene.composites.len(), 1);
                assert_eq!(scene.composites[0].program.is_mask_preview(), mask_view);
                assert!(scene.tiles.is_empty() && scene.aux.is_empty());
                let gpu = &mut *brush.0.lock().unwrap();
                if let Some((mesh, id)) = &scene.mesh {
                    gpu.renderer.set_mesh(&gpu.device, &gpu.queue, mesh, *id);
                }
                let (_, errors, _) = scene.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
                assert!(errors.is_empty(), "{size}², mask view {mask_view}: {errors:?}");
                let texture = if mask_view { gpu.renderer.aux_texture(0).unwrap() } else { gpu.renderer.display_textures()[0][0] };
                uvs.map(|uv| {
                    let (x, y) = texel(uv, texture.width());
                    read_pixel(gpu, texture, x, y)
                })
            };
            let compare_pixels = |actual: [[u8; 4]; 3], expected: [[u8; 4]; 3]| {
                for (actual, expected) in actual.into_iter().zip(expected) {
                    assert!(
                        actual.into_iter().zip(expected).all(|(gpu, cpu)| gpu.abs_diff(cpu) <= 2),
                        "{size}², mask view {mask_view}: {actual:?} vs {expected:?}"
                    );
                }
            };
            let baseline = display(link.sync(&mut session, aux, None, 0, 0.0));
            session.brush_device = link.brush_device(&session);
            dab(&mut session);
            assert!(session.device_stroke().is_some(), "{size}², mask view {mask_view}");
            let live = display(link.sync(&mut session, aux, None, 0, 0.0));
            assert!(session.doc.pixels.layer(layer, Channel::BaseColor).is_none() && session.doc.pixels.masks.is_empty());
            assert!(live[0].into_iter().zip(baseline[0]).all(|(live, before)| live.abs_diff(before) <= 1), "transparent stencil pixels do not paint");
            if mask_view {
                assert!(live[2][0] > live[1][0] && live[1][0] > live[0][0], "mask coverage follows stencil alpha");
                assert!(live.into_iter().all(|[r, g, b, _]| r == g && r == b));
            } else if tool == "tool.projection" {
                assert!(live[1][0] > live[1][1] && live[2][1] > live[2][0], "the material takes the stencil's two ink colors");
            } else {
                assert!(live[2] != baseline[2] && live[2][2] > live[2][0], "the tool's color shows through the stencil: {live:?}");
            }

            session.cancel_stroke();
            assert_eq!(display(link.sync(&mut session, aux, None, 0, 0.0)), baseline);
            session.brush_device = link.brush_device(&session);
            dab(&mut session);
            assert!(session.device_stroke().is_some());
            compare_pixels(display(link.sync(&mut session, aux, None, 0, 0.0)), live);
            session.end_stroke().unwrap();
            let fallback =
                session.log.iter().find(|entry| entry.message.starts_with("GPU stencil readback") || entry.message.starts_with("GPU stroke readback failed"));
            assert!(fallback.is_none(), "projection must commit through GPU readback: {fallback:?}");
            if mask_view {
                assert!(session.doc.pixels.masks.values().any(|pixels| pixels.allocated_count() != 0));
            } else {
                assert!(session.doc.pixels.layer(layer, Channel::BaseColor).is_some_and(|pixels| pixels.allocated_count() != 0));
            }
            let committed = display(link.sync(&mut session, aux, None, 0, 0.0));
            compare_pixels(committed, live);

            if cpu_oracle {
                let (mut cpu, layer) = projection_session(size, mask_view, tool);
                dab(&mut cpu);
                assert!(cpu.device_stroke().is_none());
                cpu.end_stroke().unwrap();
                cpu.update();
                let expected = if mask_view {
                    let rgba = cpu.mask_view_rgba(layer, (size, size)).unwrap();
                    uvs.map(|uv| {
                        let (x, y) = texel(uv, size);
                        let i = ((y * size + x) * 4) as usize;
                        rgba[i..i + 4].try_into().unwrap()
                    })
                } else {
                    uvs.map(|uv| {
                        let (x, y) = texel(uv, size);
                        let tile = display_tile_bytes(
                            &cpu.caches[0].composite,
                            &Default::default(),
                            AoMixing::Multiply,
                            DisplayKind::BaseColor,
                            x / TILE,
                            y / TILE,
                            0,
                        );
                        let i = ((y % TILE * TILE + x % TILE) * 4) as usize;
                        tile[i..i + 4].try_into().unwrap()
                    })
                };
                compare_pixels(live, expected);
                compare_pixels(committed, expected);
            }
            session.undo().unwrap();
            assert!(session.doc.pixels.layer(layer, Channel::BaseColor).is_none() && session.doc.pixels.masks.is_empty());
            assert_eq!(display(link.sync(&mut session, aux, None, 0, 0.0)), baseline);
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn gpu_projection_previews_cancels_commits_and_undoes_in_both_views() {
        let Ok(gpu) = Headless::for_tests() else { return };
        check_gpu_projection_stroke(128, gpu, true, "tool.projection");
    }

    /// A plane with soft paint (or, in the mask view, a soft mask blob) at screen x 144 to clone
    /// from, and the layer the clone paints on. `pattern`: the Paint tool with a brush material
    /// paints instead, its pattern carried like a clone.
    #[cfg(not(target_arch = "wasm32"))]
    fn clone_session(size: u32, mask_view: bool, from_layer: bool, pattern: bool) -> (Session, LayerId) {
        let mut session = Session::new_project("GPU clone", primitives::plane(1.0, 1), "builtin:plane", None, size).unwrap();
        session.camera.set_angles(0.0, 1.45);
        session.camera.ortho = true;
        session.camera.distance = 1.8;
        session.viewport = Vec2::splat(400.0);
        if mask_view {
            execute(&mut session, "layer.add.fill", &json!({"color": [1.0, 0.0, 0.0]})).unwrap();
            execute(&mut session, "mask.add.black", &json!({})).unwrap();
        } else {
            execute(&mut session, "layer.add.paint", &json!({})).unwrap();
        }
        execute(&mut session, "tool.paint", &json!({})).unwrap();
        execute(&mut session, "tool.material", &json!({"channel": "baseColor", "solo": true, "color": [0.9, 0.3, 0.1], "maskValue": 0.8})).unwrap();
        execute(&mut session, "tool.brush", &json!({"size": 10, "hardness": 30, "opacity": 90, "spacing": 20})).unwrap();
        assert!(session.begin_stroke(Vec2::new(144.0, 200.0), session.viewport, 1.0).unwrap());
        session.end_stroke().unwrap();
        if !mask_view && !from_layer {
            execute(&mut session, "layer.add.paint", &json!({})).unwrap();
        }
        let layer = session.selected_layer().unwrap();
        if mask_view {
            session.view = ViewMode::Mask(layer);
        }
        if pattern {
            execute(&mut session, "tool.material", &json!({"material": "cobblestone"})).unwrap();
            execute(&mut session, "tool.brush", &json!({"size": 8, "hardness": 60, "opacity": 85, "spacing": 20})).unwrap();
            return (session, layer);
        }

        execute(&mut session, "tool.clone", &json!({})).unwrap();
        let from = if from_layer { "layer" } else { "composite" };
        execute(&mut session, "tool.brush", &json!({"size": 8, "hardness": 60, "opacity": 85, "spacing": 20, "cloneSource": from})).unwrap();
        execute(&mut session, "tool.cloneSource", &json!({"x": 140.0, "y": 200.0})).unwrap();
        (session, layer)
    }

    /// Clone strokes paint their alpha on the GPU brush and show the source's values live and
    /// committed as the CPU clone does: from the composite, from one layer (its soft coverage
    /// weighs every dab), on a mask, and the brush material's pattern.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn gpu_clone_strokes_match_the_cpu() {
        use texturecraft_engine::texel::TILE;

        let Ok(gpu) = Headless::for_tests() else { return };
        let brush = Arc::new(HeadlessBrush(Mutex::new(gpu)));
        let size = 128;
        let screen = [250.0, 256.0, 262.0].map(|x| Vec2::new(x, 200.0));
        let probes: Vec<Vec2> = (0..15).map(|i| Vec2::new(240.0 + i as f32 * 3.0, 200.0)).collect();
        for (mask_view, from_layer, pattern) in [(false, false, false), (false, true, false), (true, false, false), (false, false, true)] {
            let case = format!("mask view {mask_view}, from layer {from_layer}, pattern {pattern}");
            let stroke = |session: &mut Session| {
                assert!(session.begin_stroke(screen[0], session.viewport, 1.0).unwrap());
                for point in &screen[1..] {
                    assert!(session.continue_stroke(*point, 1.0));
                }
            };
            let (mut session, layer) = clone_session(size, mask_view, from_layer, pattern);
            let texels: Vec<(u32, u32)> = probes
                .iter()
                .map(|point| {
                    let pixel = (session.pick(*point, session.viewport).unwrap().uv * size as f32).as_uvec2();
                    (pixel.x.min(size - 1), pixel.y.min(size - 1))
                })
                .collect();
            let aux = mask_view.then_some(AuxView::Mask(layer));
            let mut link = link();
            link.gpu_composite_enabled = true;
            link.brush_device = Some(brush.clone());
            let display = |link: &mut GpuLink, session: &mut Session| -> Vec<[u8; 4]> {
                let scene = link.sync(session, aux, None, 0, 0.0);
                let gpu = &mut *brush.0.lock().unwrap();
                if let Some((mesh, id)) = &scene.mesh {
                    gpu.renderer.set_mesh(&gpu.device, &gpu.queue, mesh, *id);
                }
                let (_, errors, _) = scene.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
                assert!(errors.is_empty(), "{case}: {errors:?}");
                let texture = if mask_view { gpu.renderer.aux_texture(0).unwrap() } else { gpu.renderer.display_textures()[0][0] };
                texels.iter().map(|&(x, y)| read_pixel(gpu, texture, x, y)).collect()
            };
            let baseline = display(&mut link, &mut session);
            session.brush_device = link.brush_device(&session);
            stroke(&mut session);
            assert!(session.device_stroke().is_some(), "{case}: the clone runs on the GPU brush");
            let cpu_source = session.log.entries().iter().any(|entry| entry.message.starts_with("GPU clone or smudge source composited on the CPU"));
            assert!(!cpu_source, "{case}: the GPU compositor writes the source");
            let live = display(&mut link, &mut session);
            session.end_stroke().unwrap();
            let committed = display(&mut link, &mut session);
            assert_ne!(live, baseline, "{case}: the clone shows live");

            let (mut cpu, layer) = clone_session(size, mask_view, from_layer, pattern);
            stroke(&mut cpu);
            assert!(cpu.device_stroke().is_none());
            cpu.end_stroke().unwrap();
            cpu.update();
            let expected: Vec<[u8; 4]> = if mask_view {
                let rgba = cpu.mask_view_rgba(layer, (size, size)).unwrap();
                texels.iter().map(|&(x, y)| rgba[((y * size + x) * 4) as usize..][..4].try_into().unwrap()).collect()
            } else {
                texels
                    .iter()
                    .map(|&(x, y)| {
                        let tile = display_tile_bytes(
                            &cpu.caches[0].composite,
                            &Default::default(),
                            AoMixing::Multiply,
                            DisplayKind::BaseColor,
                            x / TILE,
                            y / TILE,
                            0,
                        );
                        tile[((y % TILE * TILE + x % TILE) * 4) as usize..][..4].try_into().unwrap()
                    })
                    .collect()
            };
            for (index, ((live, committed), expected)) in live.iter().zip(&committed).zip(&expected).enumerate() {
                let near = |actual: &[u8; 4]| actual.iter().zip(expected).all(|(a, b)| a.abs_diff(*b) <= 2);
                assert!(near(live) && near(committed), "{case}, probe {index}: live {live:?}, committed {committed:?}, CPU {expected:?}");
            }
        }
    }

    /// Smudge strokes drag the composite on the GPU brush, stamp by stamp, and show live and
    /// committed what the CPU smudge does: across the edge of a soft blob, with symmetry, where
    /// every copy drags its own trail, and on a mask. The GPU compositor writes the source. The
    /// stroke runs along a texel edge, where each stamp's center is a tie.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn gpu_smudge_strokes_match_the_cpu() {
        use texturecraft_engine::texel::TILE;

        let Ok(gpu) = Headless::for_tests() else { return };
        let brush = Arc::new(HeadlessBrush(Mutex::new(gpu)));
        let size = 128;
        let screen: Vec<Vec2> = (0..9).map(|i| Vec2::new(132.0 + i as f32 * 4.0, 200.0)).collect();
        let probes: Vec<Vec2> = (0..15).flat_map(|i| [Vec2::new(128.0 + i as f32 * 4.0, 200.0), Vec2::new(272.0 - i as f32 * 4.0, 200.0)]).collect();

        // A pass-through smudge samples the stack while a normal layer samples its own covered paint
        for (symmetry, switch, mask_view, pass_through) in
            [(false, false, false, false), (true, false, false, false), (true, true, false, false), (false, false, true, false), (false, false, false, true)]
        {
            let case = format!("symmetry {symmetry}, switch to the CPU {switch}, mask view {mask_view}, pass through {pass_through}");
            let smudge_session = || {
                let (mut session, _) = clone_session(size, mask_view, true, false);
                if pass_through {
                    execute(&mut session, "layer.blend", &json!({"channel": "all", "mode": "passthrough"})).unwrap();
                }
                execute(&mut session, "tool.smudge", &json!({})).unwrap();
                execute(&mut session, "tool.brush", &json!({"size": 8, "hardness": 60, "spacing": 10, "smudgeStrength": 80, "symmetryX": symmetry})).unwrap();
                session
            };

            // Switching halfway, the CPU continues the device's trails
            let stroke = |session: &mut Session| {
                assert!(session.begin_stroke(screen[0], session.viewport, 1.0).unwrap());
                for (index, point) in screen[1..].iter().enumerate() {
                    if switch && index == 4 {
                        session.materialize_device_stroke(Some("test"));
                    }
                    assert!(session.continue_stroke(*point, 1.0));
                }
            };
            let mut session = smudge_session();
            let layer = session.selected_layer().unwrap();
            let aux = mask_view.then_some(AuxView::Mask(layer));
            let texels: Vec<(u32, u32)> = probes
                .iter()
                .map(|point| {
                    let pixel = (session.pick(*point, session.viewport).unwrap().uv * size as f32).as_uvec2();
                    (pixel.x.min(size - 1), pixel.y.min(size - 1))
                })
                .collect();
            let mut link = link();
            link.gpu_composite_enabled = true;
            link.brush_device = Some(brush.clone());
            let display = |link: &mut GpuLink, session: &mut Session| -> Vec<[u8; 4]> {
                let scene = link.sync(session, aux, None, 0, 0.0);
                let gpu = &mut *brush.0.lock().unwrap();
                if let Some((mesh, id)) = &scene.mesh {
                    gpu.renderer.set_mesh(&gpu.device, &gpu.queue, mesh, *id);
                }
                let (_, errors, _) = scene.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
                assert!(errors.is_empty(), "{case}: {errors:?}");
                let texture = if mask_view { gpu.renderer.aux_texture(0).unwrap() } else { gpu.renderer.display_textures()[0][0] };
                texels.iter().map(|&(x, y)| read_pixel(gpu, texture, x, y)).collect()
            };
            let baseline = display(&mut link, &mut session);
            session.brush_device = link.brush_device(&session);
            stroke(&mut session);
            assert_eq!(session.device_stroke().is_some(), !switch, "{case}: the smudge runs on the GPU brush");
            let cpu_source = session.log.entries().iter().any(|entry| entry.message.starts_with("GPU clone or smudge source composited on the CPU"));
            assert!(!cpu_source, "{case}: the GPU compositor writes the source");
            let live = display(&mut link, &mut session);
            session.end_stroke().unwrap();
            let committed = display(&mut link, &mut session);
            assert_ne!(live, baseline, "{case}: the smudge shows live");

            let mut cpu = smudge_session();
            stroke(&mut cpu);
            assert!(cpu.device_stroke().is_none());
            cpu.end_stroke().unwrap();
            cpu.update();
            let expected: Vec<[u8; 4]> = if mask_view {
                let rgba = cpu.mask_view_rgba(layer, (size, size)).unwrap();
                texels.iter().map(|&(x, y)| rgba[((y * size + x) * 4) as usize..][..4].try_into().unwrap()).collect()
            } else {
                texels
                    .iter()
                    .map(|&(x, y)| {
                        let tile = display_tile_bytes(
                            &cpu.caches[0].composite,
                            &Default::default(),
                            AoMixing::Multiply,
                            DisplayKind::BaseColor,
                            x / TILE,
                            y / TILE,
                            0,
                        );
                        tile[((y % TILE * TILE + x % TILE) * 4) as usize..][..4].try_into().unwrap()
                    })
                    .collect()
            };
            assert_ne!(expected, baseline, "{case}: the CPU smudge changes the probes");

            // Every committed texel, off the probes' rows too, within 2/255
            let target = |session: &Session| {
                let image = if mask_view { session.doc.pixels.masks.values().next() } else { session.doc.pixels.layer(layer, Channel::BaseColor) };
                image.cloned().unwrap()
            };
            let (gpu_pixels, cpu_pixels) = (target(&session), target(&cpu));
            for (x, y) in (0..size).flat_map(|y| (0..size).map(move |x| (x, y))) {
                let (gpu_value, cpu_value) = (gpu_pixels.get(x, y), cpu_pixels.get(x, y));
                let near = gpu_value.iter().zip(&cpu_value).all(|(a, b)| a.abs_diff(*b) <= 2 * 257);
                assert!(near, "{case}: committed texel ({x}, {y}) {gpu_value:?}, CPU {cpu_value:?}");
            }
            for (index, ((live, committed), expected)) in live.iter().zip(&committed).zip(&expected).enumerate() {
                let near = |actual: &[u8; 4]| actual.iter().zip(expected).all(|(a, b)| a.abs_diff(*b) <= 2);
                assert!(near(live) && near(committed), "{case}, probe {index}: live {live:?}, committed {committed:?}, CPU {expected:?}");
            }
        }
    }

    /// Any other brush tool paints through the stencil's gray on the GPU brush, as on the CPU.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn gpu_mask_stencil_strokes_match_the_cpu_in_both_views() {
        let Ok(gpu) = Headless::for_tests() else { return };
        check_gpu_projection_stroke(128, gpu, true, "tool.paint");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    #[ignore = "native 4K/8K GPU regression; requires an adapter with sufficient VRAM"]
    fn smoke_gpu_projection_at_4k_and_8k() {
        for size in [4096, 8192] {
            check_gpu_projection_stroke(size, Headless::for_tests().unwrap(), false, "tool.projection");
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    #[ignore = "GPU benchmark"]
    fn bench_gpu_layer_stack() {
        use std::time::Instant;
        use texturecraft_render::headless::Headless;
        let mut h = Headless::for_tests().unwrap();
        for size in [1024, 4096, 8192] {
            let mut s = procedural_stack(size);
            let program = CompositeProgram::compile(&s.doc.project, &s.doc.pixels, 0).unwrap();
            h.renderer.set_texture_sets(&h.device, &h.queue, &[((size, size), 0)], 1);
            for pass in ["first", "warm"] {
                let t = Instant::now();
                h.renderer.composite_on_gpu(&h.device, &h.queue, 0, &program).unwrap();
                h.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None }).unwrap();
                println!("[{size}²] {} GPU compositor, {pass}: {:?}", h.adapter_name, t.elapsed());
            }
            let t = Instant::now();
            s.update();
            println!("[{size}²] CPU compositor: {:?}", t.elapsed());
        }
    }

    /// Input to the first rendered pixel of the new color. Readback synchronizes every
    /// offscreen frame; window-system presentation and monitor latency are excluded.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    #[ignore = "GPU benchmark"]
    fn bench_brush_upload_latency() {
        use texturecraft_render::{Shade, ViewKind, headless::Headless};
        let mut s = Session::new_project("latency", primitives::plane(1.0, 1), "builtin:plane", None, 1024).unwrap();
        execute(&mut s, "tool.brush", &json!({"size": 3, "hardness": 100})).unwrap();
        let mut gpu = link();
        let mut h = Headless::for_tests().unwrap();
        h.renderer.set_mesh(&h.device, &h.queue, &s.mesh, s.mesh_id);
        h.renderer.set_texture_sets(&h.device, &h.queue, &[((1024, 1024), 0)], 1);
        let uv = Vec2::new(15.5, 5.5) / 16.0;
        let frame = Frame {
            view_id: 2,
            size: [256, 256],
            kind: ViewKind::Uv { ts: 0, zoom: 2.0 / 0.92, pan: [(1.0 - 2.0 * uv.x) * 2.0, (2.0 * uv.y - 1.0) * 2.0], rotation: 0.0 },
            camera: s.camera,
            shade: Shade { view_mode: 1, channel: 0, ..Default::default() },
            visible: vec![true],
            overlay: vec![],
        };
        let mut draw = |s: &mut Session| {
            let scene = gpu.sync(s, None, None, 0, FRAME_BUDGET_MS);
            for (ts, kind, x, y, data) in &scene.tiles {
                h.renderer.upload_display_tile(&h.device, &h.queue, *ts, *kind, *x, *y, data, scene.tile_shift);
            }
            let (width, height, pixels) = h.render(&frame).unwrap();
            let offset = ((height / 2 * width + width / 2) * 4) as usize;
            [pixels[offset], pixels[offset + 1]]
        };
        s.update();
        while !s.caches[0].upload.is_empty() {
            draw(&mut s);
        }
        let all = texturecraft_engine::compose::all_tiles(1024, 1024);
        for backlog in [false, true] {
            let mut elapsed = Vec::new();
            let mut frames = Vec::new();
            for pass in 0..36 {
                let red = pass % 2 == 0;
                let color = if red { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
                execute(&mut s, "tool.material", &json!({"channel": "baseColor", "color": color})).unwrap();
                if backlog {
                    s.caches[0].upload.extend(all.iter().copied());
                }
                let start = std::time::Instant::now();
                s.begin_stroke_uv(uv, 1.0).unwrap();
                let mut count = 0;
                loop {
                    let [r, g] = draw(&mut s);
                    count += 1;
                    if (red && r.saturating_sub(g) > 64) || (!red && g.saturating_sub(r) > 64) {
                        break;
                    }

                    assert!(count < 6, "brush pixel must change, got {r}, {g} at pass {pass}");
                }
                if pass >= 4 {
                    elapsed.push(start.elapsed());
                    frames.push(count);
                }
                s.end_stroke().unwrap();
                s.update();
                while !s.caches[0].upload.is_empty() {
                    draw(&mut s);
                }
            }
            elapsed.sort_unstable();
            frames.sort_unstable();
            println!("backlog={backlog}, 32 dabs: {} frames at median, input to GPU readback P50 {:.2?}, P95 {:.2?}", frames[15], elapsed[15], elapsed[30]);
        }
    }

    /// Time the UI's actual tile packing, excluding GPU submission and presentation.
    #[test]
    #[ignore = "benchmark"]
    fn bench_viewport_upload_preparation() {
        let mut gpu = link();
        let mut s = session(true);
        s.update();
        for shift in [0, 1, 2] {
            let mut times = Vec::new();
            let mut payload = 0;
            for pass in 0..105 {
                s.caches[0].upload = [(0, 0), (1, 0), (0, 1), (1, 1)].into();
                let start = std::time::Instant::now();
                let scene = gpu.sync(&mut s, None, None, shift, 0.0);
                let elapsed = start.elapsed();
                payload = scene.tiles.iter().map(|tile| tile.4.len()).sum::<usize>();
                std::hint::black_box(scene);
                if pass >= 5 {
                    times.push(elapsed);
                }
            }
            times.sort_unstable();
            println!("display shift {shift}: {payload} staging bytes, 100 frames, packing P50 {:.2?} P95 {:.2?}", times[49], times[94]);
        }
    }

    #[test]
    fn removed_texture_sets_release_kind_records() {
        let mut gpu = link();
        for texture_set in 0..64 {
            gpu.sent.insert(texture_set, BTreeSet::from([DisplayKind::Emissive]));
        }
        gpu.sync(&mut session(false), None, None, 0, 0.0);

        assert_eq!(gpu.sent.len(), 1);
        assert!(gpu.sent.contains_key(&0));
        eprintln!("sent records: 64 -> {}", gpu.sent.len());
    }
}
