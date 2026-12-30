use std::sync::Arc;

use texturecraft_engine::Session;
use texturecraft_engine::geom::Mesh;
use texturecraft_render::BakeVisualization;

use super::CageUpload;
use super::cage_link::CageLink;
use super::cage_shell_key::CageShellKey;
use super::reach_link::ReachLink;
use super::shared_handle::SharedHandle;
use crate::gpu::SceneSync;
use crate::jobs::AppJobs;

/// What the GPU has of bake mode's visualization: the high poly, each set's cage and the missing seams
pub struct BakeSceneLink {
    mesh_id: Option<u64>,
    clear_gpu: bool,
    /// The high poly sent to the GPU and the id it was sent under (each new high poly gets the next one)
    high: SharedHandle<Mesh>,
    high_id: u64,
    /// Whether the GPU has the high poly (a lost frame sends it again under the same id)
    high_sent: bool,
    cages: Vec<Option<CageLink>>,
    /// How many texture sets' cages the GPU was last told to keep
    sent_cage_count: Option<usize>,
    /// The low-poly mesh whose seams are uploaded
    seams_mesh_id: Option<u64>,
    next_topology: u64,
    reach: ReachLink,
}

impl BakeSceneLink {
    /// Nothing sent yet; the high poly's reach is worked out on a queue of `jobs`, whose wake asks for the frame that picks it up
    pub(crate) fn new(jobs: &AppJobs) -> Self {
        Self {
            mesh_id: None,
            clear_gpu: false,
            high: SharedHandle::default(),
            high_id: 0,
            high_sent: false,
            cages: Vec::new(),
            sent_cage_count: None,
            seams_mesh_id: None,
            next_topology: 0,
            reach: ReachLink::new(jobs),
        }
    }

    /// Send everything again (the GPU lost what it was sent); the cage shells and the reach worked out on the CPU stay
    pub fn resend(&mut self) {
        self.clear_gpu = true;
        self.high_sent = false;
        self.sent_cage_count = None;
        self.seams_mesh_id = None;
        for link in self.cages.iter_mut().flatten() {
            link.max_frontal = f32::NAN;
        }
        self.reach.resend();
    }

    /// Add to `out` what the GPU needs to draw `visualization` this frame
    pub fn sync(&mut self, session: &Session, visualization: Option<BakeVisualization>, out: &mut SceneSync) {
        if self.mesh_id.replace(session.mesh_id).is_some_and(|previous| previous != session.mesh_id) {
            self.high = Default::default();
            self.reach.reset_for_mesh();
            self.cages.clear();
            self.resend();
        }

        if std::mem::take(&mut self.clear_gpu) {
            out.bake_high = Some((None, self.high_id));
            out.bake_cage_count = Some(0);
            out.missing_seams = Some((session.mesh_id, Vec::new()));
        }

        self.reach.poll();

        let Some(visualization) = visualization else { return };

        if visualization.high_poly.shown {
            let high = session.doc.bake_meshes.merged_high().map(|high| high.mesh.clone());
            let handle = SharedHandle::of(high.as_ref());
            if handle != self.high {
                self.high = handle;
                self.high_id += 1;
                self.high_sent = false;
            }
            if !self.high_sent {
                out.bake_high = Some((high, self.high_id));
                self.high_sent = true;
            }
            self.reach.sync(session, self.high_id, visualization.only_set, out);
        } else if self.high_sent {
            // Drop the hidden GPU mesh but keep its id so its reach can be reused
            out.bake_high = Some((None, self.high_id));
            self.high_sent = false;
            self.reach.resend();
        }

        if visualization.missing_seams.shown && self.seams_mesh_id != Some(session.mesh_id) {
            self.seams_mesh_id = Some(session.mesh_id);
            out.missing_seams = Some((session.mesh_id, session.mesh.missing_seam_edges()));
        }

        if visualization.cage_shown() {
            self.sync_cages(session, out);
        }
    }

    /// Rebuild the cages whose inputs changed and move the corners of those whose distance changed
    fn sync_cages(&mut self, session: &Session, out: &mut SceneSync) {
        let set_count = session.doc.project.texture_sets.len();
        if self.sent_cage_count != Some(set_count) {
            out.bake_cage_count = Some(set_count);
            self.sent_cage_count = Some(set_count);
        }
        self.cages.truncate(set_count);
        self.cages.resize_with(set_count, || None);
        let mut shared_edges = None;

        for (texture_set, link) in self.cages.iter_mut().enumerate() {
            let (Some(key), Some(set)) = (CageShellKey::of(session, texture_set), session.doc.project.texture_sets.get(texture_set)) else { continue };

            let max_frontal = set.bake.cage.max_frontal;
            match link {
                Some(link) if link.key == key => {
                    if link.max_frontal == max_frontal {
                        continue;
                    }

                    link.max_frontal = max_frontal;
                }
                _ => {
                    self.next_topology += 1;
                    let shell = session
                        .bake_cage_inputs(texture_set)
                        .ok()
                        .flatten()
                        .and_then(|inputs| {
                            let result = if inputs.uses_mesh(&session.mesh) {
                                let (wire_edges, missing_seam_edges) =
                                    shared_edges.get_or_insert_with(|| (session.mesh.wire_edges(), session.mesh.missing_seam_edges()));
                                inputs.cage_shell_with_edges(wire_edges, missing_seam_edges)
                            } else {
                                inputs.cage_shell()
                            };
                            result.ok()
                        })
                        .map(Arc::new);
                    *link = Some(CageLink { key, shell, topology: self.next_topology, max_frontal });
                }
            }

            let Some(link) = link.as_ref() else { continue };

            let upload = link.shell.as_ref().map(|shell| CageUpload { corners: shell.corners(max_frontal), shell: shell.clone() });
            out.bake_cages.push((texture_set, upload, link.topology));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Every part of the visualization shown
    fn everything() -> BakeVisualization {
        let parts = BakeVisualization::default();
        let shown = |overlay: texturecraft_render::BakeOverlay| texturecraft_render::BakeOverlay { shown: true, ..overlay };
        BakeVisualization {
            high_poly: shown(parts.high_poly),
            matching_error: shown(parts.matching_error),
            cage_surface: shown(parts.cage_surface),
            cage_wire: shown(parts.cage_wire),
            missing_seams: shown(parts.missing_seams),
            low_poly: shown(parts.low_poly),
            ..parts
        }
    }

    /// How long a test waits for the reach worker: frames, and the pause between them
    const WAIT_FRAMES: usize = 2000;
    const WAIT_FRAME_PAUSE: std::time::Duration = std::time::Duration::from_millis(5);

    /// The sample project with a high poly a little outside its low poly
    fn session() -> Session {
        const HIGH_POLY_OFFSET: f32 = 0.02;

        let mut session = texturecraft_engine::sample_session(128, 128).unwrap();
        let low = session.mesh.clone();
        let mut obj = String::new();
        for (position, normal) in low.positions.iter().zip(&low.normals) {
            let raised = *position + *normal * HIGH_POLY_OFFSET;
            obj += &format!("v {} {} {}\n", raised.x, raised.y, raised.z);
        }
        for corners in low.indices.chunks(3) {
            obj += &format!("f {} {} {}\n", corners[0] + 1, corners[1] + 1, corners[2] + 1);
        }
        session.add_high_poly_bytes("high.obj", obj.into_bytes()).unwrap();
        session
    }

    /// A link whose reach runs on the host's default jobs, as in the app
    fn link() -> BakeSceneLink {
        BakeSceneLink::new(&AppJobs::new(craft::host::default_jobs(), craft::host::Wake::none()))
    }

    fn sync(link: &mut BakeSceneLink, session: &Session, visualization: BakeVisualization) -> SceneSync {
        let mut out = SceneSync::default();
        link.sync(session, Some(visualization), &mut out);
        out
    }

    /// Sync until the reach worked out on the worker thread colors the high poly; the share of vertices drawn red
    fn red_share(link: &mut BakeSceneLink, session: &Session, visualization: BakeVisualization) -> f32 {
        for _ in 0..WAIT_FRAMES {
            if let Some((_, missed)) = sync(link, session, visualization).bake_high_missed {
                return missed.iter().sum::<f32>() / missed.len().max(1) as f32;
            }

            std::thread::sleep(WAIT_FRAME_PAUSE);
        }
        panic!("the reach never arrived");
    }

    fn set_distances(session: &mut Session, max_frontal: f32) {
        texturecraft_engine::execute(session, "bake.settings", &json!({"ts": "all", "maxFrontal": max_frontal})).unwrap();
    }

    #[test]
    fn a_new_distance_moves_the_corners_and_new_settings_rebuild_the_cage() {
        let (mut session, mut link) = (session(), link());
        let first = sync(&mut link, &session, everything());
        assert!(first.bake_high.is_some() && first.missing_seams.is_some() && first.bake_cage_count == Some(session.doc.project.texture_sets.len()));
        let (_, Some(cage), topology) = first.bake_cages.first().unwrap() else { panic!("set 0 has a cage") };

        let unchanged = sync(&mut link, &session, everything());
        assert!(unchanged.bake_high.is_none() && unchanged.bake_cages.is_empty() && unchanged.missing_seams.is_none(), "nothing changed, nothing is sent");

        set_distances(&mut session, 0.03);
        let moved = sync(&mut link, &session, everything());
        let (_, Some(moved_cage), moved_topology) = moved.bake_cages.first().unwrap() else { panic!("set 0 has a cage") };
        assert_eq!(moved_topology, topology, "a distance only moves the corners");
        assert_ne!(moved_cage.corners, cage.corners);

        texturecraft_engine::execute(&mut session, "bake.settings", &json!({"ts": "all", "averageNormals": false})).unwrap();
        let rebuilt = sync(&mut link, &session, everything());
        assert_ne!(rebuilt.bake_cages.first().unwrap().2, *topology, "new settings rebuild the cage");

        // The rebuilt cage starts a new reach: let it finish so the last check sees only what the resend starts
        red_share(&mut link, &session, everything());

        link.resend();
        let resent = sync(&mut link, &session, everything());
        assert!(resent.bake_high.is_some() && resent.missing_seams.is_some() && resent.bake_cage_count.is_some(), "a lost frame sends everything again");
        assert_eq!(resent.bake_cages.len(), rebuilt.bake_cages.len());
        assert_eq!(resent.bake_cages.first().unwrap().2, rebuilt.bake_cages.first().unwrap().2, "the cages are not rebuilt for a lost frame");
        assert_eq!(resent.bake_high.unwrap().1, first.bake_high.unwrap().1, "the high poly goes again under the same id");
        assert!(!link.reach.busy(), "a lost frame doesn't work out the reach again");
    }

    #[test]
    fn switching_projects_releases_hidden_cage_shells_and_renderer_buffers() {
        let mut link = link();
        for _ in 0..2 {
            let project = session();
            let mut frame = sync(&mut link, &project, everything());
            let shells: Vec<_> = frame.bake_cages.drain(..).filter_map(|(_, cage, _)| cage.map(|upload| Arc::downgrade(&upload.shell))).collect();
            assert!(shells.len() > 1);

            let empty = Session::new_project("Empty", texturecraft_engine::geom::primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
            let mut hidden = SceneSync::default();
            link.sync(&empty, None, &mut hidden);

            let retained = shells.iter().filter(|shell| shell.strong_count() > 0).count();
            eprintln!("hidden project replacement: previous_shells={} retained={retained}", shells.len());
            assert_eq!(retained, 0);
            assert!(matches!(hidden.bake_high, Some((None, _))));
            assert_eq!(hidden.bake_cage_count, Some(0));
        }
    }

    #[test]
    fn a_hidden_high_poly_leaves_the_gpu_and_comes_back_without_a_new_reach() {
        let (session, mut link) = (session(), link());
        let sent = |out: SceneSync| out.bake_high.map(|(high, id)| (high.is_some(), id));
        let hidden = BakeVisualization { high_poly: BakeVisualization::default().high_poly, ..everything() };
        let first = sent(sync(&mut link, &session, everything()));
        red_share(&mut link, &session, everything());
        let dropped = sent(sync(&mut link, &session, hidden));
        assert!(sync(&mut link, &session, hidden).bake_high.is_none(), "dropped once");
        let back = sync(&mut link, &session, everything());
        assert!(!link.reach.busy(), "showing it again starts no new reach");
        assert!(back.bake_high_missed.is_some(), "its colours are sent again with it");

        let (Some((true, first_id)), Some((false, dropped_id)), Some((true, back_id))) = (first, dropped, sent(back)) else {
            panic!("the high poly is sent, dropped, then sent again")
        };

        assert_eq!((dropped_id, back_id), (first_id, first_id));
    }

    #[test]
    fn a_reach_finishes_while_nothing_is_drawn() {
        let session = session();
        let no_high_poly = BakeVisualization { high_poly: BakeVisualization::default().high_poly, ..everything() };
        for hidden in [None, Some(no_high_poly)] {
            let mut link = link();
            sync(&mut link, &session, everything());
            assert!(link.reach.busy(), "the first frame starts working out the reach");

            let finished = (0..WAIT_FRAMES).any(|_| {
                std::thread::sleep(WAIT_FRAME_PAUSE);
                link.sync(&session, hidden, &mut SceneSync::default());
                !link.reach.busy()
            });
            assert!(finished, "the view stops redrawing for a reach once it is done: {hidden:?}");
        }
    }

    #[test]
    fn the_red_follows_the_distances_and_the_selected_set() {
        let (mut session, mut link) = (session(), link());
        set_distances(&mut session, 0.0);
        let at_zero = red_share(&mut link, &session, everything());
        assert!(at_zero > 0.5, "at frontal 0 the high poly outside the low poly is red: {at_zero}");

        set_distances(&mut session, 0.05);
        let covered = red_share(&mut link, &session, everything());
        assert!(covered < at_zero / 10.0, "a cage past the high poly reaches it: {covered}");

        set_distances(&mut session, 0.0);
        let by_name = |session: &mut Session, low_suffix: &str| {
            for set in &mut session.doc.project.texture_sets {
                set.bake.high_poly.match_mode = texturecraft_engine::core::MeshMatchMode::ByMeshName;
                set.bake.high_poly.low_suffix = low_suffix.into();
            }
        };
        by_name(&mut session, "_no_such_suffix");
        let by_name_red = red_share(&mut link, &session, everything());
        assert!(by_name_red > 0.5, "matching by name and other suffixes works out the reach again: {by_name_red}");

        let no_set = BakeVisualization { only_set: Some(session.doc.project.texture_sets.len()), ..everything() };
        let hidden = texturecraft_engine::bake::HIDDEN_HIGH_POLY_VERTEX;
        assert_eq!(red_share(&mut link, &session, no_set), hidden, "a filter that keeps no set hides the whole high poly");
    }
}
