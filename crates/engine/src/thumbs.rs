//! Layer-panel thumbnail inputs: the snapshot the pictures render from, and when it is current.
//!
//! The panel asks for small previews of layer contents, masks and effect stages
//! ([`ThumbTarget`]). The rendering never touches the main composite:
//!
//! * A **snapshot** ([`ThumbSnapshot`]) is an immutable copy of what the compositor reads (the
//!   project, copy-on-write pixel tiles, baked maps, images and the mesh) plus a 64 px G-buffer.
//!   It is rebuilt only when the document really changed, at most every [`DEBOUNCE`] seconds
//!   (a slider drag renders at that pace, not once per frame), and not while a stroke runs.
//! * [`ThumbSnapshot::render`] evaluates one target from a snapshot: on the GPU through the
//!   [`CompositeDevice`] given to [`ThumbSnapshots::refresh`], at a reduced display size of the
//!   set; otherwise, or where the GPU compositor refuses the layer, with [`ThumbPlan::render`]. A
//!   GPU error is returned, not redone on the CPU.
//! * [`ThumbSnapshots`] holds the current snapshot and the number of each picture's state
//!   ([`ThumbSnapshots::revision`]): a paint stroke moves only the pictures that read the painted
//!   layers, so the others keep theirs. The UI's thumbnail store runs the renders, caches the
//!   pictures and drops the jobs of rows out of view.

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use texturecraft_compose::{BakedMaps, ImageStore, Inputs, PixelStore, THUMB_TEXELS, ThumbImage, ThumbOutput, ThumbPlan, ThumbTarget};
use texturecraft_core::{LayerId, Project};
use texturecraft_geom::glam::Vec3;
use texturecraft_geom::{GBufferLimits, Mesh, UvGBuffer};

use crate::Session;
use crate::composite_device::{CompositeDevice, CompositeJob};
use crate::gpu_failure::GpuFailure;

/// Seconds between checks for a changed document while it keeps changing.
pub const DEBOUNCE: f64 = 0.12;

/// Paint-only rebuilds remembered since the last rebuild for any other change; one more counts as
/// a change of everything, so a picture's revision is found within this many comparisons.
const PAINT_HISTORY: usize = 16;

/// An immutable copy of everything the thumbnails of one texture set read.
pub struct ThumbSnapshot {
    ts: usize,
    mesh_id: u64,
    project: Project,
    pixels: PixelStore,
    baked: BakedMaps,
    images: ImageStore,
    mesh: Arc<Mesh>,
    gbuf: Arc<UvGBuffer>,
    bounds: (Vec3, Vec3),
    /// The set's own G-buffer, which the GPU composites read at every 2^shift-th texel
    set_gbuf: Option<Arc<UvGBuffer>>,
    device: Option<Arc<dyn CompositeDevice>>,
    /// Set when a newer snapshot or another composite device replaces this one: its renders stop
    /// before their next attempt and free the lane for the current pictures
    cancel: Arc<AtomicBool>,
}

mod paint_changes;
use paint_changes::PaintChanges;

fn changed_image_keys<'a, K: Eq + std::hash::Hash>(
    previous: &'a HashMap<K, texturecraft_texel::TileImage>,
    current: &'a HashMap<K, texturecraft_texel::TileImage>,
) -> impl Iterator<Item = &'a K> {
    let modified = previous.iter().filter_map(|(key, image)| (current.get(key).is_none_or(|other| image.table_id() != other.table_id())).then_some(key));
    modified.chain(current.keys().filter(|key| !previous.contains_key(key)))
}

impl ThumbSnapshot {
    /// Snapshot texture set `ts` of `s`, with the G-buffer from `gbufs` (built on a miss),
    /// rendering on `device` when given. `None` without that texture set or memory for its G-buffer.
    pub fn new(s: &Session, ts: usize, gbufs: &mut GbufCache, device: Option<Arc<dyn CompositeDevice>>) -> Option<ThumbSnapshot> {
        let material = s.doc.project.texture_set(ts).ok()?.material;
        let gbuf = gbufs.get(&s.mesh, s.mesh_id, material)?;
        Some(ThumbSnapshot {
            ts,
            mesh_id: s.mesh_id,
            project: s.doc.project.clone(),
            pixels: s.doc.pixels.clone(),
            baked: s.doc.baked.get(&ts).cloned().unwrap_or_default(),
            images: s.images.clone(),
            mesh: s.mesh.clone(),
            gbuf,
            bounds: s.mesh.bounds(),
            set_gbuf: s.caches.get(ts).map(|cache| cache.gbuf.clone()),
            device,
            cancel: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Pixel owners that changed since this snapshot, if all other thumbnail inputs match.
    fn paint_changes(&self, session: &Session, texture_set: usize) -> Option<PaintChanges> {
        if !self.same_scene(session, texture_set) {
            return None;
        }

        let current = &session.doc.pixels;
        let owner = |id| self.project.effect(id).map_or(id, |(layer, _)| layer);
        let mut changed = PaintChanges::default();
        for &(layer, _) in changed_image_keys(&self.pixels.layers, &current.layers) {
            changed.content.insert(owner(layer));
        }

        for &mask in changed_image_keys(&self.pixels.masks, &current.masks) {
            changed.masks.insert(owner(mask));
        }

        Some(changed)
    }

    fn same_scene(&self, session: &Session, texture_set: usize) -> bool {
        let empty = BakedMaps::default();
        let baked = session.doc.baked.get(&texture_set).unwrap_or(&empty);

        // Copy-on-write maps change handles on edits; float equality would scan entire bakes
        let same_baked = self.baked.resolution == baked.resolution
            && self.baked.maps.len() == baked.maps.len()
            && self.baked.maps.iter().all(|(map, pixels)| baked.maps.get(map).is_some_and(|current| Arc::ptr_eq(pixels, current)));

        self.ts == texture_set
            && self.mesh_id == session.mesh_id
            && self.project == session.doc.project
            && same_baked
            && self.images.len() == session.images.len()
            && self.images.iter().all(|(key, image)| session.images.get(key).is_some_and(|current| Arc::ptr_eq(current, image)))
    }

    /// Whether a newer snapshot or another device replaced this one: its renders stop.
    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    /// Render `target`: the work of one job. On the device when the snapshot has one (a refusal
    /// renders on the CPU); its error is returned. `None` when the target has nothing to show
    /// (a layer without that channel, a layer or effect the snapshot does not have).
    pub fn render(&self, target: ThumbTarget) -> Result<Option<ThumbImage>, String> {
        if self.is_cancelled() {
            return Err("the thumbnail was cancelled".into());
        }

        let Some(plan) = ThumbPlan::new(&self.project, self.ts, target) else { return Ok(None) };
        if let (Some(device), Some(set_gbuf)) = (&self.device, &self.set_gbuf)
            && let Some(image) = self.render_on(device.as_ref(), set_gbuf, &plan)?
        {
            return Ok(Some(image));
        }

        if self.is_cancelled() {
            return Err("the thumbnail was cancelled".into());
        }

        let inp = Inputs {
            project: &self.project,
            ts: self.ts,
            mesh: &self.mesh,
            gbuf: &self.gbuf,
            pixels: &self.pixels,
            baked: &self.baked,
            block_scales: self.project.texture_set(self.ts).map(|set| set.block_scales()).unwrap_or_default(),
            preview: None,
            images: &self.images,
            bounds: self.bounds,
        };
        Ok(plan.render(&inp))
    }

    /// The prepared plan composited on `device` (None when it refuses the layer): at the set's size
    /// halved down to at least [`THUMB_TEXELS`] per side, picked to a [`THUMB_TEXELS`] square
    fn render_on(&self, device: &dyn CompositeDevice, set_gbuf: &Arc<UvGBuffer>, plan: &ThumbPlan) -> Result<Option<ThumbImage>, String> {
        // A layer kept with the stack it reads draws among the other layers: the CPU cuts it out
        if !matches!(plan.output, ThumbOutput::Mask(_)) && !plan.draws_alone(self.ts) {
            return Ok(None);
        }

        let side = set_gbuf.width.min(set_gbuf.height);
        let shift = (side / THUMB_TEXELS).checked_ilog2().unwrap_or(0);
        let job = CompositeJob {
            project: &plan.project,
            ts: self.ts,
            pixels: &self.pixels,
            mesh: &self.mesh,
            gbuf: set_gbuf,
            baked: &self.baked,
            images: &self.images,
            shift,
            padding: None,
            cancel: Some(&self.cancel),
        };
        match device.thumbnail(&job, plan.output) {
            Ok(image) => Ok(Some(square(image, THUMB_TEXELS))),
            Err(GpuFailure::Refused(_)) => Ok(None),
            Err(GpuFailure::Device(error)) => Err(error),
        }
    }
}

/// `image` picked to a `side` square at the nearest texels (the CPU thumbnails are square)
fn square(image: ThumbImage, side: u32) -> ThumbImage {
    if (image.width, image.height) == (side, side) {
        return image;
    }

    let pick = |at: u32, length: u32| (u64::from(2 * at + 1) * u64::from(length) / u64::from(2 * side)) as u32;
    let mut rgba = Vec::with_capacity((side * side) as usize * 4);
    for y in 0..side {
        for x in 0..side {
            let offset = (pick(y, image.height) * image.width + pick(x, image.width)) as usize * 4;
            rgba.extend_from_slice(image.rgba.get(offset..offset + 4).unwrap_or(&[0; 4]));
        }
    }
    ThumbImage { width: side, height: side, rgba }
}

/// The 64 px G-buffers built so far, per mesh and material (rasterizing is the one part of a
/// snapshot that is not just copying handles).
#[derive(Default)]
pub struct GbufCache {
    map: HashMap<(u64, usize), Arc<UvGBuffer>>,
    #[cfg(test)]
    fail_next_build: bool,
}

impl GbufCache {
    /// The G-buffer of `material`, or `None` when its triangle lists do not fit in memory
    fn get(&mut self, mesh: &Mesh, mesh_id: u64, material: usize) -> Option<Arc<UvGBuffer>> {
        if let Some(built) = self.map.get(&(mesh_id, material)) {
            return Some(built.clone());
        }

        if self.map.len() > 16 {
            self.map.clear();
        }

        #[cfg(test)]
        if std::mem::take(&mut self.fail_next_build) {
            return None;
        }

        let gbuf = Arc::new(UvGBuffer::with_limits(mesh, material, THUMB_TEXELS, THUMB_TEXELS, GBufferLimits::UNLIMITED).ok()?);
        self.map.insert((mesh_id, material), gbuf.clone());
        Some(gbuf)
    }
}

/// The snapshot that is current when a render job runs, shared with the jobs: a job queued
/// before a refresh replaced its snapshot renders from the replacement instead of failing, since a
/// replacement that left the picture's revision alone never asks for that picture again.
#[derive(Clone, Default)]
pub struct LatestSnapshot(Arc<Mutex<Option<Arc<ThumbSnapshot>>>>);

impl LatestSnapshot {
    /// The current snapshot; `None` with no project or texture set, or once the snapshots are dropped.
    /// While a refresh replaces the snapshot this waits for it, so a cancelled snapshot is never
    /// read here after its replacement is due.
    pub fn get(&self) -> Option<Arc<ThumbSnapshot>> {
        self.lock().clone()
    }

    fn lock(&self) -> MutexGuard<'_, Option<Arc<ThumbSnapshot>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The snapshot the layer pictures of the active texture set render from, refreshed once per
/// frame, and the revision of each picture. One lives in the UI; see the module documentation.
pub struct ThumbSnapshots {
    snapshot: Option<Arc<ThumbSnapshot>>,
    /// `snapshot` as the render jobs read it when they run
    latest: LatestSnapshot,
    /// Moves on every rebuild of the snapshot.
    generation: u64,
    /// The generation of the last rebuild for more than paint: every picture's revision is at least this.
    scene_generation: u64,
    /// The paint-only rebuilds since `scene_generation`, oldest first, each with the generation it made.
    paint_history: Vec<(u64, PaintChanges)>,
    /// The session revision the snapshot was last compared with.
    seen: Option<u64>,
    last_check: f64,
    /// Whether the last rebuild found no memory for the snapshot's G-buffer
    out_of_memory: bool,
    gbufs: GbufCache,
    device: Option<Arc<dyn CompositeDevice>>,
}

impl Default for ThumbSnapshots {
    fn default() -> Self {
        ThumbSnapshots {
            snapshot: None,
            latest: LatestSnapshot::default(),
            generation: 0,
            scene_generation: 0,
            paint_history: Vec::new(),
            seen: None,
            last_check: f64::NEG_INFINITY,
            out_of_memory: false,
            gbufs: GbufCache::default(),
            device: None,
        }
    }
}

impl Drop for ThumbSnapshots {
    fn drop(&mut self) {
        // Jobs still queued find no snapshot instead of a cancelled one
        *self.latest.lock() = None;
        if let Some(snapshot) = &self.snapshot {
            snapshot.cancel.store(true, Ordering::Release);
        }
    }
}

impl ThumbSnapshots {
    /// Bring the snapshot up to date with `session` at time `now` (seconds), rendering on
    /// `device` (None: GPU compositing off or no GPU, the CPU renders). Call once per frame.
    ///
    /// A changed device replaces the snapshot at once and stops the old one's renders. While a
    /// stroke runs, and for [`DEBOUNCE`] seconds after any comparison, the snapshot stays: the
    /// shown pictures wait for consecutive strokes to finish. A comparison that finds only paint
    /// changes moves only the revisions of the pictures that read the painted layers.
    pub fn refresh(&mut self, session: &Session, now: f64, device: Option<Arc<dyn CompositeDevice>>) {
        // Held through the whole refresh: a job whose snapshot this cancels reads the replacement
        let shared = self.latest.clone();
        let mut latest = shared.lock();
        let same_device = match (&self.device, &device) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same_device {
            // Renders of the old device stop; every picture is drawn again on the new one
            self.cancel_current();
            self.device = device;
            self.snapshot = None;
            *latest = None;
            self.seen = None;
            self.out_of_memory = false;
        }

        let texture_set = session.ts();
        let current = self.snapshot.as_ref().is_some_and(|snapshot| snapshot.ts == texture_set && snapshot.mesh_id == session.mesh_id);

        // Keep showing committed thumbnails until consecutive dabs and strokes finish
        if session.stroke_active() && current {
            self.last_check = now;
            return;
        }

        if self.seen == Some(session.revision) && current {
            return;
        }

        // Compare at the debounce pace while the document keeps changing or a snapshot does not fit in memory
        if (self.snapshot.is_some() || self.out_of_memory) && now - self.last_check < DEBOUNCE {
            return;
        }

        self.last_check = now;
        let changed_paint = self.snapshot.as_ref().and_then(|snapshot| snapshot.paint_changes(session, texture_set));
        if changed_paint.as_ref().is_some_and(PaintChanges::is_empty) {
            self.seen = Some(session.revision);
            return;
        }

        // Pending GPU compiles must stop polling once their snapshot is superseded
        self.cancel_current();
        self.snapshot = ThumbSnapshot::new(session, texture_set, &mut self.gbufs, self.device.clone()).map(Arc::new);
        self.out_of_memory = self.snapshot.is_none() && session.doc.project.texture_set(texture_set).is_ok();
        *latest = self.snapshot.clone();
        self.seen = Some(session.revision);
        self.generation = self.generation.wrapping_add(1);
        match changed_paint {
            // Strokes on the same layers again need one entry, so painting one layer keeps the others current
            Some(changes) if self.paint_history.last().is_some_and(|(_, last)| *last == changes) => {
                if let Some(last) = self.paint_history.last_mut() {
                    last.0 = self.generation;
                }
            }
            Some(changes) if self.paint_history.len() < PAINT_HISTORY => self.paint_history.push((self.generation, changes)),
            _ => {
                self.scene_generation = self.generation;
                self.paint_history.clear();
            }
        }
    }

    /// The current snapshot and its generation; `None` with no project or texture set, and until a rebuild that ran out of memory succeeds.
    pub fn current(&self) -> Option<(&Arc<ThumbSnapshot>, u64)> {
        self.snapshot.as_ref().map(|snapshot| (snapshot, self.generation))
    }

    /// A handle that reads the current snapshot when it is asked, for a render job to take along.
    pub fn latest(&self) -> LatestSnapshot {
        self.latest.clone()
    }

    /// The generation at which the picture of `target` last changed: the latest paint-only
    /// rebuild whose painted layers `target` reads, else the last rebuild for any other change.
    pub fn revision(&self, target: ThumbTarget) -> u64 {
        let Some(snapshot) = &self.snapshot else { return self.generation };
        self.paint_history
            .iter()
            .rev()
            .find(|(_, changes)| target.reads_paint(&snapshot.project, &changes.content, &changes.masks))
            .map_or(self.scene_generation, |(generation, _)| *generation)
    }

    fn cancel_current(&self) {
        if let Some(outgoing) = &self.snapshot {
            outgoing.cancel.store(true, Ordering::Release);
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    mod thumb_device;
    use thumb_device::ThumbDevice;

    use super::*;
    use texturecraft_core::Channel;
    use texturecraft_geom::primitives;

    fn test_session() -> crate::Result<Session> {
        Session::new_project("thumb", primitives::plane(1.0, 1), "builtin:plane", None, 128)
    }

    fn generation(snapshots: &ThumbSnapshots) -> Option<u64> {
        snapshots.current().map(|(_, generation)| generation)
    }

    #[test]
    fn a_failed_gbuffer_build_clears_a_full_cache_and_retries_after_debounce() {
        let session = test_session().unwrap();
        let mut snapshots = ThumbSnapshots::default();
        let latest = snapshots.latest();
        let cached = Arc::clone(&session.caches[0].gbuf);
        for material in 1..=17 {
            snapshots.gbufs.map.insert((session.mesh_id, material), Arc::clone(&cached));
        }
        snapshots.gbufs.fail_next_build = true;

        snapshots.refresh(&session, 0.0, None);
        assert!(snapshots.gbufs.map.is_empty());
        assert!(snapshots.out_of_memory);
        assert!(latest.get().is_none());

        snapshots.refresh(&session, DEBOUNCE / 2.0, None);
        assert!(snapshots.current().is_none());
        assert!(latest.get().is_none());

        snapshots.refresh(&session, 2.0 * DEBOUNCE, None);
        let (current, _) = snapshots.current().unwrap();
        assert!(Arc::ptr_eq(current, &latest.get().unwrap()));
        assert!(!snapshots.out_of_memory);
    }

    #[test]
    fn a_missing_texture_set_does_not_count_as_out_of_memory() {
        let mut session = test_session().unwrap();
        session.doc.project.texture_sets.clear();
        let mut snapshots = ThumbSnapshots::default();
        snapshots.gbufs.fail_next_build = true;

        snapshots.refresh(&session, 0.0, None);

        assert!(snapshots.latest().get().is_none());
        assert!(!snapshots.out_of_memory);
        assert!(snapshots.gbufs.fail_next_build);
    }

    #[test]
    fn unchanged_baked_handles_match_even_with_non_finite_samples() {
        let mut session = test_session().unwrap();
        let baked = session.doc.baked.entry(0).or_default();
        baked.resolution = 1;
        baked.maps.insert(texturecraft_core::BakedMap::Height, Arc::new(vec![f32::NAN]));
        let mut snapshots = ThumbSnapshots::default();
        snapshots.refresh(&session, 0.0, None);
        let first = generation(&snapshots);
        session.revision += 1;
        snapshots.refresh(&session, 1.0, None);

        assert_eq!(generation(&snapshots), first, "unchanged shared data must not invalidate every frame");

        let map = session.doc.baked.get_mut(&0).unwrap().maps.get_mut(&texturecraft_core::BakedMap::Height).unwrap();
        Arc::make_mut(map)[0] = 0.5;
        session.revision += 1;
        snapshots.refresh(&session, 2.0, None);

        assert_ne!(generation(&snapshots), first, "a copy-on-write edit must invalidate the snapshot");
    }

    #[test]
    #[ignore]
    fn benchmark_unchanged_4k_baked_snapshot() {
        let mut session = test_session().unwrap();
        let baked = session.doc.baked.entry(0).or_default();
        baked.resolution = 4096;
        baked.maps.insert(texturecraft_core::BakedMap::Normal, Arc::new(vec![0.5; 4096 * 4096 * 3]));
        baked.maps.insert(texturecraft_core::BakedMap::AmbientOcclusion, Arc::new(vec![0.5; 4096 * 4096]));
        let snapshot = ThumbSnapshot::new(&session, 0, &mut GbufCache::default(), None).unwrap();
        let start = std::time::Instant::now();

        for _ in 0..20 {
            assert!(std::hint::black_box(&snapshot).paint_changes(std::hint::black_box(&session), 0).is_some_and(|changed| changed.is_empty()));
        }

        eprintln!("20 unchanged snapshot comparisons, 4K normal + AO (256 MiB): {:?}", start.elapsed());
    }

    /// A render of one device's snapshot stops once the app switches devices, instead of keeping
    /// a lane busy with a picture nobody shows
    #[test]
    fn a_device_change_cancels_the_old_devices_renders() {
        let session = test_session().unwrap();
        let target = ThumbTarget::Content { layer: session.selected_layer().unwrap(), channel: Channel::BaseColor };
        let mut snapshots = ThumbSnapshots::default();
        snapshots.refresh(&session, 0.0, Some(Arc::new(ThumbDevice(None))));
        let held = snapshots.current().map(|(snapshot, _)| Arc::clone(snapshot)).unwrap();

        snapshots.refresh(&session, 0.01, None);

        assert!(held.render(target).is_err(), "the old device's render stops");
        assert!(snapshots.current().is_some_and(|(snapshot, _)| snapshot.render(target).is_ok()), "the new device's snapshot renders at once");
    }

    #[test]
    fn panel_pictures_wait_for_consecutive_paint_strokes_to_finish() {
        let mut session = test_session().unwrap();
        let mut snapshots = ThumbSnapshots::default();
        snapshots.refresh(&session, 0.0, None);
        let before = generation(&snapshots);
        for (i, u) in [0.4, 0.6].into_iter().enumerate() {
            let time = (i + 1) as f64;
            session.begin_stroke_uv([u, 0.5].into(), 1.0).unwrap();
            snapshots.refresh(&session, time, None);

            assert_eq!(generation(&snapshots), before, "paint has priority over background pictures");

            session.end_stroke().unwrap();
            snapshots.refresh(&session, time + DEBOUNCE / 2.0, None);

            // The committed stroke waits out the debounce, in case another one follows
            assert_eq!(generation(&snapshots), before);
        }
        snapshots.refresh(&session, 3.0, None);

        assert_ne!(generation(&snapshots), before, "refresh once the final stroke is committed");
    }

    #[test]
    fn painting_the_upper_layer_keeps_the_lower_picture_current() {
        let mut session = test_session().unwrap();
        let lower = ThumbTarget::Content { layer: session.selected_layer().unwrap(), channel: Channel::BaseColor };
        crate::execute(&mut session, "layer.add.paint", &serde_json::Value::Null).unwrap();
        let upper = ThumbTarget::Content { layer: session.selected_layer().unwrap(), channel: Channel::BaseColor };
        let mut snapshots = ThumbSnapshots::default();
        snapshots.refresh(&session, 0.0, None);
        let (lower_before, upper_before) = (snapshots.revision(lower), snapshots.revision(upper));

        session.begin_stroke_uv([0.5, 0.5].into(), 1.0).unwrap();
        session.end_stroke().unwrap();
        snapshots.refresh(&session, 1.0, None);

        assert_eq!(snapshots.revision(lower), lower_before, "the lower layer keeps its picture");
        assert_ne!(snapshots.revision(upper), upper_before, "the painted layer renders again");

        // Painting the upper layer again keeps the lower picture as well
        session.begin_stroke_uv([0.3, 0.3].into(), 1.0).unwrap();
        session.end_stroke().unwrap();
        snapshots.refresh(&session, 2.0, None);

        assert_eq!(snapshots.revision(lower), lower_before);
    }

    #[test]
    fn painting_a_fill_mask_updates_its_mask_picture_without_rerendering_the_fill() {
        let mut session = test_session().unwrap();
        crate::execute(&mut session, "layer.add.fill", &serde_json::Value::Null).unwrap();
        crate::execute(&mut session, "mask.add.white", &serde_json::Value::Null).unwrap();
        session.begin_stroke_uv([0.25, 0.25].into(), 1.0).unwrap();
        session.end_stroke().unwrap();
        crate::execute(&mut session, "tool.material", &serde_json::json!({"maskValue":0.0})).unwrap();
        let layer = session.selected_layer().unwrap();
        let snapshot = ThumbSnapshot::new(&session, 0, &mut GbufCache::default(), None).unwrap();
        session.begin_stroke_uv([0.5, 0.5].into(), 1.0).unwrap();
        session.end_stroke().unwrap();
        let changes = snapshot.paint_changes(&session, 0).unwrap();
        let reads = |target: ThumbTarget| target.reads_paint(&session.doc.project, &changes.content, &changes.masks);

        assert!(reads(ThumbTarget::Mask { layer }));
        assert!(!reads(ThumbTarget::Content { layer, channel: Channel::BaseColor }));
    }

    #[test]
    fn dropping_the_snapshots_cancels_running_renders() {
        let session = test_session().unwrap();
        let target = ThumbTarget::Content { layer: session.selected_layer().unwrap(), channel: Channel::BaseColor };
        let mut snapshots = ThumbSnapshots::default();
        snapshots.refresh(&session, 0.0, Some(Arc::new(ThumbDevice(None))));
        let held = snapshots.current().map(|(snapshot, _)| Arc::clone(snapshot)).unwrap();

        drop(snapshots);

        assert!(held.render(target).is_err());
    }

    /// A layer thumbnail comes from the device as a square of the thumbnail size; a device error
    /// is returned and leaves the picture empty; a refusal renders on the CPU
    #[test]
    fn layer_thumbnails_render_on_the_device_and_return_its_errors() {
        let session = test_session().unwrap();
        let target = ThumbTarget::Content { layer: session.selected_layer().unwrap(), channel: Channel::BaseColor };
        let snapshot = |device: Option<GpuFailure>| ThumbSnapshot::new(&session, 0, &mut GbufCache::default(), Some(Arc::new(ThumbDevice(device)))).unwrap();

        let image = snapshot(None).render(target).unwrap().unwrap();
        assert_eq!((image.width, image.height), (THUMB_TEXELS, THUMB_TEXELS));
        assert!(image.rgba.as_chunks::<4>().0.iter().all(|pixel| *pixel == [9, 8, 7, 6]));
        let error = "The GPU reported an error in a test".to_string();
        assert_eq!(snapshot(Some(GpuFailure::Device(error.clone()))).render(target), Err(error));
        let on_cpu = ThumbSnapshot::new(&session, 0, &mut GbufCache::default(), None).unwrap().render(target);
        assert_eq!(snapshot(Some(GpuFailure::Refused("a test refusal".into()))).render(target), on_cpu);
    }

    #[test]
    fn a_target_the_document_lacks_renders_nothing() {
        let session = test_session().unwrap();
        let removed_anchor = ThumbTarget::Stage { effect: texturecraft_core::LayerId(u64::MAX), channel: Channel::Height };
        let snapshot = ThumbSnapshot::new(&session, 0, &mut GbufCache::default(), None).unwrap();

        assert_eq!(snapshot.render(removed_anchor), Ok(None));
    }

    #[test]
    fn edits_keep_only_the_current_snapshot_alive() {
        let mut session = test_session().unwrap();
        let layer = session.selected_layer().unwrap();
        let mut snapshots = ThumbSnapshots::default();
        let mut held = Vec::new();

        // Every edit makes a new snapshot; nothing but the current one is kept
        for revision in 0..2_000 {
            session.doc.pixels.layer_mut(layer, Channel::BaseColor, (128, 128)).set(0, 0, &[revision, 0, 0, u16::MAX]);
            session.revision += 1;
            snapshots.refresh(&session, f64::from(revision), None);
            held.push(Arc::downgrade(snapshots.current().map(|(snapshot, _)| snapshot).unwrap()));
        }

        assert_eq!(held.iter().filter(|snapshot| snapshot.strong_count() > 0).count(), 1, "old snapshots are released");

        drop(snapshots);

        assert!(held.iter().all(|snapshot| snapshot.upgrade().is_none()), "dropping the snapshots releases the last one");
    }
}
