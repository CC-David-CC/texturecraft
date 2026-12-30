//! Bake mode: while a bake runs the 3D view shows the maps landing on the model, the previous view
//! mode comes back when the bake ends, is cancelled or Bake mode is left, and painting is paused.

use egui_kittest::Harness;
use texturecraft_engine::ViewMode;
use texturecraft_engine::core::{BakeResolution, BakedMap};
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::state::Mode;

const MAPS: [BakedMap; 3] = [BakedMap::Id, BakedMap::AmbientOcclusion, BakedMap::Height];

fn harness() -> Harness<'static, TextureCraftApp> {
    let mut session = texturecraft_engine::sample_session(256, 64).unwrap();
    for texture_set in &mut session.doc.project.texture_sets {
        texture_set.bake = Default::default();
        texture_set.bake.common.resolution = BakeResolution::R64;
        texture_set.bake.maps.ao.parameters.rays.rays = 8;
        texture_set.bake.maps.select(MAPS);
    }

    session.view = ViewMode::UvChecker;
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1400.0, 900.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|context| TextureCraftApp::new(context, session));
    harness.state_mut().ui.mode = Mode::Baking;
    harness.run_steps(3);
    harness
}

/// Frames until the bake is gone, with the view mode after each one.
fn run_to_the_end(harness: &mut Harness<'static, TextureCraftApp>) -> Vec<ViewMode> {
    let mut seen = Vec::new();
    for _ in 0..4000 {
        harness.run_steps(1);
        seen.push(harness.state().session.view);
        if harness.state().bake.is_none() {
            return seen;
        }

        std::thread::sleep(std::time::Duration::from_millis(2));
    }

    panic!("the bake did not finish");
}

#[test]
fn the_view_shows_each_map_as_it_lands_and_the_previous_mode_comes_back() {
    let mut harness = harness();

    harness.state_mut().start_bake(vec![0]);

    // Right away: the first map shows, still neutral
    assert_eq!(harness.state().session.view, ViewMode::MeshMap(MAPS[0]));
    harness.run_steps(1);
    assert!(harness.state().bake_status().is_some_and(|status| status.contains("/3")), "the status line names the stage");
    let seen = run_to_the_end(&mut harness);

    // Every requested map was shown at some frame, in request order
    let mut shown: Vec<BakedMap> = Vec::new();
    for view in seen {
        if let ViewMode::MeshMap(map) = view
            && shown.last() != Some(&map)
        {
            shown.push(map);
        }
    }
    assert_eq!(shown, MAPS);
    assert_eq!(harness.state().session.view, ViewMode::UvChecker, "the mode in use before the bake is back");
    assert!(!harness.state().session.bake_preview_active());
    assert!(MAPS.iter().all(|map| harness.state().session.doc.baked[&0].maps.contains_key(map)));
}

#[test]
fn bake_leaves_the_view_alone_with_live_preview_off() {
    let mut harness = harness();
    harness.state_mut().ui.prefs.live_preview_baking = false;

    harness.state_mut().start_bake(vec![0]);

    assert!(harness.state().session.bake_preview_active(), "the bake still pauses painting");
    assert!(harness.state().session.painting_blocked().is_some());
    let seen = run_to_the_end(&mut harness);

    assert!(seen.iter().all(|view| *view == ViewMode::UvChecker), "no frame showed a bake map: {seen:?}");
    assert_eq!(harness.state().session.view, ViewMode::UvChecker);
    assert!(MAPS.iter().all(|map| harness.state().session.doc.baked[&0].maps.contains_key(map)), "the bake still applies");
}

#[test]
fn active_bake_controls_accept_pointer_input_when_the_3d_pane_is_a_sliver() {
    use egui_kittest::kittest::{NodeT, Queryable};
    use std::sync::mpsc;
    use texturecraft_ui_egui::RunningBake;
    use texturecraft_ui_egui::state::ViewLayout;

    let mut harness = harness();
    let (_map_sender, maps) = mpsc::channel();
    let app = harness.state_mut();
    app.ui.layout = ViewLayout::Split;
    app.ui.split_ratio = 0.02;
    app.start_bake(vec![0]);
    let job = app.bake.as_mut().unwrap();
    job.current = Some(RunningBake {
        set_index: job.queue.remove(0),
        progress: Default::default(),
        maps,
        maps_done: Default::default(),
        maps_total: MAPS.len(),
        finished: Default::default(),
        sources: Default::default(),
        painted_stroke: 0,
    });
    harness.run_steps(4);

    harness.get_by_value("Follow Newest Map").click();
    harness.run_steps(3);
    harness.get_by_label("Material").click();
    harness.run_steps(3);
    assert_eq!(harness.state().session.view, ViewMode::Material);

    harness.get_by_label("Return to Painting Mode").click();
    harness.run_steps(3);
    assert_eq!(harness.state().ui.mode, Mode::Painting);
    assert!(harness.state().bake.is_some());

    harness.state_mut().ui.mode = Mode::Baking;
    harness.run_steps(3);
    let footer = harness.get_by_label("Return to Painting Mode").parent().unwrap();
    footer.get_by_label("Cancel").click();
    harness.run_steps(3);
    assert!(harness.state().bake.is_none());
}

#[test]
fn cancelling_before_a_map_finishes_restores_the_view_and_leaves_the_document_alone() {
    use craft::host::queue::Priority;
    use std::sync::{Arc, atomic::Ordering, mpsc};
    use texturecraft_engine::bake::Progress;
    use texturecraft_ui_egui::RunningBake;

    let mut harness = harness();
    let before = harness.state().session.doc.baked.get(&0).cloned();
    let progress = Arc::new(Progress::new());

    // The map stream stays open and empty and the worker answers only once cancelled, so cancellation precedes the first map
    let (_map_sender, maps) = mpsc::channel();
    let app = harness.state_mut();
    app.start_bake(vec![0]);
    let job = app.bake.as_mut().unwrap();
    let set_index = job.queue.remove(0);
    app.bake_jobs.submit(set_index, Priority::VISIBLE, |cancel| {
        cancel.wait();
        Err(texturecraft_engine::EngineError::BakeCancelled)
    });
    job.current = Some(RunningBake {
        set_index,
        progress: Arc::clone(&progress),
        maps,
        maps_done: Default::default(),
        maps_total: MAPS.len(),
        finished: Default::default(),
        sources: Default::default(),
        painted_stroke: 0,
    });
    harness.run_steps(1);

    assert!(harness.state().session.bake_preview_active());

    let (at, viewport) = (texturecraft_engine::geom::glam::Vec2::new(5.0, 5.0), texturecraft_engine::geom::glam::Vec2::new(100.0, 100.0));
    assert!(harness.state_mut().session.begin_stroke(at, viewport, 1.0).is_err(), "painting is paused");

    harness.state_mut().cancel_bake();
    harness.run_steps(2);

    assert!(progress.cancel.load(Ordering::Relaxed), "cancellation reaches the running worker");
    assert_eq!(harness.state().session.view, ViewMode::UvChecker);
    assert!(!harness.state().session.bake_preview_active() && harness.state().bake.is_none());
    assert_eq!(harness.state().session.doc.baked.get(&0).cloned(), before);
}

#[test]
fn leaving_bake_mode_closes_the_preview_but_the_bake_goes_on() {
    let mut harness = harness();

    harness.state_mut().start_bake(vec![0]);
    harness.run_steps(2);
    harness.state_mut().ui.mode = Mode::Painting;
    harness.run_steps(2);

    assert_eq!(harness.state().session.view, ViewMode::UvChecker);
    assert!(!harness.state().session.bake_preview_active());
    run_to_the_end(&mut harness);

    assert!(harness.state().session.doc.baked[&0].maps.contains_key(&BakedMap::Height), "the bake finished and was applied");
    assert_eq!(harness.state().session.view, ViewMode::UvChecker);
}

#[test]
fn the_painting_message_is_a_translated_key() {
    assert_eq!(texturecraft_ui_egui::PAINTING_PAUSED, texturecraft_engine::bake_preview::PAINTING_PAUSED);
}

#[test]
fn a_ready_result_waits_for_the_map_stream_to_close() {
    use craft::host::queue::Priority;
    use std::sync::{Arc, atomic::AtomicUsize, mpsc};
    use texturecraft_engine::bake::Progress;
    use texturecraft_ui_egui::{BakeJob, RunningBake};

    let mut harness = harness();
    let before = harness.state().session.doc.baked.clone();
    let mut task = harness.state().session.bake_task(0).unwrap();
    task.tracer = None;
    let mut finished_maps = Vec::new();
    let output = task.run_streaming(&Progress::new(), &mut |map| finished_maps.push(map)).unwrap();
    let (map_sender, maps) = mpsc::channel();
    let app = harness.state_mut();
    app.start_bake(vec![0]);
    // The worker's result is ready at once; only the map stream is still open
    app.bake_jobs.submit(0, Priority::VISIBLE, move |_| Ok(output));
    assert!(app.bake_jobs.finish(std::time::Duration::from_secs(5)), "the result is filed before the first frame");
    let mesh_id = app.session.mesh_id;
    app.bake = Some(BakeJob {
        queue: Vec::new(),
        total: 1,
        mesh_id,
        only: None,
        rebake: None,
        current: Some(RunningBake {
            set_index: 0,
            progress: Arc::new(Progress::new()),
            maps,
            maps_done: Arc::new(AtomicUsize::new(MAPS.len())),
            maps_total: MAPS.len(),
            finished: Default::default(),
            sources: Default::default(),
            painted_stroke: 0,
        }),
    });

    // A ready result cannot make an earlier empty map read conclusive
    harness.run_steps(1);

    assert!(harness.state().bake.is_some(), "an open map stream can still deliver a map");
    assert_eq!(harness.state().session.doc.baked, before);

    for map in finished_maps {
        map_sender.send(map).unwrap();
    }
    drop(map_sender);

    // Each queued map must reach a frame before the result ends the preview
    for map in MAPS {
        harness.run_steps(1);

        assert_eq!(harness.state().session.view, ViewMode::MeshMap(map));
        assert!(harness.state().session.bake_preview_baked(0).unwrap().maps.contains_key(&map));
        assert_eq!(harness.state().session.doc.baked, before);
    }

    harness.run_steps(1);

    assert!(harness.state().bake.is_none());
    assert_eq!(harness.state().session.view, ViewMode::UvChecker);
    assert!(MAPS.iter().all(|map| harness.state().session.doc.baked[&0].maps.contains_key(map)));
}

#[test]
fn an_invalid_set_does_not_start_a_partial_bake_or_change_the_view() {
    let mut harness = harness();
    let app = harness.state();
    let invalid_set = app.session.set_count();
    let expected_error = app.session.doc.project.texture_set(invalid_set).unwrap_err().to_string();
    let view = app.session.view;
    let revision = app.session.revision;
    let history_steps = app.session.history_labels().len();

    for only in [None, Some(MAPS[1])] {
        let app = harness.state_mut();
        if let Some(map) = only {
            app.start_bake_of(vec![0, invalid_set], Some(map));
        } else {
            app.start_bake(vec![0, invalid_set]);
        }

        assert!(app.bake.is_none(), "validate every set before queuing any work");
        assert!(!app.session.bake_preview_active());
        assert_eq!(app.session.view, view);
        assert_eq!(app.session.revision, revision);
        assert_eq!(app.session.history_labels().len(), history_steps);

        // The notice shows once a frame has run
        harness.run_steps(1);
        assert!(crate::notices(&harness).iter().any(|(text, error)| *error && text.contains(&expected_error)), "the invalid set is named in an error notice");
    }
}

#[test]
fn a_rows_quick_bake_bakes_that_map_alone_and_keeps_the_others() {
    let mut harness = harness();
    harness.state_mut().start_bake(vec![0]);
    run_to_the_end(&mut harness);
    let before = harness.state().session.doc.baked[&0].maps.clone();

    harness.state_mut().session.doc.project.texture_sets[0].bake.maps.select([]);
    harness.state_mut().start_bake_of(vec![0], Some(MAPS[1]));
    assert_eq!(harness.state().session.view, ViewMode::MeshMap(MAPS[1]), "the preview shows the one map");
    run_to_the_end(&mut harness);

    let after = &harness.state().session.doc.baked[&0].maps;
    assert_eq!(after.keys().collect::<Vec<_>>(), before.keys().collect::<Vec<_>>(), "the other maps stay");
    for map in MAPS {
        assert_eq!(!std::sync::Arc::ptr_eq(&after[&map], &before[&map]), map == MAPS[1], "{map:?}");
    }
}
