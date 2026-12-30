//! Closing the app, or opening or closing a project, with unsaved changes asks whether to save
//! them first.

use egui::{Role, ViewportCommand, ViewportEvent, ViewportId};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::state::Unsaved;

fn harness(modified: bool) -> Harness<'static, TextureCraftApp> {
    let mut session = texturecraft_engine::sample_session(256, 64).unwrap();
    session.modified = modified;
    let mut h = Harness::builder()
        .with_size(egui::vec2(1600.0, 960.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    h.run_steps(4);
    h
}

/// The window's close button, for one frame.
fn request_close(h: &mut Harness<'_, TextureCraftApp>) {
    h.input_mut().viewports.entry(ViewportId::ROOT).or_default().events.push(ViewportEvent::Close);
    h.step();
    h.input_mut().viewports.entry(ViewportId::ROOT).or_default().events.clear();
}

/// The viewport commands of the last frame.
fn sent(h: &Harness<'_, TextureCraftApp>, cmd: &ViewportCommand) -> bool {
    h.output().viewport_output.get(&ViewportId::ROOT).is_some_and(|v| v.commands.contains(cmd))
}

#[test]
fn closing_with_changes_asks_and_dont_save_closes() {
    let mut h = harness(true);
    request_close(&mut h);
    assert!(sent(&h, &ViewportCommand::CancelClose), "the close waits for an answer");
    h.run_steps(2);
    assert_eq!(h.state().ui.windows.unsaved, Some(Unsaved::Quit), "the dialog is open");
    h.get_by_role_and_label(Role::Button, "Don't Save").click();
    h.step();
    assert!(sent(&h, &ViewportCommand::Close), "Don't save closes the app");
    assert!(h.state().ui.windows.unsaved.is_none());

    // Native eframe returns a programmatic Close as a viewport event on the next frame
    request_close(&mut h);

    assert_eq!(sent(&h, &ViewportCommand::CancelClose), cfg!(target_os = "macos"), "the dismissed dialog cannot hold the accepted close");
    assert!(h.state().ui.windows.unsaved.is_none());
}

#[test]
fn cancel_keeps_the_app_open() {
    let mut h = harness(true);
    request_close(&mut h);
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "Cancel").click();
    h.step();
    assert!(!sent(&h, &ViewportCommand::Close));
    assert!(h.state().ui.windows.unsaved.is_none(), "Cancel closes the dialog");
    assert!(h.state().session.modified, "and keeps the changes");
}

#[test]
fn closing_without_changes_does_not_ask() {
    let mut h = harness(false);
    request_close(&mut h);
    // macOS keeps the window for `-[NSApplication terminate:]` to close; elsewhere it closes now.
    assert_eq!(sent(&h, &ViewportCommand::CancelClose), cfg!(target_os = "macos"));
    assert!(h.state().ui.windows.unsaved.is_none());
}

/// A project picked or dropped in the browser arrives as bytes; it waits on the same dialog.
#[test]
fn a_dropped_project_waits_on_the_dialog() {
    let mut h = harness(true);
    let dropped =
        texturecraft_engine::Session::new_project("Dropped", texturecraft_engine::geom::primitives::cube(1.0).unwrap(), "builtin:cube", None, 128).unwrap();
    texturecraft_ui_egui::web_files::load(h.state_mut(), "dropped.tcraft", dropped.to_project_bytes().unwrap());
    h.run_steps(4);
    assert!(matches!(h.state().ui.windows.unsaved, Some(Unsaved::Load(ref name, _)) if name == "dropped.tcraft"), "the dialog is open");
    assert_ne!(h.state().session.doc.project.name, "Dropped", "the project stays until answered");
    h.get_by_role_and_label(Role::Button, "Don't Save").click();
    h.run_steps(2);
    assert_eq!(h.state().session.doc.project.name, "Dropped", "Don't save opens it");
    assert!(h.state().ui.windows.unsaved.is_none());
}

#[test]
fn closing_the_project_with_changes_asks_first() {
    let mut h = harness(true);
    h.state_mut().session.doc.project.name = "Edited".into();
    let name = |h: &Harness<'_, TextureCraftApp>| h.state().session.doc.project.name.clone();
    let ctx = h.ctx.clone();
    texturecraft_ui_egui::menus::invoke(h.state_mut(), &ctx, "file.close");
    h.run_steps(4);
    assert_eq!(h.state().ui.windows.unsaved, Some(Unsaved::Command("file.close".into())), "the dialog is open");
    assert_eq!(name(&h), "Edited", "the project stays until answered");
    h.get_by_role_and_label(Role::Button, "Don't Save").click();
    h.run_steps(2);
    assert!(!h.state().session.project_open, "Don't Save closes the project");
    assert!(h.state().ui.windows.unsaved.is_none() && !h.state().session.modified);
}

/// Start a bake of set 0 that runs for many frames: a large ambient occlusion map with many rays
pub(crate) fn start_a_long_bake(h: &mut Harness<'_, TextureCraftApp>) {
    let set = &mut h.state_mut().session.doc.project.texture_sets[0];
    set.bake.common.resolution = texturecraft_engine::core::BakeResolution::R4096;
    set.bake.maps.select([texturecraft_engine::core::BakedMap::AmbientOcclusion]);
    set.bake.maps.ao.parameters.rays.rays = 256;
    h.state_mut().ui.prefs.live_preview_baking = false;
    h.state_mut().start_bake(vec![0]);
    h.run_steps(2);
    assert!(h.state().bake.is_some(), "the bake runs");
}

#[test]
fn quitting_during_a_bake_asks_to_stop_it_before_the_unsaved_changes() {
    let mut h = harness(true);
    start_a_long_bake(&mut h);

    request_close(&mut h);
    assert!(sent(&h, &ViewportCommand::CancelClose), "the close waits for an answer");
    h.run_steps(2);
    assert_eq!(h.state().ui.windows.bake_running, Some(Unsaved::Quit));
    assert!(h.state().ui.windows.unsaved.is_none(), "the unsaved question comes after");
    assert!(h.get_by_role_and_label(Role::Button, "Keep Baking").is_focused(), "Keep Baking is the default answer");

    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    assert!(h.state().ui.windows.bake_running.is_none() && h.state().bake.is_some(), "Keep Baking leaves the bake running");

    request_close(&mut h);
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "Stop Bake and Quit").click();
    h.run_steps(2);
    assert!(h.state().bake.is_none(), "the bake stopped");
    assert_eq!(h.state().ui.windows.unsaved, Some(Unsaved::Quit), "then the unsaved question");
}

#[test]
fn stopping_a_bake_to_quit_drops_its_finished_maps_instead_of_asking_to_save_them() {
    let mut h = harness(false);
    h.state_mut().session.doc.baked.clear();
    let set = &mut h.state_mut().session.doc.project.texture_sets[0];
    set.bake.common.resolution = texturecraft_engine::core::BakeResolution::R4096;
    set.bake.maps.select([texturecraft_engine::core::BakedMap::Normal, texturecraft_engine::core::BakedMap::AmbientOcclusion]);
    set.bake.maps.ao.parameters.rays.rays = 256;
    h.state_mut().start_bake(vec![0]);

    // The normal map finishes long before the ambient occlusion map
    let started = std::time::Instant::now();
    let maps_done = |h: &Harness<'_, TextureCraftApp>| {
        h.state().bake.as_ref().and_then(|job| job.current.as_ref()).map_or(0, |running| running.maps_done.load(std::sync::atomic::Ordering::Relaxed))
    };
    while maps_done(&h) == 0 && started.elapsed() < std::time::Duration::from_secs(120) {
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(maps_done(&h) > 0 && h.state().bake.is_some(), "a map finished while the bake runs");

    request_close(&mut h);
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "Stop Bake and Quit").click();
    h.step();

    assert!(sent(&h, &ViewportCommand::Close), "the window closes");
    assert!(h.state().ui.windows.unsaved.is_none() && !h.state().session.modified, "the canceled maps are not a change to save");
    assert!(h.state().session.doc.baked.values().all(|baked| baked.maps.is_empty()), "nothing was stored on the way out");
}

#[test]
fn closing_the_project_during_a_bake_without_changes_asks_only_about_the_bake() {
    let mut h = harness(false);
    start_a_long_bake(&mut h);
    let ctx = h.ctx.clone();

    texturecraft_ui_egui::menus::invoke(h.state_mut(), &ctx, "file.close");
    h.run_steps(3);
    assert_eq!(h.state().ui.windows.bake_running, Some(Unsaved::Command("file.close".into())));
    assert!(h.state().session.project_open, "the project stays until answered");
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert!(h.state().session.project_open && h.state().bake.is_some(), "Escape keeps baking");

    texturecraft_ui_egui::menus::invoke(h.state_mut(), &ctx, "file.close");
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "Stop Bake and Close").click();
    h.run_steps(3);
    assert!(!h.state().session.project_open, "Stop closes the project");
    assert!(h.state().ui.windows.bake_running.is_none() && h.state().ui.windows.unsaved.is_none());
}

#[test]
fn a_bake_ending_while_asked_lets_the_action_go_on() {
    let mut h = harness(false);
    start_a_long_bake(&mut h);
    let ctx = h.ctx.clone();
    texturecraft_ui_egui::menus::invoke(h.state_mut(), &ctx, "file.close");
    h.run_steps(3);

    h.state_mut().cancel_bake();
    h.run_steps(3);
    assert!(!h.state().session.project_open, "nothing holds the close any more");
}

#[test]
fn control_cannot_start_a_new_bake_while_a_previous_stop_decision_is_pending() {
    let mut h = harness(false);
    start_a_long_bake(&mut h);
    let ctx = h.ctx.clone();
    texturecraft_ui_egui::menus::invoke(h.state_mut(), &ctx, "file.close");
    h.run_steps(2);
    assert!(h.state().ui.windows.bake_running.is_some());

    let canceled = texturecraft_ui_egui::control::handle(h.state_mut(), &ctx, "ui.bake.cancel", &serde_json::Value::Null);
    assert_eq!(canceled["ok"], true);
    let start = texturecraft_ui_egui::control::handle(h.state_mut(), &ctx, "ui.bake.start", &serde_json::json!({"ts": [0]}));

    assert_eq!(start["ok"], false, "{start}");
    assert!(h.state().bake.is_none(), "the stop decision cannot transfer to another bake");
    h.run_steps(3);
    assert!(!h.state().session.project_open, "closing continues after the original bake ends");
}

#[test]
fn control_cannot_start_a_new_bake_while_the_exit_is_waiting_on_unsaved_changes() {
    let mut h = harness(true);
    start_a_long_bake(&mut h);
    request_close(&mut h);
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "Stop Bake and Quit").click();
    h.run_steps(2);
    assert_eq!(h.state().ui.windows.unsaved, Some(Unsaved::Quit));
    let ctx = h.ctx.clone();
    let params = serde_json::json!({"ts": [0]});

    let start = texturecraft_ui_egui::control::handle(h.state_mut(), &ctx, "ui.bake.start", &params);

    assert_eq!(start["ok"], false, "{start}");
    assert!(h.state().bake.is_none());

    h.get_by_role_and_label(Role::Button, "Cancel").click();
    h.run_steps(2);
    let start = texturecraft_ui_egui::control::handle(h.state_mut(), &ctx, "ui.bake.start", &params);

    assert_eq!(start["ok"], true, "{start}");
    assert!(h.state().bake.is_some(), "baking is available again after dismissing the exit");
    h.state_mut().cancel_bake();
}

#[test]
fn a_close_waiting_on_a_bake_does_not_close_a_replacement_project() {
    let mut h = harness(false);
    start_a_long_bake(&mut h);
    let ctx = h.ctx.clone();
    texturecraft_ui_egui::menus::invoke(h.state_mut(), &ctx, "file.close");
    h.run_steps(2);
    assert!(h.state().ui.windows.bake_running.is_some());

    let cancel = texturecraft_ui_egui::control::handle(h.state_mut(), &ctx, "ui.bake.cancel", &serde_json::Value::Null);
    assert_eq!(cancel["ok"], true, "{cancel}");
    let open = texturecraft_ui_egui::control::handle(h.state_mut(), &ctx, "command.run", &serde_json::json!({"id": "project.sample"}));
    assert_eq!(open["ok"], true, "{open}");
    let replacement = h.state().session.project_id;
    h.run_steps(3);

    assert_eq!(h.state().session.project_id, replacement, "the old project's pending Close was discarded");
    assert!(h.state().session.project_open);
    assert!(h.state().ui.windows.bake_running.is_none());
}

#[test]
fn the_control_channel_does_not_replace_the_project_during_a_bake() {
    let mut h = harness(false);
    start_a_long_bake(&mut h);
    let ctx = h.ctx.clone();

    let reply = texturecraft_ui_egui::control::handle(h.state_mut(), &ctx, "command.run", &serde_json::json!({"id": "project.sample"}));
    assert!(reply["error"].as_str().is_some_and(|error| error.starts_with("a bake is running")), "{reply}");
    assert!(h.state().bake.is_some(), "the bake goes on");
    h.state_mut().cancel_bake();
}

/// Turn the running bake into an automatic rebake of set 0's ambient occlusion map
fn make_it_a_rebake(h: &mut Harness<'_, TextureCraftApp>) {
    let map = texturecraft_engine::core::BakedMap::AmbientOcclusion;
    let source = h.state().session.bake_source(0, map).expect("set 0 has a bake source");
    h.state_mut().bake.as_mut().expect("the bake runs").rebake = Some((0, map, source, None));
}

#[test]
fn quitting_during_an_automatic_rebake_closes_without_asking() {
    let mut h = harness(false);
    start_a_long_bake(&mut h);
    make_it_a_rebake(&mut h);

    request_close(&mut h);
    assert!(!sent(&h, &ViewportCommand::CancelClose), "nothing holds the close");
    h.run_steps(2);
    assert!(h.state().ui.windows.bake_running.is_none(), "no question");
    assert!(h.state().bake.is_none(), "the rebake stopped");
}

#[test]
fn quitting_with_an_automatic_rebake_result_waiting_does_not_ask_to_save_it() {
    use texturecraft_engine::core::{BakeResolution, BakedMap};

    let mut h = harness(false);
    let app = h.state_mut();
    app.session.doc.baked.clear();
    let set = &mut app.session.doc.project.texture_sets[0];
    set.bake.common.resolution = BakeResolution::R32;
    set.bake.maps.select([BakedMap::AmbientOcclusion]);

    app.start_bake(vec![0]);
    make_it_a_rebake(&mut h);
    h.step();

    // Wait on the worker channels because other tests share the pool
    let running = h.state().bake.as_ref().and_then(|job| job.current.as_ref()).expect("the bake worker started");
    let result = running.maps.recv().expect("the worker produced a map");
    assert!(h.state().bake_jobs.finish(std::time::Duration::from_secs(600)), "the worker completed");
    drop(h.state().bake_jobs.try_recv().expect("the worker filed its result").result.unwrap());

    let map_buffer = std::sync::Arc::downgrade(&result.data);
    let running = h.state_mut().bake.as_mut().and_then(|job| job.current.as_mut()).unwrap();
    running.finished.resolution = result.resolution;
    running.finished.maps.insert(result.map, result.data);

    request_close(&mut h);

    assert!(!sent(&h, &ViewportCommand::CancelClose), "the finished map does not turn a clean project into an unsaved project");
    assert!(h.state().ui.windows.unsaved.is_none());
    assert!(h.state().session.doc.baked.values().all(|baked| baked.maps.is_empty()));
    assert!(map_buffer.upgrade().is_none(), "canceling the rebake releases its result");
}

#[test]
fn the_control_channel_replaces_the_project_during_an_automatic_rebake() {
    let mut h = harness(false);
    start_a_long_bake(&mut h);
    make_it_a_rebake(&mut h);
    let ctx = h.ctx.clone();

    let reply = texturecraft_ui_egui::control::handle(h.state_mut(), &ctx, "command.run", &serde_json::json!({"id": "project.sample"}));
    assert_eq!(reply["ok"], true, "{reply}");
    assert!(h.state().bake.is_none(), "the rebake stopped");
}
