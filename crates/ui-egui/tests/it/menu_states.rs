//! The catalog's command states: what an open project and the mode enable, what reads checked, and the order in which
//! Escape ends a pick and then a stroke.

use egui::accesskit::Toggled;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use texturecraft_engine::{Session, Tool};
use texturecraft_ui_egui::docking::Panel;
use texturecraft_ui_egui::state::{Mode, ViewLayout};
use texturecraft_ui_egui::{TextureCraftApp, menus};

use super::SETTLE_FRAMES;

/// Frames between the steps of a drag
const FRAMES_PER_DRAG_EVENT: usize = 2;

fn app_with(session: Session) -> Harness<'static, TextureCraftApp> {
    let mut h = Harness::builder()
        .with_size(egui::vec2(1600.0, 1000.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    h.state_mut().ui.prefs.language = "en".into();
    h.run_steps(SETTLE_FRAMES);
    h
}

fn sample() -> Harness<'static, TextureCraftApp> {
    app_with(texturecraft_engine::sample_session(128, 64).unwrap())
}

fn tool_id(tool: Tool) -> String {
    format!("tool.{}", tool.id())
}

fn invoke(h: &mut Harness<'_, TextureCraftApp>, id: &str) {
    let ctx = h.ctx.clone();
    menus::invoke(h.state_mut(), &ctx, id);
    h.run_steps(SETTLE_FRAMES);
}

/// Opens the menu bar's menu `title` (the shell's window region is named "Window" too)
fn open_menu(h: &mut Harness<'_, TextureCraftApp>, title: &str) {
    h.get_by_role_and_label(egui::accesskit::Role::MenuItem, title).click();
    h.run_steps(SETTLE_FRAMES);
}

/// Whether the menu bar shows File › More Save Options greyed: the bar reads the same states as `menus::enabled`.
fn more_save_options_disabled(h: &mut Harness<'_, TextureCraftApp>) -> bool {
    open_menu(h, "File");
    let disabled = h.get_by_label_contains("More Save Options").accesskit_node().is_disabled();
    h.key_press(egui::Key::Escape);
    h.run_steps(SETTLE_FRAMES);
    disabled
}

/// The check the open Window menu shows on Hide UI.
fn hide_ui_check(h: &Harness<'_, TextureCraftApp>) -> Option<Toggled> {
    h.query_all_by_label_contains("Hide UI").find_map(|node| node.accesskit_node().toggled())
}

#[test]
fn enabled_follows_the_open_project_and_the_mode() {
    let paint = tool_id(Tool::Paint);
    let gated = ["file.save", "file.close", "ui.export", "ui.mode.bake", "ui.mode.paint", "viewport.quickMask", "viewport.displayMaterial", paint.as_str()];

    let mut blank = app_with(Session::closed().unwrap());
    for id in gated.iter().copied().chain(["edit.undo"]) {
        assert!(!menus::enabled(blank.state(), id), "{id} needs a project");
    }
    for id in ["ui.newProject", "file.open", "ui.settings", "ui.about", "ui.quit", "window.toggle_panels"] {
        assert!(menus::enabled(blank.state(), id), "{id} works without a project");
    }
    assert!(more_save_options_disabled(&mut blank), "the save group follows the project");

    let mut open = sample();
    for id in gated {
        assert!(menus::enabled(open.state(), id), "{id} is on with a project");
    }
    assert!(!more_save_options_disabled(&mut open), "the save group is on with a project");

    let eraser = tool_id(Tool::Eraser);
    open.state_mut().ui.mode = Mode::Baking;
    assert!(!menus::enabled(open.state(), &paint), "Paint is off in Baking while no bake brush paints");
    open.state_mut().ui.bake_paint_brush.on = true;
    assert!(menus::enabled(open.state(), &paint), "Paint is the bake brush while it paints");
    assert!(!menus::enabled(open.state(), &eraser), "no other tool works in Baking");
    assert!(!menus::enabled(open.state(), "viewport.quickMask"), "the quick mask is a Painting control");

    open.state_mut().ui.mode = Mode::Rendering;
    assert!(!menus::enabled(open.state(), &paint), "Rendering has no tools");
}

#[test]
fn checked_follows_state() {
    let blank = app_with(Session::closed().unwrap());
    assert!(!menus::enabled(blank.state(), "viewport.quickMask"));
    assert_eq!(menus::checked(blank.state(), "viewport.quickMask"), Some(true), "the greyed quick mask reads checked without a project");

    let mut h = sample();
    open_menu(&mut h, "Window");
    assert_eq!(hide_ui_check(&h), Some(Toggled::False), "the panels show at first");
    h.key_press(egui::Key::Escape);
    h.run_steps(SETTLE_FRAMES);
    invoke(&mut h, "window.toggle_panels");
    open_menu(&mut h, "Window");
    assert_eq!(hide_ui_check(&h), Some(Toggled::True), "the check follows the shell's hidden panels");

    let before = menus::checked(h.state(), "ui.view.history");
    // L-155b: a panel that opens in a flyout is checked while its flyout is open, a docked one while it is open
    let ui = &h.state().ui;
    let shown = if ui.dock.workspace().layout().opens_in_flyout(&Panel::History) { ui.flyout == Some(Panel::History) } else { ui.dock.is_open(Panel::History) };
    assert_eq!(before, Some(shown), "the check reads whether History shows");
    invoke(&mut h, "ui.view.history");
    assert_eq!(menus::checked(h.state(), "ui.view.history"), before.map(|open| !open), "a view's check follows the dock");
}

#[test]
fn escape_peels_one_layer_at_a_time() {
    let mut h = sample();
    texturecraft_engine::execute(&mut h.state_mut().session, "layer.add.paint", &serde_json::Value::Null).unwrap();
    h.state_mut().ui.layout = ViewLayout::Only3D;
    h.run_steps(SETTLE_FRAMES);
    let center = h.state().viewport_rect.center();
    h.drag_at(center);
    h.run_steps(FRAMES_PER_DRAG_EVENT);
    h.hover_at(center + egui::vec2(20.0, 0.0));
    h.run_steps(FRAMES_PER_DRAG_EVENT);
    assert!(h.state().session.stroke_active());
    h.state_mut().picking_symmetry_plane = true;

    h.key_press(egui::Key::Escape);
    h.run_steps(SETTLE_FRAMES);

    // L-155c: a held press cancels first, in the framework's press-cancel order (production ended the pick first)
    assert!(!h.state().session.stroke_active(), "the first Escape cancels the stroke");
    assert!(h.state().picking_symmetry_plane, "and leaves the pick armed");

    h.key_press(egui::Key::Escape);
    h.run_steps(SETTLE_FRAMES);

    assert!(!h.state().picking_symmetry_plane, "the second Escape ends the pick");
    h.drop_at(center + egui::vec2(30.0, 0.0));
    h.run_steps(SETTLE_FRAMES);
}
