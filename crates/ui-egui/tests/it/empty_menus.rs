//! The menu bar without a project, and a mode layout that loads without touching the other modes.
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use texturecraft_engine::Session;
use texturecraft_ui_egui::{TextureCraftApp, docking::Panel, menus};

fn app() -> Harness<'static, TextureCraftApp> {
    let mut h = Harness::builder()
        .with_size(egui::vec2(1600.0, 1000.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, Session::closed().unwrap()));
    h.state_mut().ui.prefs.language = "en".into();
    h.run_steps(4);
    h
}

/// Answers the next file pick through the control channel, as a script does before the action that asks.
fn pick(h: &mut Harness<'_, TextureCraftApp>, answer: serde_json::Value) {
    let ctx = h.ctx.clone();
    let reply = texturecraft_ui_egui::control::handle(h.state_mut(), &ctx, "ui.pick", &answer);
    assert!(reply.get("error").is_none(), "{reply}");
    h.run_steps(4);
}

#[test]
fn recent_projects_stays_openable_and_clear_tracks_the_list() {
    let mut h = app();
    h.get_by_label("File").click();
    h.run_steps(3);
    let recent = h.get_by_label("Recent Projects");
    assert!(!recent.accesskit_node().is_disabled());
    recent.click();
    h.run_steps(3);
    assert!(h.get_by_label("Clear").accesskit_node().is_disabled());
    h.state_mut().ui.recent.push("/projects/painted-crate.tcraft".into());
    h.run_steps(3);
    assert!(h.query_by_label("/projects/painted-crate.tcraft").is_some(), "the open menu follows the recent list");
    assert!(!h.get_by_label("Clear").accesskit_node().is_disabled());
    h.get_by_label("Clear").click();
    h.run_steps(3);
    assert!(h.state().ui.recent.is_empty());
}

#[test]
fn loading_a_mode_layout_preserves_the_other_modes_and_preferences() {
    use texturecraft_ui_egui::state::Mode;
    let dir = super::temp_dir::TempDir::new("mode-layout-isolation");
    let file = dir.join("rendering.json");
    let mut h = app();
    h.state_mut().run("project.new", serde_json::json!({"mesh":"cube", "resolution":128})).unwrap();
    h.state_mut().ui.mode = Mode::Rendering;
    h.run_steps(3);
    h.state_mut().ui.dock.focus(Panel::Renderer);
    let ctx = h.ctx.clone();
    pick(&mut h, serde_json::json!({"save": file}));
    menus::invoke(h.state_mut(), &ctx, "ui.layout.save.rendering");
    h.run_steps(4);
    h.state_mut().ui.mode = Mode::Painting;
    h.run_steps(3);
    h.state_mut().ui.dock.close(Panel::Assets);
    h.state_mut().ui.prefs.autosave_minutes = 17;
    h.state_mut().ui.mode = Mode::Baking;
    h.run_steps(3);
    h.state_mut().ui.dock.close(Panel::MeshMapBakers);
    pick(&mut h, serde_json::json!({"files": [file]}));
    menus::invoke(h.state_mut(), &ctx, "ui.layout.load");
    h.run_steps(4);
    assert_eq!(h.state().ui.mode, Mode::Rendering);
    assert!(h.state().ui.dock.is_open(Panel::Renderer));
    assert_eq!(h.state().ui.prefs.autosave_minutes, 17);
    h.state_mut().ui.mode = Mode::Painting;
    h.run_steps(3);
    assert!(!h.state().ui.dock.is_open(Panel::Assets));
    h.state_mut().ui.mode = Mode::Baking;
    h.run_steps(3);
    assert!(!h.state().ui.dock.is_open(Panel::MeshMapBakers));
}
