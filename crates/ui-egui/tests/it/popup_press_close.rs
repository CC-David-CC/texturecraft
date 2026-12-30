//! A press outside the brush presets closes them when it turns into a drag (a paint stroke on the model), as a click does, in the default layout and in a rearranged one restored after a restart; an Alt+drag orbits and keeps them open

use eframe::App as _;
use egui::accesskit::Role;
use egui::{Event, Modifiers, PointerButton, Pos2, Vec2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::docking::Dock;

use crate::{BAKE_RESOLUTION, DRAG_STEP_FRAMES, PROPERTIES_WINDOW, SETTLE_FRAMES, STARTUP_FRAMES, TEXTURE_RESOLUTION};

use crate::memory_storage::MemoryStorage;

/// Moves of a drag on the model, each a few points, so it is a drag well before its release
const DRAG_MOVES: usize = 6;

/// A short stroke on the model
const STROKE: Vec2 = vec2(-60.0, 40.0);

/// The button that opens the brush presets: its name and role
const PRESETS: &str = "Brush presets";

/// The app started on `storage` (its saved arrangement, if any) with the paint tool's Properties showing
fn app(storage: &MemoryStorage) -> Harness<'static, TextureCraftApp> {
    let session = texturecraft_engine::sample_session(TEXTURE_RESOLUTION, BAKE_RESOLUTION).unwrap();

    // The view has no accessible name of its own; these tests drive it by position
    let builder = Harness::builder().with_size(PROPERTIES_WINDOW).with_accessibility_check(false);
    let mut harness = builder.with_context_setup(texturecraft_ui_egui::framework::install_headless).build_eframe(|context| {
        let mut creation = eframe::CreationContext::_new_kittest(context.egui_ctx.clone());
        creation.storage = Some(storage);
        TextureCraftApp::new(&creation, session)
    });

    // The labels below are English; a first run would speak the system's language
    harness.state_mut().ui.prefs.language = "en".into();
    harness.run_steps(STARTUP_FRAMES);
    harness
}

/// Properties swapped with Assets (now left of the view), saved and the app started again from that save
fn restarted_rearranged() -> Harness<'static, TextureCraftApp> {
    let mut storage = MemoryStorage::default();
    let mut first = app(&storage);
    let saved = serde_json::to_string(&first.state().ui.dock).unwrap();
    let swapped = saved.replace("\"Assets\"", "\"Swap\"").replace("\"Properties\"", "\"Assets\"").replace("\"Swap\"", "\"Properties\"");
    first.state_mut().ui.dock = Dock::from_value(serde_json::from_str(&swapped).unwrap());
    first.run_steps(STARTUP_FRAMES);
    first.state_mut().save(&mut storage);
    let expected_layout = first.state().ui.dock.clone();
    drop(first);

    let restarted = app(&storage);
    assert_eq!(restarted.state().ui.dock, expected_layout, "the rearranged layout comes back");
    restarted
}

fn press(harness: &mut Harness<'_, TextureCraftApp>, at: Pos2, pressed: bool, modifiers: Modifiers) {
    harness.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers });
    harness.run_steps(DRAG_STEP_FRAMES);
}

/// A primary press at `from` dragged by `by` in small moves, then released
fn drag(harness: &mut Harness<'_, TextureCraftApp>, from: Pos2, by: Vec2, modifiers: Modifiers) {
    harness.event(Event::ModifiersChanged(modifiers));
    harness.hover_at(from);
    harness.run_steps(1);
    press(harness, from, true, modifiers);
    for step in 1..=DRAG_MOVES {
        harness.hover_at(from + by * (step as f32 / DRAG_MOVES as f32));
        harness.run_steps(1);
    }
    press(harness, from + by, false, modifiers);
    harness.event(Event::ModifiersChanged(Modifiers::NONE));
    harness.run_steps(SETTLE_FRAMES);
}

/// A plain press and release at `at`
fn click(harness: &mut Harness<'_, TextureCraftApp>, at: Pos2) {
    harness.hover_at(at);
    harness.run_steps(1);
    press(harness, at, true, Modifiers::NONE);
    press(harness, at, false, Modifiers::NONE);
    harness.run_steps(SETTLE_FRAMES);
}

/// A stroke on the model, clear of the panels and the popups that open beside them
fn stroke_on_model(harness: &mut Harness<'_, TextureCraftApp>, modifiers: Modifiers) {
    let view = harness.state().viewport_rect;
    drag(harness, view.center(), STROKE, modifiers);
}

/// Whether the brush presets are open, as their opener reports it: the `expanded` state of its access node
fn presets_open(harness: &Harness<'_, TextureCraftApp>) -> bool {
    harness.get_by_role_and_label(Role::Button, PRESETS).accesskit_node().data().is_expanded() == Some(true)
}

/// Opens the brush presets from the ≡ on the paint tool's Brush caption
fn open_brush_presets(harness: &mut Harness<'_, TextureCraftApp>) {
    let menu = harness.get_by_role_and_label(Role::Button, PRESETS).rect();
    click(harness, menu.center());
    assert!(presets_open(harness), "the ≡ opens the brush presets");
}

#[test]
fn brush_presets_open_above_the_button_with_flat_groups_and_a_scrolling_save_row() {
    let mut harness = app(&MemoryStorage::default());
    harness.state_mut().session.brush_presets = Default::default();
    harness.set_size(vec2(1600.0, 1100.0));
    harness.run_steps(SETTLE_FRAMES);
    open_brush_presets(&mut harness);

    let button = harness.get_by_role_and_label(Role::Button, PRESETS).rect();
    let list = harness.get_by_role_and_label(Role::List, PRESETS).rect();
    assert!(list.bottom() <= button.top(), "the presets open over Layers when there is room above the button");
    let title = harness.get_by_role_and_label(Role::Heading, "Basic").rect();
    let first = harness.get_by_label("Basic hard").rect();
    assert!(title.bottom() <= first.top(), "the category heads its presets");
    let save_button = |h: &Harness<'_, TextureCraftApp>| h.get_by_role_and_label(Role::Button, "Save current brush").rect();
    assert!(save_button(&harness).top() >= list.bottom(), "the save form follows the presets below the visible rows");

    harness.hover_at(first.center());
    harness.event(Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, -list.height()),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: Modifiers::NONE,
    });
    harness.run_steps(SETTLE_FRAMES);

    let save = save_button(&harness);
    assert!(list.contains_rect(save), "the save action {save:?} scrolls into view inside the list {list:?}");

    // Saving through the scrolled row must update the list and clear the name
    let name = "My test brush";
    harness.get_by_role_and_label(Role::TextInput, "Brush name").click();
    harness.run_steps(SETTLE_FRAMES);
    harness.event(Event::Text(name.into()));
    harness.run_steps(SETTLE_FRAMES);
    harness.get_by_role_and_label(Role::Button, "Save current brush").click();
    harness.run_steps(SETTLE_FRAMES);

    assert!(harness.state().session.brush_presets.find(name).is_some());
    assert!(harness.query_by_label(name).is_some());
    assert!(harness.get_by_role_and_label(Role::Button, "Save current brush").accesskit_node().is_disabled());
}

#[test]
fn a_stroke_on_the_model_closes_the_brush_presets_in_the_default_and_a_restored_rearranged_layout() {
    let check_stroke = |mut harness: Harness<'_, TextureCraftApp>, layout: &str| {
        open_brush_presets(&mut harness);
        let history = harness.state().session.history_labels().len();

        stroke_on_model(&mut harness, Modifiers::NONE);

        assert!(!presets_open(&harness), "{layout}: the stroke closes the popup");
        assert!(harness.state().session.history_labels().len() > history, "{layout}: the stroke still paints");
    };

    check_stroke(app(&MemoryStorage::default()), "default");
    check_stroke(restarted_rearranged(), "restored rearranged");
}

#[test]
fn an_alt_orbit_keeps_the_brush_presets_open() {
    let mut harness = app(&MemoryStorage::default());
    open_brush_presets(&mut harness);

    stroke_on_model(&mut harness, Modifiers::ALT);

    assert!(presets_open(&harness), "an Alt+drag orbits the camera and keeps the popup, like the colour picker");
}
