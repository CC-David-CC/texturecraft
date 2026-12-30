//! The Window menu: the Properties view named after the tool, the Docks and Tools toolbars, and Save UI Layout per
//! mode.

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use texturecraft_engine::{Session, Tool};
use texturecraft_ui_egui::state::Mode;
use texturecraft_ui_egui::{TextureCraftApp, menus};

use super::temp_dir::TempDir;

fn app_with(session: Session) -> Harness<'static, TextureCraftApp> {
    let mut h = Harness::builder()
        .with_size(egui::vec2(1600.0, 1000.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    h.state_mut().ui.prefs.language = "en".into();
    h.run_steps(4);
    h
}

fn app() -> Harness<'static, TextureCraftApp> {
    app_with(texturecraft_engine::sample_session(128, 64).unwrap())
}

/// Opens the menu bar's Window menu (the shell's window region has the same name)
fn open_window_menu(h: &mut Harness<'_, TextureCraftApp>) {
    h.get_by_role_and_label(egui::accesskit::Role::MenuItem, "Window").click();
    h.run_steps(3);
}

fn open_sub(h: &mut Harness<'_, TextureCraftApp>, name: &str) {
    open_window_menu(h);
    h.get_by_label(name).click();
    h.run_steps(3);
}

/// Answers the next file pick through the control channel, as a script does before the action that asks.
fn pick(h: &mut Harness<'_, TextureCraftApp>, answer: serde_json::Value) {
    let ctx = h.ctx.clone();
    let reply = texturecraft_ui_egui::control::handle(h.state_mut(), &ctx, "ui.pick", &answer);
    assert!(reply.get("error").is_none(), "{reply}");
    h.run_steps(4);
}

#[test]
fn properties_names_the_tool_while_a_project_is_open() {
    let mut h = app();
    open_sub(&mut h, "Views");
    assert!(h.query_all_by_label_contains(&format!("Properties - {}", Tool::Paint.label())).next().is_some());
    h.state_mut().run("tool.select", serde_json::json!({"tool": Tool::Eraser.id()})).unwrap();
    h.run_steps(3);
    assert!(h.query_all_by_label_contains(&format!("Properties - {}", Tool::Eraser.label())).next().is_some(), "the open menu follows the tool");
    assert!(h.query_all_by_label_contains(&format!("Properties - {}", Tool::Paint.label())).next().is_none());

    let mut closed = app_with(Session::closed().unwrap());
    open_sub(&mut closed, "Views");
    assert!(closed.query_all_by_label_contains("Properties - ").next().is_none());
    assert!(closed.query_all_by_label_contains("Properties").next().is_some());
}

#[test]
fn switching_the_docks_toolbar_off_hides_the_rail_and_the_tools_toolbar_the_tool_shelf() {
    let mut h = app();
    let rail = |h: &Harness<'_, TextureCraftApp>| h.query_all_by_label_contains("Display Settings").next().is_some();
    let shelf = |h: &Harness<'_, TextureCraftApp>| h.query_all_by_label_contains("Eraser").next().is_some();
    assert!(rail(&h) && shelf(&h), "both bars are shown at first");
    let ctx = h.ctx.clone();
    menus::invoke(h.state_mut(), &ctx, "ui.toolbar.docks");
    menus::invoke(h.state_mut(), &ctx, "ui.toolbar.tools");
    h.run_steps(4);
    assert!(!rail(&h), "the docks' icon column is gone");
    assert!(!shelf(&h), "the tool shelf is gone");
}

#[test]
fn save_ui_layout_has_one_entry_per_mode_and_writes_that_modes_layout() {
    let dir = TempDir::new("layout-per-mode");
    for (item, file, mode, baking) in [
        ("Painting Mode", "p.json", Mode::Painting, false),
        ("Rendering Mode", "r.json", Mode::Rendering, false),
        ("Baking Mode", "b.json", Mode::Baking, true),
    ] {
        let mut h = app();
        let path = dir.join(file);
        pick(&mut h, serde_json::json!({"save": path}));
        open_sub(&mut h, "Save UI Layout");
        h.get_by_label_contains(item).click();
        h.run_steps(4);

        let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap_or_else(|e| panic!("{item}: {e}"))).unwrap();
        assert_eq!(saved["mode"], serde_json::to_value(mode).unwrap(), "{item}");
        assert!(saved.get("inactive_mode_dock").is_none(), "only one mode is saved");
        assert!(saved.get("prefs").is_none(), "preferences are not a layout");
        let dock = texturecraft_ui_egui::docking::Dock::from_value(saved["dock"].clone());
        assert_eq!(dock.is_open(texturecraft_ui_egui::docking::Panel::MeshMapBakers), baking);
        assert_eq!(h.state().ui.mode, Mode::Painting, "saving does not switch the mode");
    }
}

#[test]
fn the_legacy_layout_save_command_saves_the_active_mode() {
    let dir = TempDir::new("legacy-layout-save");
    let path = dir.join("layout.json");
    let mut h = app();
    h.state_mut().ui.mode = Mode::Baking;
    h.run_steps(3);
    let ctx = h.ctx.clone();

    pick(&mut h, serde_json::json!({"save": path}));
    let reply = texturecraft_ui_egui::control::handle(h.state_mut(), &ctx, "ui.menu.invoke", &serde_json::json!({"id": "ui.layout.save"}));
    h.run_steps(4);

    assert_eq!(reply["ok"], true);
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(saved["mode"], serde_json::to_value(Mode::Baking).unwrap());
    assert!(saved.get("inactive_mode_dock").is_none());
}
