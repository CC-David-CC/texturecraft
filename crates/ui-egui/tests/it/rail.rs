//! The rail panels live in the dock's iconic end column: Window ▸ Views and a command open them in its flyout, and the
//! flyout leaves a stroke, a path and Escape to the canvas

use egui::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::docking::Panel;
use texturecraft_ui_egui::state::ViewLayout;

use crate::{BAKE_RESOLUTION, SETTLE_FRAMES, STARTUP_FRAMES, TEXTURE_RESOLUTION, click_at};

const WINDOW_SIZE: egui::Vec2 = egui::vec2(1600.0, 960.0);

/// Frames between a drag's events: the press must land before the moves, and each move be seen
const FRAMES_PER_DRAG_EVENT: usize = 2;

fn app() -> Harness<'static, TextureCraftApp> {
    let session = texturecraft_engine::sample_session(TEXTURE_RESOLUTION, BAKE_RESOLUTION).unwrap();
    let mut harness = Harness::builder()
        .with_size(WINDOW_SIZE)
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));

    // The labels below are English; a first run would speak the system's language
    harness.state_mut().ui.prefs.language = "en".into();
    harness.run_steps(STARTUP_FRAMES);

    harness
}

/// The icon of the panel named `name` in the dock's iconic end column, if the column shows one
pub(super) fn rail_icon<'h>(harness: &'h Harness<'_, TextureCraftApp>, name: &str) -> Option<egui_kittest::Node<'h>> {
    // An icon cell is a button named for its panel; the start column's tool rail names its buttons for tools
    let is_panel = |label: &str| label == name || label.starts_with(&format!("{name} ("));
    // PLAN: the framework gives the iconic column no name in the access tree, so the end column is told by its side of the canvas
    let canvas_middle = harness.state().viewport_rect.center().x;
    harness.get_all_by_role(Role::Button).find(|button| {
        let node = button.accesskit_node();
        let in_group = node.parent().is_some_and(|parent| parent.role() == Role::Group);
        in_group && button.rect().min.x > canvas_middle && node.label().is_some_and(|label| is_panel(&label))
    })
}

/// Clicks the centre of the panel's icon in the iconic end column
pub(super) fn click_rail(harness: &mut Harness<'_, TextureCraftApp>, name: &str) {
    let at = rail_icon(harness, name).expect("the panel's icon in the iconic column").rect().center();
    click_at(harness, at);
}

/// Whether the flyout shows the panel named `name`: its group, a tab panel named for it, is in the accessibility tree.
/// The rail panels live only in the iconic column, so their group shows nowhere else.
fn flyout_shows(harness: &Harness<'_, TextureCraftApp>, panel: Panel) -> bool {
    let name = panel.name();
    harness.query_all(egui_kittest::kittest::by().role(Role::TabPanel)).any(|group| group.accesskit_node().label().as_deref() == Some(name))
}

#[test]
fn window_views_open_the_rail_panels_popup() {
    let mut harness = app();
    let layout = harness.state().ui.dock.workspace().layout().clone();

    let ctx = harness.ctx.clone();
    texturecraft_ui_egui::menus::invoke(harness.state_mut(), &ctx, "ui.view.shader");
    harness.run_steps(SETTLE_FRAMES);

    assert_eq!(harness.state().ui.flyout, Some(Panel::Shader), "Shader Settings opens in the flyout");
    assert!(flyout_shows(&harness, Panel::Shader));
    assert_eq!(harness.state().ui.dock.workspace().layout(), &layout, "opening the flyout leaves the dock as it was");

    texturecraft_ui_egui::menus::invoke(harness.state_mut(), &ctx, "ui.view.shader");
    harness.run_steps(SETTLE_FRAMES);

    assert_eq!(harness.state().ui.flyout, None, "a second invoke closes it");
    assert!(!flyout_shows(&harness, Panel::Shader));
    assert_eq!(harness.state().ui.dock.workspace().layout(), &layout);
}

#[test]
fn opening_a_rail_popup_during_a_stroke_still_finishes_the_stroke() {
    let mut harness = app();
    texturecraft_engine::execute(&mut harness.state_mut().session, "layer.add.paint", &serde_json::Value::Null).unwrap();
    harness.state_mut().ui.layout = ViewLayout::Only3D;
    harness.run_steps(SETTLE_FRAMES);
    let center = harness.state().viewport_rect.center();
    let history = harness.state().session.history_labels().len();
    harness.drag_at(center);
    harness.run_steps(FRAMES_PER_DRAG_EVENT);
    harness.hover_at(center + egui::vec2(20.0, 0.0));
    harness.run_steps(FRAMES_PER_DRAG_EVENT);
    assert!(harness.state().session.stroke_active());

    let context = harness.ctx.clone();
    texturecraft_ui_egui::menus::invoke(harness.state_mut(), &context, "ui.view.log");
    harness.run_steps(SETTLE_FRAMES);
    harness.drop_at(center + egui::vec2(30.0, 0.0));
    harness.run_steps(SETTLE_FRAMES);

    assert!(flyout_shows(&harness, Panel::Log), "the command opened the Log's flyout");
    assert!(!harness.state().session.stroke_active());
    assert_eq!(harness.state().session.history_labels().len(), history + 1, "the stroke committed on release");
}

/// Whether the shell hides the editor's chrome (Tab)
fn chrome_hidden(harness: &Harness<'_, TextureCraftApp>) -> bool {
    craft::ui::shell::chrome_state(&harness.ctx, egui::ViewportId::ROOT).chrome_hidden
}

#[test]
fn escape_cancels_a_stroke_with_a_hidden_rail_popup() {
    let mut harness = app();
    texturecraft_engine::execute(&mut harness.state_mut().session, "layer.add.paint", &serde_json::Value::Null).unwrap();
    harness.state_mut().ui.layout = ViewLayout::Only3D;
    harness.run_steps(SETTLE_FRAMES);
    click_rail(&mut harness, "Log");
    assert_eq!(harness.state().ui.flyout, Some(Panel::Log));
    harness.key_press(egui::Key::Tab);
    harness.run_steps(SETTLE_FRAMES);
    assert!(chrome_hidden(&harness));
    assert!(!flyout_shows(&harness, Panel::Log), "the flyout hides with the chrome");
    let center = harness.state().viewport_rect.center();
    let history = harness.state().session.history_labels();
    harness.drag_at(center);
    harness.run_steps(FRAMES_PER_DRAG_EVENT);
    harness.hover_at(center + egui::vec2(20.0, 0.0));
    harness.run_steps(FRAMES_PER_DRAG_EVENT);
    assert!(harness.state().session.stroke_active());

    harness.key_press(egui::Key::Escape);
    harness.run_steps(SETTLE_FRAMES);

    assert!(!harness.state().session.stroke_active(), "one Escape cancels the stroke despite the hidden flyout");
    harness.drop_at(center + egui::vec2(30.0, 0.0));
    harness.run_steps(SETTLE_FRAMES);
    assert_eq!(harness.state().session.history_labels(), history, "the canceled stroke must not be committed on release");
}

#[test]
fn escape_cancels_a_path_with_a_hidden_rail_popup() {
    for stored_path in [false, true] {
        let mut harness = app();
        texturecraft_engine::execute(&mut harness.state_mut().session, "layer.add.paint", &serde_json::Value::Null).unwrap();
        let path = texturecraft_engine::execute(
            &mut harness.state_mut().session,
            "tool.path",
            &serde_json::json!({"uvPoints": [[0.2, 0.5], [0.8, 0.5]], "commit": stored_path}),
        )
        .unwrap();
        if stored_path {
            texturecraft_engine::execute(
                &mut harness.state_mut().session,
                "path.edit",
                &serde_json::json!({"effect": path["committed"]["effect"], "index": 0}),
            )
            .unwrap();
        }
        harness.run_steps(SETTLE_FRAMES);
        click_rail(&mut harness, "Log");
        harness.key_press(egui::Key::Tab);
        harness.run_steps(SETTLE_FRAMES);
        assert!(chrome_hidden(&harness));
        assert!(!flyout_shows(&harness, Panel::Log), "the flyout hides with the chrome");
        assert_eq!(harness.state().session.tool.path.points.len(), 2);

        // Drafts and committed paths both have a live preview target while edited
        let (effect, index) = harness.state().session.tool.path.editing.unwrap();
        let history = harness.state().session.history_labels();

        harness.key_press(egui::Key::Escape);
        harness.run_steps(SETTLE_FRAMES);

        assert!(harness.state().session.tool.path.points.is_empty(), "one Escape clears the path despite the hidden flyout");
        assert!(harness.state().session.tool.path.editing.is_none());
        assert_eq!(harness.state().session.history_labels(), history);
        assert_eq!(
            harness.state().session.paths(effect).and_then(|paths| paths.get(index)).is_some(),
            stored_path,
            "Escape removes a draft but keeps a committed path"
        );

        harness.key_press(egui::Key::Tab);
        harness.run_steps(SETTLE_FRAMES);

        assert_eq!(harness.state().ui.flyout, Some(Panel::Log), "the host holds the flyout while the chrome is hidden");
        assert!(flyout_shows(&harness, Panel::Log), "showing the chrome again restores the held flyout");
    }
}
