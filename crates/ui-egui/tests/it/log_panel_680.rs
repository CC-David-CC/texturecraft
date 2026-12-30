//! The Log panel as in the reference: "[Source] message" lines, multi-selection, and the
//! right-click menu with Copy, Clear (GENERAL) and Clear all / Clear selected (ASSETS)

use egui::accesskit::Role;
use egui::{Event, Modifiers, OutputCommand};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::docking::Panel;

fn app() -> Harness<'static, TextureCraftApp> {
    let session = texturecraft_engine::sample_session(256, 64).unwrap();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1600.0, 960.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    h.state_mut().ui.prefs.language = "en".into();
    {
        let log = &mut h.state_mut().session.log;
        log.clear();
        log.info("Exporter", "first");
        log.warn("Exporter", "second");
        log.error("Python", "third");
        log.error("Library agent", "asset one");
        log.warn("Library agent", "asset two");
    }
    h.run_steps(5);
    crate::show_rail_panel(&mut h, "ui.view.log", Panel::Log);
    h
}

fn line<'h>(h: &'h Harness<'_, TextureCraftApp>, text: &'h str) -> egui_kittest::Node<'h> {
    crate::log_rows(h, text).into_iter().min_by(|a, b| a.rect().top().total_cmp(&b.rect().top())).unwrap_or_else(|| panic!("{text}"))
}

fn key_click(h: &mut Harness<'_, TextureCraftApp>, text: &str, modifiers: Modifiers) {
    let at = line(h, text).rect().center();
    h.hover_at(at);
    h.step();
    h.event_modifiers(Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers }, modifiers);
    h.step();
    h.event_modifiers(Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers }, modifiers);
    h.run_steps(3);
}

#[test]
fn lines_read_source_and_message_without_a_time_stamp() {
    let h = app();
    assert!(!crate::log_rows(&h, "[Exporter] first").is_empty());
    assert!(!crate::log_rows(&h, "[Python] third").is_empty());
    assert!(crate::log_rows(&h, "[Library agent] asset one").is_empty(), "asset lines wait under ASSETS");
}

#[test]
fn log_copy_takes_precedence_over_a_rebound_shortcut() {
    let mut h = app();
    h.state_mut().run("layer.add.fill", serde_json::json!({})).unwrap();
    h.state_mut().ui.keymap.insert("layer.copy".into(), "".into());
    h.state_mut().ui.keymap.insert("layer.duplicate".into(), "Ctrl+C".into());
    let layer_count = h.state().session.doc.project.layers.len();
    key_click(&mut h, "[Exporter] first", Modifiers::NONE);

    h.event(Event::Copy);
    h.step();

    assert!(h.output().platform_output.commands.contains(&OutputCommand::CopyText("[Exporter] first".into())));
    assert_eq!(h.state().session.doc.project.layers.len(), layer_count, "copying a log line cannot duplicate a layer");
}

#[test]
fn a_new_project_starts_with_no_line_selected() {
    let mut h = app();
    key_click(&mut h, "[Exporter] first", Modifiers::NONE);
    assert_eq!(h.state().ui.log_selection.items.len(), 1);
    let ctx = h.ctx.clone();
    texturecraft_ui_egui::control::handle(h.state_mut(), &ctx, "command.run", &serde_json::json!({"id": "project.new", "params": {}}));
    h.run_steps(3);
    assert!(h.state().ui.log_selection.items.is_empty());
}

#[test]
fn mesh_reimport_clears_log_selection_within_the_same_project() {
    let dir = super::temp_dir::TempDir::new("log-mesh-reimport");
    let path = dir.join("quad.obj");
    std::fs::write(&path, "v 0 0 0\nv 1 0 0\nv 1 1 0\nf 1 2 3\n").unwrap();
    let mut h = app();
    h.state_mut().run("file.new", serde_json::json!({"mesh": path, "resolution": 128})).unwrap();
    h.state_mut().session.log.info("Exporter", "before reimport");
    h.run_steps(3);
    key_click(&mut h, "[Exporter] before reimport", Modifiers::NONE);
    assert_eq!(h.state().ui.log_selection.items.len(), 1);
    let project = h.state().session.project_id;

    h.state_mut().run("file.reimportMesh", serde_json::json!({"path": path})).unwrap();
    h.run_steps(3);

    assert_eq!(h.state().session.project_id, project);
    assert!(h.state().ui.log_selection.items.is_empty());
}

#[test]
fn renderer_settings_stays_open_when_opened_in_rendering_mode() {
    let mut h = app();
    h.state_mut().ui.mode = texturecraft_ui_egui::state::Mode::Rendering;
    h.run_steps(3);
    let ctx = h.ctx.clone();
    texturecraft_ui_egui::menus::invoke(h.state_mut(), &ctx, "ui.view.renderer");
    h.run_steps(5);
    assert!(h.state().ui.dock.is_open(Panel::Renderer));
    // The Tracer field: a group named for its label
    assert!(h.query_by_role_and_label(Role::Group, "Tracer").is_some());
}

#[test]
fn the_general_menu_has_copy_and_clear_on_a_line_and_on_empty_space() {
    let mut h = app();
    let at = line(&h, "[Exporter] second").rect().center();
    h.hover_at(at);
    h.step();
    line(&h, "[Exporter] second").click_secondary();
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::MenuItem, "Copy").is_some());
    assert!(h.query_by_role_and_label(Role::MenuItem, "Clear").is_some());
    assert!(h.query_by_role_and_label(Role::MenuItem, "Clear all").is_none());
    assert_eq!(h.state().ui.log_selection.items.len(), 1, "a right-click selects the line under it");

    h.get_by_role_and_label(Role::MenuItem, "Clear").click();
    h.run_steps(3);
    let log = &h.state().session.log;
    assert_eq!(log.len(), 2, "Clear drops the GENERAL lines and keeps the asset lines: {log:?}");
    assert!(log.iter().all(|entry| entry.is_asset()));

    // The empty space under the lines opens the same menu
    let tab = h.get_by_label("ASSETS").rect();
    let empty = egui::pos2(tab.left() + 40.0, tab.bottom() + 150.0);
    h.hover_at(empty);
    h.step();
    h.event(Event::PointerButton { pos: empty, button: egui::PointerButton::Secondary, pressed: true, modifiers: Modifiers::NONE });
    h.step();
    h.event(Event::PointerButton { pos: empty, button: egui::PointerButton::Secondary, pressed: false, modifiers: Modifiers::NONE });
    h.run_steps(3);
    assert!(
        h.query_by_role_and_label(Role::MenuItem, "Copy").is_some() && h.query_by_role_and_label(Role::MenuItem, "Clear").is_some(),
        "the empty space has the line menu"
    );
}

#[test]
fn the_assets_menu_clears_all_or_only_the_selected_lines() {
    let mut h = app();
    h.get_by_label("ASSETS").click();
    h.run_steps(3);
    key_click(&mut h, "[Library agent] asset one", Modifiers::NONE);
    line(&h, "[Library agent] asset one").click_secondary();
    h.run_steps(3);
    assert!(h.query_by_label("Clear all").is_some());
    h.get_by_label("Clear selected").click();
    h.run_steps(3);
    let remaining: Vec<String> = h.state().session.log.iter().filter(|entry| entry.is_asset()).map(|entry| entry.message.clone()).collect();
    assert_eq!(remaining, vec!["asset two".to_string()]);

    line(&h, "[Library agent] asset two").click_secondary();
    h.run_steps(3);
    h.get_by_label("Clear all").click();
    h.run_steps(3);
    assert!(h.state().session.log.iter().all(|entry| !entry.is_asset()));
    assert_eq!(h.state().session.log.len(), 3, "the GENERAL lines stay");
}
