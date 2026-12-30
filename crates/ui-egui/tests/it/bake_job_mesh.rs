//! A bake job belongs to the mesh it started on: when `file.changeMesh` or a reimport swaps the mesh meanwhile, the job is cancelled and its result dropped; a cancel keeps the maps it finished

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Sender;
use std::time::Duration;

use craft::host::queue::{Cancel, Priority};
use egui_kittest::Harness;
use texturecraft_engine::bake::Progress;
use texturecraft_engine::core::BakedMap;
use texturecraft_engine::{EngineError, StreamedBake, StreamedMap};
use texturecraft_ui_egui::{BakeJob, RunningBake, TextureCraftApp};

/// How long a test waits for a bake job that has been told its answer
const JOB_END: Duration = Duration::from_secs(5);

/// An app with a running bake job of set 0 started on mesh `mesh_id`: the app's bake queue runs `job` under set 0, and
/// the map stream sends only what the test sends on the returned end
fn running_job(
    mesh_id: impl FnOnce(u64) -> u64,
    job: impl FnOnce(&Cancel) -> texturecraft_engine::Result<StreamedBake> + Send + 'static,
) -> (Harness<'static, TextureCraftApp>, Arc<Progress>, Sender<StreamedMap>) {
    let session = texturecraft_engine::sample_session(256, 64).unwrap();
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 960.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|context| TextureCraftApp::new(context, session));
    harness.run_steps(4);
    let progress = Arc::new(Progress::new());
    let (map_sender, maps) = std::sync::mpsc::channel();
    let job_mesh_id = mesh_id(harness.state().session.mesh_id);
    let maps_done = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let running = RunningBake {
        set_index: 0,
        progress: progress.clone(),
        maps,
        maps_done,
        maps_total: 1,
        finished: Default::default(),
        sources: Default::default(),
        painted_stroke: 0,
    };
    let app = harness.state_mut();
    app.bake_jobs.submit(0, Priority::VISIBLE, job);
    app.bake = Some(BakeJob { queue: vec![], current: Some(running), total: 1, mesh_id: job_mesh_id, only: None, rebake: None });
    (harness, progress, map_sender)
}

#[test]
fn a_job_on_a_swapped_mesh_is_cancelled_and_dropped() {
    let (mut harness, progress, _map_sender) = running_job(
        |current| current + 1,
        |cancel| {
            cancel.wait();
            Err(EngineError::BakeCancelled)
        },
    );

    harness.step();

    assert!(harness.state().bake.is_none(), "the job is dropped");
    assert!(progress.cancel.load(Ordering::Relaxed), "and its worker is told to stop");
    // A cancelled job holds its set until it ends
    assert!(harness.state().bake_jobs.finish(JOB_END), "the queue's cancel ends the worker");
    assert!(!harness.state().bake_jobs.contains(&0), "nothing of the dropped job stays queued");
}

#[test]
fn a_cancel_keeps_the_maps_the_worker_sent_before_any_frame_took_them() {
    let (mut harness, _progress, map_sender) = running_job(|current| current, |_| Err(EngineError::BakeCancelled));
    let data = Arc::new(vec![0.5; 64 * 64]);
    let normal_before = harness.state().session.baked(0).and_then(|baked| baked.maps.get(&BakedMap::Normal).cloned());
    assert!(normal_before.is_some(), "the sample's Normal map is baked before the job");
    for (index, map) in [BakedMap::Curvature, BakedMap::AmbientOcclusion].into_iter().enumerate() {
        map_sender.send(StreamedMap { map, index, total: 2, resolution: 64, height: 64, data: data.clone() }).unwrap();
    }

    // The worker's cancelled answer is filed before the cancel reads it
    assert!(harness.state().bake_jobs.finish(JOB_END));
    harness.state_mut().cancel_bake();
    let baked = harness.state().session.baked(0).unwrap();
    for map in [BakedMap::Curvature, BakedMap::AmbientOcclusion] {
        assert!(baked.maps.get(&map).is_some_and(|kept| Arc::ptr_eq(kept, &data)), "{map:?} is kept");
    }
    let normal = baked.maps.get(&BakedMap::Normal);
    assert!(normal.zip(normal_before.as_ref()).is_some_and(|(now, before)| Arc::ptr_eq(now, before)), "a map the worker never sent keeps the one baked before");
}

#[test]
fn a_cancel_does_not_keep_maps_from_a_worker_that_already_failed() {
    let (mut harness, _progress, map_sender) = running_job(|current| current, |_| Err(EngineError::Other("the second map failed".into())));
    let map = BakedMap::Normal;
    let before = harness.state().session.baked(0).unwrap().maps[&map].clone();
    let data = Arc::new(vec![0.5; 64 * 64 * map.components()]);
    map_sender.send(StreamedMap { map, index: 0, total: 2, resolution: 64, height: 64, data }).unwrap();
    // The failure is filed before the cancel reads it
    assert!(harness.state().bake_jobs.finish(JOB_END));

    harness.state_mut().cancel_bake();

    let after = &harness.state().session.baked(0).unwrap().maps[&map];
    assert!(Arc::ptr_eq(&before, after), "the failed set leaves the previous bake in place");
}
