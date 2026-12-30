//! The shelf greys tools that can't act on the selection; the top bar and Properties follow it

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::{Value, json};
use texturecraft_engine::{Session, StackTarget, Tool, execute};
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::state::Mode;

use super::notices;

fn add_layer(session: &mut Session, command: &str) -> u64 {
    execute(session, command, &json!({})).unwrap()["layer"].as_u64().unwrap()
}

fn select(session: &mut Session, layer: u64, target: Value) {
    execute(session, "layer.select", &json!({"layer": layer, "target": target})).unwrap();
}

fn select_nothing(session: &mut Session) {
    let set = session.ts();
    session.selected.remove(&set);
    session.target = StackTarget::Content;
}

fn app_harness() -> Harness<'static, TextureCraftApp> {
    let session = texturecraft_engine::sample_session(256, 64).unwrap();
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 960.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|context| TextureCraftApp::new(context, session));
    harness.run_steps(4);
    harness
}

/// Selects a new fill layer's content with `tool` equipped
fn select_fill_content(harness: &mut Harness<'_, TextureCraftApp>, tool: Tool) {
    let session = &mut harness.state_mut().session;
    let fill = add_layer(session, "layer.add.fill");
    select(session, fill, json!("content"));
    session.tool.tool = tool;
    harness.run_steps(4);
}

/// The shelf's button for a tool, named by its command; the top bar names the equipped tool's section the same way
fn shelf_button<'h>(harness: &'h Harness<'_, TextureCraftApp>, label: &'h str) -> egui_kittest::Node<'h> {
    harness.get_by_label("Tool shelf").get_by_label(label)
}

/// Whether the shelf shows a button for the tool (it shows none where it has no tools)
fn shelf_shows(harness: &Harness<'_, TextureCraftApp>, label: &str) -> bool {
    harness.query_by_label("Tool shelf").is_some_and(|shelf| shelf.query_by_label(label).is_some())
}

fn shelf_button_disabled(harness: &Harness<'_, TextureCraftApp>, label: &str) -> bool {
    shelf_button(harness, label).accesskit_node().is_disabled()
}

fn shelf_button_selected(harness: &Harness<'_, TextureCraftApp>, label: &str) -> bool {
    shelf_button(harness, label).accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
}

fn shows_text(harness: &Harness<'_, TextureCraftApp>, text: &str) -> bool {
    // A cached paint chunk (egui's `Shape::PaintChunk`) or a `Shape::Vec` holds its text inside it.
    fn has(shape: &egui::Shape, text: &str) -> bool {
        match shape {
            egui::Shape::Text(found) => found.galley.text() == text,
            egui::Shape::Vec(shapes) => shapes.iter().any(|s| has(s, text)),
            egui::Shape::PaintChunk(shapes) => shapes.iter().any(|clipped| has(&clipped.shape, text)),
            _ => false,
        }
    }
    harness.output().shapes.iter().any(|shape| has(&shape.shape, text))
}

#[test]
fn a_fill_layer_greys_the_paint_tools_and_shows_its_own_properties() {
    let mut harness = app_harness();
    let session = &mut harness.state_mut().session;
    let paint = add_layer(session, "layer.add.paint");
    select(session, paint, json!("content"));
    harness.run_steps(4);

    assert!(!shelf_button_disabled(&harness, "Paint"));
    assert!(shelf_button_selected(&harness, "Paint"));
    assert!(shows_text(&harness, "Size"), "the brush controls are in the top bar");

    select_fill_content(&mut harness, Tool::PolygonFill);

    assert!(shelf_button_disabled(&harness, "Paint"));
    assert!(shelf_button_disabled(&harness, "Polygon fill"));
    assert!(!shelf_button_selected(&harness, "Polygon fill"), "the equipped tool doesn't show as selected while greyed");
    assert!(!shelf_button_disabled(&harness, "Geometry mask"));
    // The Properties tab is named for what it shows; its painted title may be elided in a narrow column
    assert!(harness.query_all_by_label("Properties - Fill").next().is_some(), "a fill layer shows its fill whatever the tool");
    assert!(!shows_text(&harness, "Size"), "a tool that can't act leaves the top bar");
}

#[test]
fn shortcuts_skip_the_tools_the_shelf_greys() {
    let mut harness = app_harness();
    select_fill_content(&mut harness, Tool::Paint);

    harness.key_press(egui::Key::Num2);
    harness.run_steps(2);

    assert_eq!(harness.state().session.tool.tool, Tool::Paint, "Eraser can't act on a fill layer");

    harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Num6);
    harness.run_steps(2);
    assert_eq!(harness.state().session.tool.tool, Tool::Paint, "fixed-source cloning also requires a paintable target");

    harness.key_press(egui::Key::P);
    harness.run_steps(2);

    assert_eq!(harness.state().session.tool.tool, Tool::ColorPicker);
}

/// Drag with the left button across the middle of the 3D view, as a stroke would
fn drag_across_the_view(harness: &mut Harness<'_, TextureCraftApp>) {
    const STEPS: usize = 4;
    const STEP_POINTS: f32 = 15.0;

    let center = harness.state().viewport_rect.center();
    let modifiers = egui::Modifiers::NONE;
    harness.hover_at(center);
    harness.event(egui::Event::PointerButton { pos: center, button: egui::PointerButton::Primary, pressed: true, modifiers });
    harness.run_steps(2);

    for step in 1..=STEPS {
        harness.hover_at(center + egui::vec2(STEP_POINTS * step as f32, 0.0));
        harness.run_steps(1);
    }

    let end = center + egui::vec2(STEP_POINTS * STEPS as f32, 0.0);
    harness.event(egui::Event::PointerButton { pos: end, button: egui::PointerButton::Primary, pressed: false, modifiers });
    harness.run_steps(3);
}

#[test]
fn a_tool_that_cant_act_ignores_the_view() {
    let mut harness = app_harness();
    let session = &mut harness.state_mut().session;
    let paint = add_layer(session, "layer.add.paint");
    select(session, paint, json!("content"));
    harness.run_steps(4);

    let steps_before = harness.state().session.history_labels().len();
    drag_across_the_view(&mut harness);

    assert!(harness.state().session.history_labels().len() > steps_before, "the drag reaches the mesh and paints a paint layer");

    for tool in [Tool::Paint, Tool::PolygonFill, Tool::Path] {
        select_fill_content(&mut harness, tool);
        let steps_before = harness.state().session.history_labels().len();
        drag_across_the_view(&mut harness);

        let shown = notices(&harness);
        assert!(shown.is_empty(), "{tool:?} on a fill layer: no error toast, got {:?}", shown.first().map(|(text, _)| text));
        let state = harness.state();
        assert_eq!(state.session.history_labels().len(), steps_before, "{tool:?} on a fill layer changes nothing");
        assert!(state.session.tool.path.points.is_empty(), "{tool:?} places no path points");
    }
}

#[test]
fn bake_painting_turns_on_the_shelf_paint_tool() {
    let mut session = texturecraft_engine::sample_session(256, 64).unwrap();
    session.add_high_poly_bytes("High.obj", b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n".to_vec()).unwrap();
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 960.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|context| TextureCraftApp::new(context, session));
    harness.state_mut().ui.mode = Mode::Baking;
    harness.run_steps(4);
    assert!(shelf_button_disabled(&harness, "Paint"), "nothing is being painted yet");

    harness.state_mut().ui.bake_paint_brush.on = true;
    harness.run_steps(4);

    assert!(harness.state().ui.bake_paint_brush.on, "the high poly allows bake painting");
    assert!(!shelf_button_disabled(&harness, "Paint"), "Paint is the bake brush while it paints");
    assert!(shelf_button_disabled(&harness, "Eraser"));
    assert!(shelf_button_disabled(&harness, "Polygon fill"));
}

#[test]
fn nothing_selected_asks_for_a_layer() {
    let mut harness = app_harness();
    select_nothing(&mut harness.state_mut().session);
    harness.run_steps(4);

    assert!(shows_text(&harness, "Select a layer to paint on"));
    assert!(shelf_button_disabled(&harness, "Geometry mask"));
}

#[test]
fn baking_keeps_three_greyed_tools_and_rendering_none() {
    let mut harness = app_harness();
    harness.state_mut().ui.mode = Mode::Baking;
    harness.run_steps(4);

    for label in ["Paint", "Eraser", "Polygon fill"] {
        assert!(shelf_button_disabled(&harness, label), "{label}");
    }
    assert!(!shelf_shows(&harness, "Path"));

    harness.state_mut().ui.mode = Mode::Rendering;
    harness.run_steps(4);

    assert!(!shelf_shows(&harness, "Paint"));
}

#[test]
fn unavailable_effect_tools_hide_their_properties() {
    for path in [false, true] {
        let mut harness = app_harness();
        let session = &mut harness.state_mut().session;
        let mut layer = add_layer(session, "layer.add.paint");
        select(session, layer, json!("content"));
        let (effect, usable, blocked) = if path {
            let result = execute(session, "tool.path", &json!({"uvPoints": [[0.2, 0.5], [0.8, 0.5]], "commit": true})).unwrap();
            (result["committed"]["effect"].as_u64().unwrap(), Tool::Path, Tool::Paint)
        } else {
            // A paint sublayer in a fill layer takes brushes, but no paths
            let fill = add_layer(session, "layer.add.fill");
            let result = execute(session, "effect.add.paint", &json!({"layer": fill, "target": "content"})).unwrap();
            layer = fill;
            (result["effect"].as_u64().unwrap(), Tool::Paint, Tool::Path)
        };
        select(session, layer, json!(effect));
        session.tool.tool = usable;
        harness.run_steps(4);
        assert!(shows_text(&harness, "Size"));
        harness.state_mut().session.tool.tool = blocked;
        harness.run_steps(4);
        assert!(!shows_text(&harness, "Size"), "unavailable effect tools hide brush controls");
        if let Some(directory) = std::env::var_os("TC_UI_SNAPSHOTS") {
            let directory = std::path::PathBuf::from(directory);
            std::fs::create_dir_all(&directory).unwrap();
            let name = if path { "unavailable-path-effect.png" } else { "unavailable-fill-paint-effect.png" };
            harness.render().unwrap().save(directory.join(name)).unwrap();
        }
    }
}

#[test]
fn clone_and_smudge_are_offered_for_a_layer_mask() {
    let mut harness = app_harness();
    let session = &mut harness.state_mut().session;
    let paint = add_layer(session, "layer.add.paint");
    execute(session, "mask.add.black", &json!({"layer": paint})).unwrap();
    select(session, paint, json!("mask"));
    session.tool.tool = Tool::Smudge;
    harness.run_steps(4);

    assert!(!shelf_button_disabled(&harness, "Smudge"));
    // Clone's button is named by the command of its current source mode (relative by default)
    assert!(!shelf_button_disabled(&harness, "Clone with relative source"));
    assert!(shelf_button_selected(&harness, "Smudge"));
    assert!(shows_text(&harness, "Size"), "the brush controls stay in the top bar");
}
