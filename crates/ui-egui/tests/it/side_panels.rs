//! The rail's side panels: the flyout's float and its saved state, the Export panel's mesh options, the Log's channel
//! tabs and the Shader Settings edit that marks the project modified

use egui::{Pos2, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::docking::Panel;
use texturecraft_ui_egui::state::UiState;

use super::rail::{click_rail, rail_icon};

const WINDOW_SIZE: egui::Vec2 = egui::vec2(1600.0, 960.0);

/// Frames for the first layout and fonts to settle, and for a click to land
const STARTUP_FRAMES: usize = 4;
const SETTLE_FRAMES: usize = 3;

/// Frames for a tooltip to appear under a resting pointer
const TOOLTIP_FRAMES: usize = 30;

fn app() -> Harness<'static, TextureCraftApp> {
    let session = texturecraft_engine::sample_session(256, 64).unwrap();
    let mut harness = Harness::builder()
        .with_size(WINDOW_SIZE)
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    harness.state_mut().ui.prefs.language = "en".into();
    harness.run_steps(STARTUP_FRAMES);
    harness
}

/// The leftmost button labelled `label`: the rail has its own icon of the same name, at the window's right edge
fn button_named<'h>(harness: &'h Harness<'_, TextureCraftApp>, label: &'h str) -> egui_kittest::Node<'h> {
    harness
        .get_all_by_role_and_label(Role::Button, label)
        .min_by(|a, b| a.rect().min.x.total_cmp(&b.rect().min.x))
        .unwrap_or_else(|| panic!("the {label} button"))
}

fn is_floating(harness: &Harness<'_, TextureCraftApp>, panel: Panel) -> bool {
    harness.state().ui.dock.workspace().layout().floating.iter().any(|window| window.contains(&panel))
}

/// Hover the control labelled `label` until its tooltip shows, and tell whether it is disabled and says why
fn says_not_available(harness: &mut Harness<'_, TextureCraftApp>, label: &str) -> bool {
    let node = harness.get_all_by_label(label).next().unwrap_or_else(|| panic!("{label}"));
    let (at, disabled) = (node.rect().center(), node.accesskit_node().is_disabled());
    harness.hover_at(at);
    harness.run_steps(TOOLTIP_FRAMES);
    let node = harness.get_all_by_label(label).next().unwrap_or_else(|| panic!("{label}"));
    disabled && node.accesskit_node().description().is_some_and(|hint| !hint.is_empty())
}

/// Whether the Mesh Export Options dialog is open
fn mesh_options_open(harness: &Harness<'_, TextureCraftApp>) -> bool {
    harness.query_all_by_role_and_label(Role::Dialog, "Mesh Export Options").next().is_some()
}

fn is_on(node: &egui_kittest::Node<'_>) -> bool {
    node.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
}

/// Press at `from`, move to `to` in steps and release: a drag the way a pointer makes it
fn drag(harness: &mut Harness<'_, TextureCraftApp>, from: Pos2, to: Pos2) {
    harness.hover_at(from);
    harness.event(egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    harness.run_steps(1);
    for step in 1..=SETTLE_FRAMES {
        let at = from + (to - from) * (step as f32 / SETTLE_FRAMES as f32);
        harness.event(egui::Event::PointerMoved(at));
        harness.run_steps(1);
    }
    harness.event(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    harness.run_steps(SETTLE_FRAMES);
}

#[test]
fn dragging_a_flyout_out_floats_the_panel_and_the_float_persists() {
    let mut harness = app();
    click_rail(&mut harness, "History");
    assert_eq!(harness.state().ui.flyout, Some(Panel::History), "the rail icon opens the flyout");

    // PLAN: assumed chrome-w8's flyout grip is the tab named after the panel
    let grip = harness.get_by_role_and_label(Role::Tab, "History").rect().center();
    drag(&mut harness, grip, Pos2::new(WINDOW_SIZE.x / 2.0, WINDOW_SIZE.y / 2.0));

    assert!(harness.state().ui.dock.is_visible(Panel::History) && is_floating(&harness, Panel::History), "History floats on its own");
    assert!(harness.state().ui.flyout.is_none(), "the flyout closed");
    assert!(rail_icon(&harness, "History").is_none(), "a floating panel leaves the rail");

    // The floating window is part of the saved interface state
    let saved = serde_json::to_value(&harness.state().ui).unwrap();
    let restored: UiState = serde_json::from_value(saved).unwrap();
    assert_eq!(restored.dock, harness.state().ui.dock);
    assert!(restored.dock.workspace().layout().floating.iter().any(|window| window.contains(&Panel::History)));
}

#[test]
fn mesh_export_options_close_on_project_replacement() {
    let mut harness = app();
    let context = harness.ctx.clone();
    texturecraft_ui_egui::menus::invoke(harness.state_mut(), &context, "file.exportMesh");
    harness.run_steps(SETTLE_FRAMES);
    assert!(mesh_options_open(&harness));

    harness.state_mut().run("project.sample", serde_json::json!({})).unwrap();
    harness.run_steps(SETTLE_FRAMES);

    assert!(!mesh_options_open(&harness));
}

#[test]
fn export_mesh_asks_the_options_then_the_file() {
    let mut harness = app();
    let dir = std::env::temp_dir().join(format!("texturecraft-side-panels-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("mesh.obj");
    let _ = std::fs::remove_file(&file);

    let ctx = harness.ctx.clone();
    texturecraft_ui_egui::menus::invoke(harness.state_mut(), &ctx, "file.exportMesh");
    harness.run_steps(SETTLE_FRAMES);

    assert!(mesh_options_open(&harness));
    let inspected = texturecraft_ui_egui::control::handle(harness.state_mut(), &ctx, "ui.inspect", &serde_json::json!({}));
    assert!(inspected["pick"].is_null(), "no file is asked for before the options");
    for label in ["Without displacement/tessellation", "With displacement/tessellation", "Apply triangulation", "Recompute vertex normals"] {
        assert!(harness.query_by_label(label).is_some(), "{label}");
    }
    assert!(says_not_available(&mut harness, "With displacement/tessellation"));

    // The file is asked for once the options are confirmed; `ui.pick` answers that next pick
    let picked = texturecraft_ui_egui::control::handle(harness.state_mut(), &ctx, "ui.pick", &serde_json::json!({"save": file.to_string_lossy()}));
    assert!(picked.get("error").is_none(), "{picked}");
    button_named(&harness, "Export").click();
    harness.run_steps(SETTLE_FRAMES * 3);

    assert!(!mesh_options_open(&harness), "Export closes the options");
    assert!(file.exists(), "the mesh went to the picked file");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Whether the Log lists `line` as one of its rows
fn log_lists(harness: &Harness<'_, TextureCraftApp>, line: &str) -> bool {
    !crate::log_rows(harness, line).is_empty()
}

#[test]
fn the_log_tabs_show_one_channel_each() {
    let mut harness = app();
    harness.state_mut().session.log.info("Project", "Saved /somewhere/project.tcraft");
    harness.state_mut().session.log.error("Library agent", "resource stone.png: not an image");
    click_rail(&mut harness, "Log");

    assert!(harness.query_by_label("GENERAL").is_some());
    assert!(log_lists(&harness, "[Project] Saved /somewhere/project.tcraft"));
    assert!(!log_lists(&harness, "[Library agent] resource stone.png: not an image"), "asset messages wait under ASSETS");

    // The Log's own ASSETS tab
    harness.get_by_role_and_label(Role::Tab, "ASSETS").click();
    harness.run_steps(SETTLE_FRAMES);

    assert!(log_lists(&harness, "[Library agent] resource stone.png: not an image"));
    assert!(!log_lists(&harness, "[Project] Saved /somewhere/project.tcraft"));
}

#[test]
fn a_shader_edit_marks_the_project_modified() {
    let mut harness = app();
    harness.state_mut().session.modified = false;
    click_rail(&mut harness, "Shader Settings");
    harness.get_by_role_and_label(Role::Tab, "Displacement & tessellation").click();
    harness.run_steps(SETTLE_FRAMES);
    assert!(!harness.state().session.doc.project.display.parallax);

    harness.get_by_role_and_label(Role::CheckBox, "Parallax occlusion (height channel)").click();
    harness.run_steps(SETTLE_FRAMES);

    assert!(harness.state().session.doc.project.display.parallax);
    assert!(is_on(&harness.get_by_role_and_label(Role::CheckBox, "Parallax occlusion (height channel)")));
    assert!(harness.state().session.modified);
}
