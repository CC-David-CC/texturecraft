//! Properties overlays leave the view its camera, through real pointer input: with a list, the colour picker or the
//! symmetry settings open, the view still zooms on the wheel, pans on a middle drag and orbits on an Alt drag

use egui::accesskit::Role;
use egui::{Event, Modifiers, PointerButton, Pos2, Rect, Vec2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::{Value, json};
use texturecraft_engine::core::LayerId;
use texturecraft_engine::{Session, StackTarget, execute};
use texturecraft_ui_egui::TextureCraftApp;

use crate::fill_support::{click_node, fill_app};
use crate::filter_support::click_at;
use crate::{BAKE_RESOLUTION, DRAG_STEP_FRAMES, PROPERTIES_WINDOW, REDRAW_FRAMES, SETTLE_FRAMES, STARTUP_FRAMES, TEXTURE_RESOLUTION, WHEEL_NOTCH};

/// Moves of a drag in the view, each a few points, so it is a drag well before its release
const DRAG_MOVES: usize = 6;

/// A drag in the view: long enough to move the camera, short enough to stay in the view
const GESTURE: Vec2 = vec2(-60.0, 40.0);

/// Where in the view the gestures start, as a share of its width from its left edge
const GESTURE_SHARE: f32 = 0.3;

/// Frames for a scroll to a list to finish its animation
const SCROLL_FRAMES: usize = 30;

/// The Properties screen a `setup` leaves selected in the sample session
fn screen(setup: impl FnOnce(&mut Session)) -> Box<Harness<'static, TextureCraftApp>> {
    let mut session = texturecraft_engine::sample_session(TEXTURE_RESOLUTION, BAKE_RESOLUTION).unwrap();
    setup(&mut session);
    let mut harness = Harness::builder()
        .with_size(PROPERTIES_WINDOW)
        .with_accessibility_check(false)
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));

    // The labels below are English; a first run would speak the system's language
    harness.state_mut().ui.prefs.language = "en".into();
    harness.run_steps(STARTUP_FRAMES);
    Box::new(harness)
}

/// A new fill layer with a white mask, `command` adding an effect with `params` to its `target` stack, and that effect selected
fn with_effect(session: &mut Session, target: &str, command: &str, params: Value) {
    let layer = execute(session, "layer.add.fill", &json!({})).unwrap()["layer"].as_u64().unwrap();
    execute(session, "mask.add.white", &json!({"layer": layer})).unwrap();
    let mut params = params;
    params["layer"] = json!(layer);
    params["target"] = json!(target);
    let effect = execute(session, command, &params).unwrap()["effect"].as_u64().unwrap();
    execute(session, "layer.select", &json!({"layer": layer})).unwrap();
    session.target = StackTarget::Effect(LayerId(effect));
}

/// The lists right of the view (the docked panels), top to bottom, each as its rect and what it shows
fn lists(harness: &Harness<'_, TextureCraftApp>) -> Vec<(Rect, String)> {
    let view = harness.state().viewport_rect;
    let window = Rect::from_min_size(Pos2::ZERO, PROPERTIES_WINDOW);
    let mut lists: Vec<(Rect, String)> = harness
        .query_all_by_role(Role::ComboBox)
        .filter(|node| node.rect().left() >= view.right() && window.contains_rect(node.rect()))
        .map(|node| (node.rect(), format!("{:?} = {:?}", node.accesskit_node().label(), node.value())))
        .collect();
    lists.sort_by(|(a, _), (b, _)| a.top().total_cmp(&b.top()).then(a.left().total_cmp(&b.left())));
    lists
}

/// A `button` press at `from` dragged by `by` in small moves, then released, with `modifiers` held
fn drag(harness: &mut Harness<'_, TextureCraftApp>, from: Pos2, by: Vec2, button: PointerButton, modifiers: Modifiers) {
    harness.event(Event::ModifiersChanged(modifiers));
    harness.hover_at(from);
    harness.run_steps(1);
    harness.event(Event::PointerButton { pos: from, button, pressed: true, modifiers });
    harness.run_steps(DRAG_STEP_FRAMES);
    for step in 1..=DRAG_MOVES {
        harness.hover_at(from + by * (step as f32 / DRAG_MOVES as f32));
        harness.run_steps(1);
    }
    harness.event(Event::PointerButton { pos: from + by, button, pressed: false, modifiers });
    harness.event(Event::ModifiersChanged(Modifiers::NONE));
    harness.run_steps(SETTLE_FRAMES);
}

/// One wheel notch at `at`
fn wheel(harness: &mut Harness<'_, TextureCraftApp>, at: Pos2) {
    harness.hover_at(at);
    harness.event(Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, WHEEL_NOTCH),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: Modifiers::NONE,
    });
    harness.run_steps(REDRAW_FRAMES);
}

/// Whether one wheel notch at `at` zooms the camera
fn zooms(harness: &mut Harness<'_, TextureCraftApp>, at: Pos2) -> bool {
    let distance = harness.state().session.camera.distance;
    wheel(harness, at);
    harness.state().session.camera.distance != distance
}

/// Whether a middle drag from `from` pans the camera
fn pans(harness: &mut Harness<'_, TextureCraftApp>, from: Pos2) -> bool {
    let target = harness.state().session.camera.target;
    drag(harness, from, GESTURE, PointerButton::Middle, Modifiers::NONE);
    harness.state().session.camera.target != target
}

/// Whether an Alt drag from `from` orbits the camera
fn orbits(harness: &mut Harness<'_, TextureCraftApp>, from: Pos2) -> bool {
    let yaw = harness.state().session.camera.yaw;
    drag(harness, from, GESTURE, PointerButton::Primary, Modifiers::ALT);
    harness.state().session.camera.yaw != yaw
}

/// Where the gestures start in the view: clear of the lists, which open beside Properties
fn gesture_start(harness: &Harness<'_, TextureCraftApp>) -> Pos2 {
    let view = harness.state().viewport_rect;
    view.left_center() + vec2(view.width() * GESTURE_SHARE, 0.0)
}

/// Whether the list whose field is at `field` shows its open listbox
fn is_open(harness: &Harness<'_, TextureCraftApp>, field: Rect) -> bool {
    harness.query_all_by_role(Role::ComboBox).find(|node| node.rect() == field).and_then(|node| node.accesskit_node().data().is_expanded()) == Some(true)
}

/// Opens the list at `field` with a click unless it is open already; a gesture before may have closed it, and a
/// press outside closing a list is the framework's
fn reopen(harness: &mut Harness<'_, TextureCraftApp>, field: Rect) {
    if !is_open(harness, field) {
        click_at(harness, field.center());
        harness.run_steps(SETTLE_FRAMES);
    }
    assert!(is_open(harness, field), "a click on its field opens the list");
}

#[test]
fn an_open_properties_list_leaves_the_view_its_wheel_middle_drag_and_alt_orbit() {
    // A mask fill's settings hold lists (its projection among them)
    let mut harness = screen(|session| with_effect(session, "mask", "effect.add.fill", json!({})));
    let first = lists(&harness).first().map(|(rect, _)| *rect).expect("the mask fill's Properties show a list");
    if let Some(node) = harness.query_all_by_role(Role::ComboBox).find(|node| node.rect() == first) {
        node.scroll_to_me();
    }
    harness.run_steps(SCROLL_FRAMES);
    let field = lists(&harness).first().map(|(rect, _)| *rect).expect("the list after scrolling to it");
    let start = gesture_start(&harness);

    reopen(&mut harness, field);
    assert!(zooms(&mut harness, start), "the wheel over the view zooms while a Properties list is open");

    reopen(&mut harness, field);
    assert!(pans(&mut harness, start), "a middle drag in the view pans while a Properties list is open");

    reopen(&mut harness, field);
    assert!(orbits(&mut harness, start), "an Alt drag in the view orbits while a Properties list is open");
}

#[test]
fn the_colour_picker_window_and_the_symmetry_settings_leave_the_view_its_wheel_middle_drag_and_alt_orbit() {
    let (mut harness, _) = fill_app(json!({"color": [0.2, 0.2, 0.2]}), None, Some("Material"), PROPERTIES_WINDOW);
    // The colour bar's well opens its picker
    click_node(&mut harness, Role::ColorWell, "Base color");
    let start = gesture_start(&harness);
    // The open picker shows its hex field, as fill_material_rows reads it
    let picker_open = |harness: &Harness<'_, TextureCraftApp>| harness.query_by_role_and_label(Role::TextInput, "Hex color").is_some();
    assert!(picker_open(&harness), "the colour bar opens its picker");
    assert!(zooms(&mut harness, start), "the wheel over the view zooms with the picker open");
    assert!(pans(&mut harness, start), "a middle drag pans with the picker open");
    assert!(orbits(&mut harness, start), "an Alt drag orbits with the picker open");
    assert!(picker_open(&harness), "the picker stays open through the camera moves");

    let mut harness = screen(|_| {});

    // The open popover carries the button's name, so the button is found by its role. The Tools bar is too long for
    // this window: it scrolls, and shows a member past its edge once a scroll brings it in whole
    harness.get_by_role_and_label(Role::Button, "Symmetry settings").scroll_to_me();
    harness.run_steps(SCROLL_FRAMES);
    harness.get_by_role_and_label(Role::Button, "Symmetry settings").click();
    harness.run_steps(SETTLE_FRAMES);
    let settings_open = |harness: &Harness<'_, TextureCraftApp>| harness.query_by_label("Radial symmetry").is_some();
    assert!(settings_open(&harness), "the settings open");

    let start = gesture_start(&harness);
    assert!(zooms(&mut harness, start), "the wheel over the view zooms with the symmetry settings open");
    assert!(settings_open(&harness), "the wheel leaves the settings open");
    assert!(pans(&mut harness, start), "a middle drag pans with the symmetry settings open");
    assert!(orbits(&mut harness, start), "an Alt drag orbits with the symmetry settings open");
}
