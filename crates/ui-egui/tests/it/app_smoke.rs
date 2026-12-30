//! The whole app window, empty and with a project, run for several frames in a debug build: a debug assertion in
//! the shell's first frames fails here, and the window starts with no dialog open.

use eframe::App as _;
use egui_kittest::Harness;
use serde_json::{Value, json};
use texturecraft_engine::Session;
use texturecraft_ui_egui::TextureCraftApp;

use crate::memory_storage::MemoryStorage;

/// Frames the window runs before it is read: the first layout, fonts and the shell's settling passes.
const FRAMES: usize = 8;

fn window(session: Session) -> Harness<'static, TextureCraftApp> {
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 960.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    harness.state_mut().ui.prefs.language = "en".into();
    harness.run_steps(FRAMES);
    harness
}

fn inspect(harness: &mut Harness<'static, TextureCraftApp>) -> Value {
    let ctx = harness.ctx.clone();
    let reply = texturecraft_ui_egui::control::handle(harness.state_mut(), &ctx, "ui.inspect", &json!({}));
    assert_eq!(reply["ok"], true, "{reply}");
    reply["result"].clone()
}

#[test]
fn the_whole_window_runs_empty_and_with_a_project() {
    for (session, open) in
        [(Session::closed().unwrap(), false), (texturecraft_engine::sample_session(super::TEXTURE_RESOLUTION, super::BAKE_RESOLUTION).unwrap(), true)]
    {
        let mut harness = window(session);

        assert_eq!(harness.state().session.project_open, open);

        let state = inspect(&mut harness);

        assert_eq!(state["dialogs"].as_array().map(Vec::len), Some(0), "no dialog opens by itself (open: {open})");
        assert!(state["state"].is_object(), "ui.inspect reports the window state");
        assert!(state["viewport"][2].as_f64().is_some_and(|width| width > 0.0), "the view has room: {}", state["viewport"]);

        let mut storage = MemoryStorage::default();
        harness.state_mut().save(&mut storage);

        assert!(!storage.values.is_empty(), "the window state saves to the in-memory settings");
    }
}
