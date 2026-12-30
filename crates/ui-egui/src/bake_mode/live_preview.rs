//! The map preview: while Mesh Map Settings shows a map's settings, the 3D view shows that map on the model, re-baked small on a worker as the settings change

use crate::bake_scene::SharedHandle;
use std::collections::BTreeMap;
use std::sync::Arc;

use craft::host::queue::{JobQueue, Priority};
use texturecraft_engine::bake::{BakeOutput, Progress};
use texturecraft_engine::core::{BakePaintTarget, BakeResolution, BakedMap};
use texturecraft_engine::{Result, StreamedMap};

use super::live_preview_target::LivePreviewTarget;
use super::preview_input::PreviewInput;
use super::running_preview::RunningPreview;
use crate::TextureCraftApp;
use crate::docking::Panel;
use crate::i18n::{baked_map_label, tr, trf};
use crate::jobs::{self, AppJobs, Taken};
use crate::state::Mode;

/// Sizes a dragged slider's previews step through, smallest first
const DRAG_SIZES: [BakeResolution; 5] = [BakeResolution::R64, BakeResolution::R128, BakeResolution::R256, BakeResolution::R512, BakeResolution::R1024];

/// A drag preview this quick bakes one size up next time
const DRAG_STEP_UP_SECONDS: f64 = 0.07;

/// A drag preview this slow bakes one size down next time
const DRAG_STEP_DOWN_SECONDS: f64 = 0.14;

/// A finished preview bake: the size it baked at, whether a dragged slider asked for it, how long it took (measured only for drag bakes) and what it made
struct PreviewDone {
    size: BakeResolution,
    dragging: bool,
    seconds: f64,
    output: Result<BakeOutput>,
}

/// The map preview's state: what it shows, what its picture was made from (and the session revision and size it was last checked at), the queue its bakes run on, the bake running for it and the engine cancel of that run, whether a drag still needs the full-size bake and whether its slider gesture ended this pass, whether its last bake could not start, and each map's drag size on this machine
pub(crate) struct LivePreview {
    shown: Option<LivePreviewTarget>,
    made_from: Option<PreviewInput>,
    checked_at: Option<(u64, BakeResolution)>,
    cannot_bake: bool,
    queue: JobQueue<LivePreviewTarget, PreviewDone>,
    running: Option<RunningPreview>,
    progress: Arc<Progress>,
    refine_on_release: bool,
    released: bool,
    drag_sizes: BTreeMap<BakedMap, BakeResolution>,
}

impl Drop for LivePreview {
    fn drop(&mut self) {
        // The queue cancels its job but not the engine's bake loop, which reads only this
        self.progress.cancel();
    }
}

impl LivePreview {
    /// A preview that shows nothing, baking on its own queue of `jobs`
    pub(crate) fn new(jobs: &AppJobs) -> Self {
        Self {
            shown: None,
            made_from: None,
            checked_at: None,
            cannot_bake: false,
            queue: jobs.queue("texturecraft-map-preview"),
            running: None,
            progress: Arc::new(Progress::new()),
            refine_on_release: false,
            released: false,
            drag_sizes: BTreeMap::new(),
        }
    }

    /// The map the preview shows now, if any
    pub(crate) fn shown(&self) -> Option<BakedMap> {
        self.shown.map(|target| target.map)
    }

    /// Stop the preview and give the 3D view back; a real bake calls this before it takes the view
    pub(crate) fn release(&mut self, session: &mut texturecraft_engine::Session) {
        self.cancel();
        self.refine_on_release = false;
        self.made_from = None;
        self.checked_at = None;
        self.cannot_bake = false;
        if self.shown.take().is_some() {
            session.bake_preview_end();
        }
    }

    /// Stop the running preview bake: the engine stops at its next step and the queue never delivers its result
    fn cancel(&mut self) {
        let Some(running) = self.running.take() else { return };
        self.progress.cancel();
        self.progress = Arc::new(Progress::new());
        jobs::drop_key(&self.queue, &running.target);
    }

    /// The size `map` bakes at while a slider drags: it starts small, follows how fast this machine bakes it, and never passes `chosen`
    fn drag_size(&self, map: BakedMap, chosen: BakeResolution) -> BakeResolution {
        let learned = self.drag_sizes.get(&map).copied().unwrap_or_else(|| first_drag_size(map));
        if learned.pixels() > chosen.pixels() { chosen } else { learned }
    }

    /// A drag preview of `map` at `size` took `seconds`: step its drag size up or down one size, never past `chosen`
    fn learn_drag_size(&mut self, map: BakedMap, size: BakeResolution, seconds: f64, chosen: BakeResolution) {
        let Some(index) = DRAG_SIZES.iter().position(|step| *step == size) else { return };

        let next = if seconds < DRAG_STEP_UP_SECONDS {
            DRAG_SIZES.get(index + 1).copied().filter(|bigger| bigger.pixels() <= chosen.pixels()).unwrap_or(size)
        } else if seconds > DRAG_STEP_DOWN_SECONDS {
            index.checked_sub(1).and_then(|smaller| DRAG_SIZES.get(smaller).copied()).unwrap_or(size)
        } else {
            size
        };
        self.drag_sizes.insert(map, next);
    }
}

/// The texture set and the map whose settings a Mesh Map Settings panel in front shows, in Bake mode
pub(crate) fn map_settings_shown(app: &TextureCraftApp) -> Option<LivePreviewTarget> {
    let set = app.session.ts();
    let settings = &app.session.doc.project.texture_sets.get(set)?.bake;
    let shows = app.ui.mode == Mode::Baking && app.ui.dock.is_visible(Panel::MeshMapSettings);
    shows.then(|| LivePreviewTarget { set, map: super::selected_map(app.ui.selected_baked_map, settings) })
}

/// What the preview should show: the map whose settings show, while the preview is on and no real bake runs
fn wanted(app: &TextureCraftApp) -> Option<LivePreviewTarget> {
    if !app.ui.prefs.live_preview_baking || !app.ui.bake_visualization.map_preview || app.bake.is_some() {
        return None;
    }

    map_settings_shown(app)
}

/// A slider dragged in Mesh Map Settings changed a setting (an edit update of the pass): a running drag bake finishes and shows before the newest value bakes, so pictures keep coming while the slider moves
pub(crate) fn slider_dragged(app: &mut TextureCraftApp) {
    let Some(target) = app.live_preview.shown else { return };

    app.live_preview.refine_on_release = true;

    // Web builds bake on the UI thread, so they wait for the release; a set that can't bake waits too
    if cfg!(target_arch = "wasm32") || app.live_preview.cannot_bake {
        return;
    }

    let size = app.live_preview.drag_size(target.map, app.ui.bake_visualization.map_preview_size);
    start(app, target, size, true);
}

/// A Mesh Map Settings slider gesture ended (an edit commit or cancel of the pass): the next `poll` bakes the full-size picture if the drag showed small ones. A flag, so the order against the committing command does not matter; a second pass of a frame has no edit events and sets nothing
pub(crate) fn gesture_ended(app: &mut TextureCraftApp) {
    app.live_preview.released = true;
}

/// Once a frame: follow what the preview should show, bake again when its picture is out of date, and take a finished bake (the queue's wake asks for the frame that takes it)
pub(crate) fn poll(app: &mut TextureCraftApp) {
    // A new session (a project opened, the mesh replaced) has no preview layer: start over
    if app.live_preview.shown.is_some() && !app.session.bake_preview_active() {
        app.live_preview.release(&mut app.session);
    }

    let wanted = wanted(app);
    if wanted != app.live_preview.shown {
        app.live_preview.release(&mut app.session);
        if let Some(target) = wanted {
            show(app, target);
        }
    }

    // Refine after release and refresh after external edits
    let released = std::mem::take(&mut app.live_preview.released) && app.live_preview.refine_on_release;
    if let Some(target) = app.live_preview.shown {
        let chosen = app.ui.bake_visualization.map_preview_size;

        // Compare input snapshots only after an edit or a size change
        let check = (app.session.revision, chosen);
        let unchecked = app.live_preview.checked_at != Some(check);
        let out_of_date = unchecked && !app.live_preview.refine_on_release && app.live_preview.made_from != input(app, target, chosen);
        if unchecked && !app.live_preview.refine_on_release {
            app.live_preview.checked_at = Some(check);
        }
        if released || out_of_date {
            app.live_preview.refine_on_release = false;
            start(app, target, chosen, false);
        }
    }

    take_finished(app);
}

/// Show a finished preview bake and learn the drag size from it; a failed one goes to the Log. A drag bake that waited behind it on the queue stays running
fn take_finished(app: &mut TextureCraftApp) {
    let Some(running) = &app.live_preview.running else { return };
    let target = running.target;

    let (finished, drag_timing) = match jobs::take(&app.live_preview.queue, &target) {
        Taken::Running => return,
        Taken::Done(done) => (done.output, done.dragging.then_some((done.size, done.seconds))),
        Taken::Lost => (Err(texturecraft_engine::EngineError::Other(tr("The map preview worker stopped").into())), None),
    };
    if !app.live_preview.queue.contains(&target) {
        app.live_preview.running = None;
    }

    // A failure keeps the old picture and says why
    let mut output = match finished {
        Ok(output) => output,
        Err(error) => {
            let map = tr(baked_map_label(target.map));
            app.session.log.warn("Baker", trf("The {map} preview failed: {error}", &[("map", &map), ("error", &error.to_string())]));
            return;
        }
    };

    if let Some((size, seconds)) = drag_timing {
        app.live_preview.learn_drag_size(target.map, size, seconds, app.ui.bake_visualization.map_preview_size);
    }
    if let Some(data) = output.maps.remove(&target.map) {
        let streamed = StreamedMap { map: target.map, index: 0, total: 1, resolution: output.resolution, height: output.height, data: Arc::new(data) };
        app.session.bake_preview_map(target.set, streamed);
    }
}

/// Start showing `target`: the map's last real bake at once when there is one (it may predate the settings), then a preview bake at the chosen size
fn show(app: &mut TextureCraftApp, target: LivePreviewTarget) {
    app.session.bake_preview_begin(vec![(target.set, vec![target.map])]);
    app.live_preview.shown = Some(target);

    let baked = app.session.baked(target.set).and_then(|baked| baked.maps.get(&target.map).map(|data| (baked.resolution, data.clone())));
    if let Some((resolution, data)) = baked {
        let height = (data.len() / target.map.components()).checked_div(resolution as usize).unwrap_or(0) as u32;
        app.session.bake_preview_map(target.set, StreamedMap { map: target.map, index: 0, total: 1, resolution, height, data });
    }
    start(app, target, app.ui.bake_visualization.map_preview_size, false);
}

/// What a preview of `target` at `size` would be made from now
fn input(app: &TextureCraftApp, target: LivePreviewTarget, size: BakeResolution) -> Option<PreviewInput> {
    let set = app.session.doc.project.texture_sets.get(target.set)?;
    let meshes = &app.session.doc.bake_meshes;
    let painted = [BakePaintTarget::Skew, BakePaintTarget::Cage].map(|kind| SharedHandle::of(app.session.doc.bake_paint.get(&(target.set, kind))));
    let previous_pixels = app.session.doc.baked.get(&target.set).filter(|_| !set.bake_excluded_tiles.is_empty()).and_then(|baked| baked.maps.get(&target.map));

    Some(PreviewInput {
        settings: set.bake.clone(),
        mesh_id: app.session.mesh_id,
        uv_tiles: set.uv_tiles.clone(),
        excluded_tiles: set.bake_excluded_tiles.clone(),
        tile_resolutions: set.tile_resolutions.clone(),
        high: SharedHandle::of(meshes.merged_high().map(|source| &source.mesh)),
        cage: SharedHandle::of(meshes.cage.as_ref().map(|source| &source.mesh)),
        previous_pixels: SharedHandle::of(previous_pixels),
        painted,
        size,
    })
}

/// Bake `target`'s map alone at `size` on the preview queue (`dragging`: for a slider still moving), cancelling the preview bake still running unless both are drag bakes: then the running one finishes and shows, and this one replaces any drag bake waiting behind it
fn start(app: &mut TextureCraftApp, target: LivePreviewTarget, size: BakeResolution, dragging: bool) {
    let drag_after_drag = dragging && app.live_preview.running.as_ref().is_some_and(|running| running.dragging && running.target == target);
    if !drag_after_drag {
        app.live_preview.cancel();
    }
    app.live_preview.made_from = input(app, target, size);
    let mut task = match app.session.bake_map_preview_task(target.set, target.map) {
        Ok(task) => task,
        Err(error) => {
            // Log only the first failure until a bake can start
            if !app.live_preview.cannot_bake {
                let map = tr(baked_map_label(target.map));
                app.session.log.warn("Baker", trf("The {map} preview can't bake: {error}", &[("map", &map), ("error", &error.to_string())]));
            }
            app.live_preview.cannot_bake = true;
            return;
        }
    };
    app.live_preview.cannot_bake = false;

    let own = task.settings.common.resolution;
    let size = if own.pixels() < size.pixels() { own } else { size };
    task.settings.common.resolution = size;
    task.settings.common.resolution_height = None;

    // A waiting job the queue replaces or drops is dropped with its task, before it starts
    let progress = app.live_preview.progress.clone();
    let job = move |_cancel: &craft::host::queue::Cancel| {
        // Only drag bakes are timed, and web builds never start one (`slider_dragged`), so no web path reads the clock
        let started = dragging.then(std::time::Instant::now);
        // The preview pool keeps bake setup and its parallel loops off the UI's threads
        let output = match preview_pool() {
            Some(pool) => pool.install(|| task.run(&progress)),
            None => task.run(&progress),
        };
        let seconds = started.map_or(0.0, |started| started.elapsed().as_secs_f64());
        PreviewDone { size, dragging, seconds, output }
    };
    app.live_preview.queue.submit(target, Priority::VISIBLE, job);
    app.live_preview.running = Some(RunningPreview { target, dragging });
}

/// A dragged slider's first preview size before this machine's speed is known: 64 for the ray-traced bakers (well over 100 ms at 128 on a 4-core machine), else 128
fn first_drag_size(map: BakedMap) -> BakeResolution {
    match map {
        BakedMap::AmbientOcclusion | BakedMap::Thickness | BakedMap::BentNormal | BakedMap::Curvature => BakeResolution::R64,
        _ => BakeResolution::R128,
    }
}

/// The preview bakes' own thread pool, the worker threads less the cores kept for the UI, so the UI's parallel work never waits behind a preview; None where no pool can start
#[cfg(not(target_arch = "wasm32"))]
fn preview_pool() -> Option<std::sync::Arc<rayon::ThreadPool>> {
    // Built again when Cores kept for the UI changes, so applied settings take effect at the next preview
    static POOL: texturecraft_engine::formats::file_work::FileWorkPool = texturecraft_engine::formats::file_work::FileWorkPool::new("texturecraft-map-preview");
    let pool = POOL.get();
    if pool.is_none() {
        log::warn!("map previews share the global thread pool: no preview pool could start");
    }
    pool
}

/// Web builds have no threads: the preview bakes on the UI thread
#[cfg(target_arch = "wasm32")]
fn preview_pool() -> Option<std::sync::Arc<rayon::ThreadPool>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_slider_change_keeps_the_in_flight_drag_bake_and_marks_a_waiting_update() {
        let session = texturecraft_engine::sample_session(256, 64).unwrap();
        let mut harness = egui_kittest::Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .build_eframe(|context| TextureCraftApp::new(context, session));
        let app = harness.state_mut();
        let target = LivePreviewTarget { set: 0, map: BakedMap::AmbientOcclusion };
        // A drag bake in flight: the port's preview queue runs it, the app keeps only what it previews
        app.live_preview.shown = Some(target);
        app.live_preview.running = Some(RunningPreview { target, dragging: true });

        for _ in 0..3 {
            slider_dragged(app);
            let running = app.live_preview.running.as_ref().expect("the active drag bake is still present");
            assert!(running.target == target && running.dragging, "a new slider value must not replace the unfinished bake");
            assert!(app.live_preview.refine_on_release);
        }
    }

    #[test]
    fn the_drag_size_steps_up_while_fast_down_while_slow_and_never_past_the_chosen_size() {
        let mut preview = LivePreview::new(&AppJobs::new(craft::host::default_jobs(), craft::host::Wake::none()));
        let map = BakedMap::AmbientOcclusion;
        let largest = BakeResolution::R1024;
        let start = preview.drag_size(map, largest);

        preview.learn_drag_size(map, start, DRAG_STEP_UP_SECONDS / 2.0, largest);
        let bigger = preview.drag_size(map, largest);
        assert!(bigger.pixels() > start.pixels(), "a quick bake steps up");

        preview.learn_drag_size(map, bigger, DRAG_STEP_DOWN_SECONDS * 2.0, largest);
        assert_eq!(preview.drag_size(map, largest), start, "a slow bake steps back down");

        preview.learn_drag_size(map, start, DRAG_STEP_UP_SECONDS / 2.0, start);
        assert_eq!(preview.drag_size(map, largest), start, "never steps past the chosen size");

        preview.learn_drag_size(map, start, DRAG_STEP_UP_SECONDS / 2.0, largest);
        assert_eq!(preview.drag_size(map, start), start, "a smaller chosen size caps what was learned");
    }
}
