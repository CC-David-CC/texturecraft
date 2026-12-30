use craft::host::queue::{JobQueue, Priority};
use texturecraft_engine::Session;
use texturecraft_engine::bake::{HighPolyReach, high_poly_missed};

use super::cage_shell_key::CageShellKey;
use crate::gpu::SceneSync;
use crate::jobs::{self, AppJobs, Taken};

/// Each set's (max frontal, max rear) and the selected-set filter
type ShownDistances = (Vec<(f32, f32)>, Option<usize>);

/// The red on the high poly: each texture set's ray reach, worked out on a job queue, and the distances the GPU's colors show
pub(super) struct ReachLink {
    /// Each set's ray inputs, and the id of the high poly, the reach was started for
    keys: Vec<Option<CageShellKey>>,
    high_id: u64,
    /// One live key: the running reach, and the newest inputs' reach waiting behind it
    queue: JobQueue<(), Vec<Option<HighPolyReach>>>,
    reach: Vec<Option<HighPolyReach>>,
    /// Each set's (max frontal, max rear) and the selected-set filter the GPU's colors are for
    shown: Option<ShownDistances>,
}

impl ReachLink {
    /// No reach yet, worked out on its own queue of `jobs`
    pub(super) fn new(jobs: &AppJobs) -> Self {
        Self { keys: Vec::new(), high_id: 0, queue: jobs.queue("texturecraft-bake-reach"), reach: Vec::new(), shown: None }
    }

    pub(super) fn reset_for_mesh(&mut self) {
        // The queue never delivers the previous project's reach, and a running one is cancelled
        jobs::drop_key(&self.queue, &());
        self.keys.clear();
        self.high_id = 0;
        self.reach.clear();
        self.shown = None;
    }

    /// Whether a reach is being worked out, waits to be, or waits for the frame that picks it up (colors wait for it).
    /// The queue has one live key, so any filed result is this reach's.
    pub(super) fn busy(&self) -> bool {
        self.queue.contains(&()) || self.queue.counts().finished > 0
    }

    /// Send the colors again (the GPU lost what it was sent); the reach itself stays
    pub(super) fn resend(&mut self) {
        self.shown = None;
    }

    /// Pick up a finished reach; runs every frame, even when nothing is drawn (the queue's wake asks for that frame)
    pub(super) fn poll(&mut self) {
        match jobs::take(&self.queue, &()) {
            Taken::Done(reach) => {
                // A newer reach waits: this one was made from inputs that are out of date
                if !self.keys.is_empty() && !self.queue.contains(&()) {
                    self.reach = reach;
                }
                self.shown = None;
            }
            Taken::Lost => {
                // Never draw a reach for inputs it was not made from
                self.reach.clear();
                self.shown = None;
            }
            Taken::Running => {}
        }
    }

    /// Start a new reach when the high poly (sent under `high_id`) or a set's inputs changed, and color the high poly when the reach or the distances changed. While a reach runs, a new one waits behind it and replaces any waiting one, so paint edits coalesce and the newest inputs win
    pub(super) fn sync(&mut self, session: &Session, high_id: u64, only_set: Option<usize>, out: &mut SceneSync) {
        let set_count = session.doc.project.texture_sets.len();
        let keys: Vec<Option<CageShellKey>> = (0..set_count).map(|texture_set| CageShellKey::of(session, texture_set)).collect();

        if keys != self.keys || high_id != self.high_id {
            // The GPU keeps displayed colors; stale CPU arrays need not overlap the rebuild
            self.reach.clear();

            let inputs: Vec<_> = (0..set_count).map(|texture_set| session.bake_cage_inputs(texture_set).ok().flatten()).collect();
            self.queue.submit((), Priority::VISIBLE, move |_cancel| {
                inputs.iter().map(|inputs| inputs.as_ref().and_then(|inputs| inputs.high_poly_reach().ok())).collect()
            });
            (self.keys, self.high_id) = (keys, high_id);
        }

        // Colors wait for the reach being worked out: the old ones stay until it arrives
        if self.busy() {
            return;
        }

        let distances: Vec<(f32, f32)> = session.doc.project.texture_sets.iter().map(|set| (set.bake.cage.max_frontal, set.bake.cage.max_rear)).collect();
        let shown = (distances, only_set);
        if self.shown.as_ref() == Some(&shown) {
            return;
        }

        let Some(vertex_count) = session.doc.bake_meshes.merged_high().map(|high| high.mesh.positions.len()) else { return };

        out.bake_high_missed = Some((self.high_id, high_poly_missed(&self.reach, &shown.0, only_set, vertex_count)));
        self.shown = Some(shown);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft::host::{ManualJobs, Wake};
    use std::sync::Arc;
    use texturecraft_engine::bake::BakePaintMap;
    use texturecraft_engine::core::BakePaintTarget;
    use texturecraft_engine::geom::primitives;

    /// Jobs that run only when the test says so, and the app handle over them
    fn manual_jobs() -> (Arc<ManualJobs>, AppJobs) {
        let manual = Arc::new(ManualJobs::new());
        let jobs = AppJobs::new(manual.clone(), Wake::none());
        (manual, jobs)
    }

    #[test]
    fn rebuilding_reach_releases_previous_vertex_arrays_before_starting_work() {
        const PREVIOUS_SET_COUNT: usize = 2;
        const PREVIOUS_VERTEX_COUNT: usize = 64;

        let mut session = Session::new_project("Reach", primitives::plane(1.0, 1), "plane", None, 128).unwrap();
        session.add_high_poly_bytes("high.obj", b"v 0 0.1 0\nv 0.1 0.1 0\nv 0 0.1 0.1\nf 1 2 3\n".to_vec()).unwrap();
        let (_manual, jobs) = manual_jobs();
        let mut link = ReachLink {
            reach: (0..PREVIOUS_SET_COUNT).map(|_| Some(HighPolyReach { vertices: vec![None; PREVIOUS_VERTEX_COUNT], ..Default::default() })).collect(),
            ..ReachLink::new(&jobs)
        };
        let mut out = SceneSync::default();

        link.sync(&session, 1, None, &mut out);

        let retained_slots: usize = link.reach.iter().flatten().map(|reach| reach.vertices.capacity()).sum();
        assert_eq!(retained_slots, 0, "obsolete CPU arrays must not overlap their replacements");
        assert!(out.bake_high_missed.is_none(), "the GPU keeps its displayed colors until the replacement arrives");
    }

    #[test]
    fn input_changes_wait_for_the_running_reach_then_use_the_latest_inputs() {
        let mut session = Session::new_project("Reach", primitives::plane(1.0, 1), "plane", None, 128).unwrap();
        session.add_high_poly_bytes("high.obj", b"v 0 0.1 0\nv 0.1 0.1 0\nv 0 0.1 0.1\nf 1 2 3\n".to_vec()).unwrap();
        let (manual, jobs) = manual_jobs();
        let mut link = ReachLink::new(&jobs);

        // Paint inputs change three times before any reach runs
        for amount in [0.25, 0.5, 0.75] {
            session.doc.bake_paint.insert((0, BakePaintTarget::Cage), Arc::new(BakePaintMap::constant(amount)));
            let mut out = SceneSync::default();
            link.sync(&session, 2, None, &mut out);
            assert!(out.bake_high_missed.is_none(), "colors wait for the reach");
        }

        // The queue's own count of jobs: the three changes left one
        let counts = link.queue.counts();
        assert_eq!(counts.queued + counts.running, 1, "three changes leave one reach to work out, not three");

        manual.run_all();
        link.poll();
        assert!(!link.busy(), "the one reach finished");

        // A later change starts a reach of the newest inputs before colors are sent
        session.doc.project.texture_sets[0].bake.high_poly.use_low_as_high = true;
        let mut out = SceneSync::default();
        link.sync(&session, 2, None, &mut out);
        assert!(link.busy());
        assert!(out.bake_high_missed.is_none());

        manual.run_all();
        link.poll();
        assert!(!link.busy(), "the latest reach must finish");
        link.sync(&session, 2, None, &mut out);
        let (high_id, missed) = out.bake_high_missed.unwrap();
        assert_eq!(high_id, 2);
        assert_eq!(missed, vec![0.0; session.doc.bake_meshes.merged_high().unwrap().mesh.positions.len()]);
        assert!(link.reach[0].is_none(), "the latest setting bakes without a high poly");
    }
}
