//! The on-screen orbit, pan and zoom buttons move the views with a primary-button drag.
//! A pen tip reaches egui as the same pointer events a mouse sends, so these drags stand for a pen drag too.

use egui::{Event, Modifiers, PointerButton, Pos2, Rect, Role, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::nav_buttons::NavView;
use texturecraft_ui_egui::state::{UiState, ViewLayout};
use texturecraft_ui_egui::ui_state_store::UiStateStore;
use texturecraft_ui_egui::zoom_axis::ZoomAxis;

mod memory_storage;

use memory_storage::MemoryStorage;

const WINDOW: egui::Vec2 = vec2(1280.0, 800.0);

/// The app showing only one view, so that the view fills the viewport rect the 3D view reports
fn app(layout: ViewLayout) -> (Harness<'static, TextureCraftApp>, Rect) {
    let session = texturecraft_engine::sample_session(256, 64).unwrap();
    let mut harness = Harness::builder()
        .with_size(WINDOW)
        .with_pixels_per_point(1.0)
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    // The buttons are found by their English names, whatever the OS language is
    harness.state_mut().ui.prefs.language = "en".into();
    harness.state_mut().session.tool.tool = texturecraft_engine::Tool::Paint;
    harness.state_mut().ui.layout = ViewLayout::Only3D;
    harness.run_steps(4);
    let view = harness.state().viewport_rect;
    harness.state_mut().ui.layout = layout;
    harness.run_steps(4);
    (harness, view)
}

/// Press at `from` with the primary button, move to `to` in steps and release
fn drag(harness: &mut Harness<'_, TextureCraftApp>, from: Pos2, to: Pos2) {
    harness.hover_at(from);
    harness.run_steps(2);
    harness.event(Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    harness.run_steps(2);
    for step in 1..=4 {
        harness.hover_at(from + (to - from) * (step as f32 / 4.0));
        harness.run_steps(1);
    }
    harness.event(Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    harness.run_steps(3);
}

/// The rects of the shown navigation buttons whose name starts with `word`, as "Orbit", "Pan" or "Zoom"
fn buttons(harness: &Harness<'_, TextureCraftApp>, word: &str) -> Vec<Rect> {
    let prefix = format!("{word}:");
    harness.query_all_by(|node| node.role() == Role::Button && node.label().is_some_and(|label| label.starts_with(&prefix))).map(|node| node.rect()).collect()
}

/// The rect of the one shown navigation button named after `word`
fn button(harness: &Harness<'_, TextureCraftApp>, word: &str) -> Rect {
    let found = buttons(harness, word);
    assert_eq!(found.len(), 1, "one {word} button: {found:?}");
    found[0]
}

/// Drag the button named after `word` by `by` from its centre
fn drag_button(harness: &mut Harness<'_, TextureCraftApp>, word: &str, by: egui::Vec2) {
    let from = button(harness, word).center();
    drag(harness, from, from + by);
}

#[test]
fn orbit_button_turns_the_camera_as_far_as_the_mouse_drag_does() {
    let (mut harness, _) = app(ViewLayout::Only3D);
    let start = harness.state().session.camera;
    drag_button(&mut harness, "Orbit", vec2(40.0, 0.0));
    let by_button = harness.state().session.camera.yaw - start.yaw;

    // A secondary-button drag on the button is not a navigation drag: it turns nothing, and the view's own
    // secondary-drag orbit does not see it because the press lands on the column
    let turned = harness.state().session.camera.yaw;
    let from = button(&harness, "Orbit").center();
    harness.hover_at(from);
    harness.run_steps(2);
    harness.event(Event::PointerButton { pos: from, button: PointerButton::Secondary, pressed: true, modifiers: Modifiers::NONE });
    harness.run_steps(2);
    for step in 1..=4 {
        harness.hover_at(from + vec2(40.0, 0.0) * (step as f32 / 4.0));
        harness.run_steps(1);
    }
    harness.event(Event::PointerButton { pos: from + vec2(40.0, 0.0), button: PointerButton::Secondary, pressed: false, modifiers: Modifiers::NONE });
    harness.run_steps(3);
    assert_eq!(harness.state().session.camera.yaw, turned, "a secondary drag on the button turns nothing");

    // The same drag with the right mouse button over the view
    let (mut reference, view) = app(ViewLayout::Only3D);
    let from = view.center();
    reference.hover_at(from);
    reference.run_steps(2);
    reference.event(Event::PointerButton { pos: from, button: PointerButton::Secondary, pressed: true, modifiers: Modifiers::NONE });
    reference.run_steps(2);
    for step in 1..=4 {
        reference.hover_at(from + vec2(40.0, 0.0) * (step as f32 / 4.0));
        reference.run_steps(1);
    }
    reference.event(Event::PointerButton { pos: from + vec2(40.0, 0.0), button: PointerButton::Secondary, pressed: false, modifiers: Modifiers::NONE });
    reference.run_steps(3);
    let by_mouse = reference.state().session.camera.yaw - start.yaw;

    assert!(by_button != 0.0 && (by_button - by_mouse).abs() < 1e-4, "button {by_button}, mouse {by_mouse}");
}

#[test]
fn the_2d_view_pans_and_zooms_with_its_buttons() {
    let (mut harness, _) = app(ViewLayout::Only2D);

    let (before, camera) = {
        let state = harness.state();
        (state.ui.uv_view, state.session.camera)
    };
    assert_eq!(before.rotation, 0.0, "the screen offsets below assume an unturned view");

    drag_button(&mut harness, "Pan", vec2(40.0, 20.0));
    let panned = harness.state().ui.uv_view;
    // The texture point shown at the view's centre before the drag, as an offset from that centre now
    let moved = [(before.center[0] - panned.center[0]) * panned.zoom, (before.center[1] - panned.center[1]) * panned.zoom];
    assert!(moved[0] > 0.0 && moved[1] > 0.0, "dragging right and down moves the texture right and down: {before:?} -> {panned:?}");
    assert_eq!(panned.zoom, before.zoom, "a pan keeps the zoom");

    drag_button(&mut harness, "Zoom", vec2(0.0, -30.0));
    let zoomed_in = harness.state().ui.uv_view;
    assert!(zoomed_in.zoom > panned.zoom, "dragging up zooms in");
    let kept = |a: [f64; 2], b: [f64; 2]| (a[0] - b[0]).abs() < 1e-6 && (a[1] - b[1]).abs() < 1e-6;
    assert!(kept(zoomed_in.center, panned.center), "about the view's centre: {panned:?} -> {zoomed_in:?}");

    drag_button(&mut harness, "Zoom", vec2(0.0, 60.0));
    let zoomed_out = harness.state().ui.uv_view;
    assert!(zoomed_out.zoom < zoomed_in.zoom, "dragging down zooms out");
    assert!(kept(zoomed_out.center, zoomed_in.center), "about the view's centre: {zoomed_in:?} -> {zoomed_out:?}");
    assert_eq!(harness.state().session.camera, camera, "the 3D camera stays");
}

#[test]
fn the_scene_zoom_button_follows_the_horizontal_axis() {
    let (mut harness, _) = app(ViewLayout::Only3D);
    harness.state_mut().ui.prefs.zoom_axis = ZoomAxis::Horizontal;
    let start = harness.state().session.camera.distance;

    drag_button(&mut harness, "Zoom", vec2(0.0, -40.0));
    let after_vertical_drag = harness.state().session.camera.distance;
    drag_button(&mut harness, "Zoom", vec2(40.0, 0.0));

    assert_eq!(after_vertical_drag, start, "a vertical drag does nothing on the horizontal axis");
    assert!(harness.state().session.camera.distance < start, "dragging right moves the camera closer");

    let tip = zoom_tip(&harness);
    assert!(tip.contains("right to zoom in"), "{tip}");
    harness.state_mut().ui.prefs.zoom_inverse = true;
    harness.run_steps(3);
    let inverted = zoom_tip(&harness);
    assert!(inverted.contains("left to zoom in"), "{inverted}");
}

#[test]
fn the_uv_zoom_button_follows_the_horizontal_axis() {
    let (mut harness, _) = app(ViewLayout::Only2D);
    harness.state_mut().ui.prefs.zoom_axis = ZoomAxis::Horizontal;
    let start = harness.state().ui.uv_view.zoom;

    drag_button(&mut harness, "Zoom", vec2(0.0, -40.0));
    let after_vertical_drag = harness.state().ui.uv_view.zoom;
    drag_button(&mut harness, "Zoom", vec2(40.0, 0.0));

    assert_eq!(after_vertical_drag, start, "a vertical drag does nothing on the horizontal axis");
    assert!(harness.state().ui.uv_view.zoom > start, "dragging right zooms in");
    let tip = zoom_tip(&harness);
    assert!(tip.contains("right to zoom in"), "{tip}");
}

/// The tooltip text the Zoom button is named by
fn zoom_tip(harness: &Harness<'_, TextureCraftApp>) -> String {
    harness
        .query_all_by(|node| node.role() == Role::Button && node.label().is_some_and(|label| label.starts_with("Zoom:")))
        .filter_map(|node| node.accesskit_node().label().map(|label| label.to_string()))
        .next()
        .unwrap_or_default()
}

#[test]
fn buttons_stay_clear_of_the_pickers_the_gizmo_and_the_split_divider_at_1280_by_800() {
    let (harness, _) = app(ViewLayout::Split);
    let view = harness.state().viewport_rect;
    let window = Rect::from_min_size(Pos2::ZERO, WINDOW);
    let divider = harness
        .query_all_by(|node| node.role() == Role::Splitter)
        .map(|node| node.rect())
        .find(|rect| rect.x_range().contains(view.right()) && rect.y_range().intersects(view.y_range()))
        .expect("the divider between the 3D and 2D views");
    assert!(harness.query_all_by(|node| node.role() == Role::ComboBox).count() > 0, "the view header's selects are shown");

    let shown: Vec<Rect> = ["Orbit", "Pan", "Zoom"].iter().flat_map(|word| buttons(&harness, word)).collect();
    let in_3d = shown.iter().filter(|at| view.contains_rect(**at)).count();
    let in_2d = shown.iter().filter(|at| at.left() >= divider.right() && window.contains_rect(**at)).count();
    assert_eq!((in_3d, in_2d), (NavView::Scene.buttons().len(), NavView::Uv.buttons().len()), "each view holds its buttons: {shown:?}");

    // The pickers, the axis gizmo, the set label and every other drawn node lie clear of a button, or hold it (its
    // column, the pane); a node with no bounds (a live region) draws nothing
    let overlaps = |a: Rect, b: Rect| a.intersect(b).is_positive();
    let nodes: Vec<(Role, Option<String>, Rect)> = harness
        .query_all_by(|_| true)
        .filter_map(|node| {
            let bounds = node.accesskit_node().bounding_box()?;
            let rect = Rect::from_min_max(Pos2::new(bounds.x0 as f32, bounds.y0 as f32), Pos2::new(bounds.x1 as f32, bounds.y1 as f32));
            Some((node.accesskit_node().role(), node.accesskit_node().label().map(|label| label.to_string()), rect))
        })
        .collect();
    for at in &shown {
        assert!(!overlaps(*at, divider), "{at:?} stays off the divider {divider:?}");
        for (role, label, rect) in &nodes {
            if rect == at || !overlaps(*at, *rect) {
                continue;
            }
            assert!(rect.contains_rect(*at), "a button at {at:?} overlaps {role:?} {label:?} at {rect:?}");
        }
    }
}

#[test]
fn the_view_menu_item_hides_the_buttons_and_the_choice_is_saved() {
    let (mut harness, _) = app(ViewLayout::Only3D);
    assert!(harness.state().ui.nav_buttons, "shown by default");
    let orbit = button(&harness, "Orbit").center();
    let context = harness.ctx.clone();
    texturecraft_ui_egui::menus::invoke(harness.state_mut(), &context, "ui.navButtons");
    harness.run_steps(3);
    assert!(!harness.state().ui.nav_buttons);
    assert!(buttons(&harness, "Orbit").is_empty(), "the buttons are gone");

    // A drag where the orbit button was no longer turns the camera
    let camera = harness.state().session.camera;
    drag(&mut harness, orbit, orbit + vec2(40.0, 20.0));
    assert_eq!(harness.state().session.camera, camera, "the button is gone");

    // Saved with the other UI settings and read back; a state saved before the setting existed shows the buttons
    let mut storage = MemoryStorage::default();
    UiStateStore::default().save(&harness.state().ui, &mut storage);
    let restored = UiStateStore::default().load(Some(&storage)).expect("saved state loads");
    assert!(!restored.nav_buttons);

    let mut saved: serde_json::Value = serde_json::from_str(&storage.0["ui.json"]).unwrap();
    assert!(saved.as_object_mut().unwrap().remove("nav_buttons").is_some(), "the saved state names the setting");
    storage.0.insert("ui.json".to_owned(), saved.to_string());
    assert!(UiStateStore::default().load(Some(&storage)).expect("an older saved state loads").nav_buttons);
    assert!(UiState::default().nav_buttons);

    texturecraft_ui_egui::menus::invoke(harness.state_mut(), &context, "ui.navButtons");
    harness.run_steps(3);
    drag_button(&mut harness, "Orbit", vec2(40.0, 20.0));
    assert_ne!(harness.state().session.camera, camera, "shown again");
}
