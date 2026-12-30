//! Settings > Camera options > Zoom axis picks the drag direction that zooms the 3D view: up and
//! down by default, left and right when it is Horizontal.

use egui::os::OperatingSystem;
use egui::{Event, Modifiers, PointerButton, Pos2, Vec2, vec2};
use egui_kittest::Harness;
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::state::ViewLayout;
use texturecraft_ui_egui::zoom_axis::ZoomAxis;

/// The app showing only the 3D view, and a point on it clear of the corner buttons
fn harness(os: OperatingSystem) -> (Harness<'static, TextureCraftApp>, Pos2) {
    let session = texturecraft_engine::sample_session(256, 64).unwrap();
    let mut harness = Harness::builder()
        .with_size(vec2(1280.0, 800.0))
        .with_pixels_per_point(1.0)
        .with_os(os)
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    harness.state_mut().ui.layout = ViewLayout::Only3D;
    harness.run_steps(4);

    let start = harness.state().viewport_rect.center() + vec2(40.0, 60.0);
    (harness, start)
}

fn distance_after_zoom_drag(harness: &mut Harness<'_, TextureCraftApp>, start: Pos2, delta: Vec2, button: PointerButton, modifiers: Modifiers) -> f32 {
    harness.event(Event::ModifiersChanged(modifiers));
    harness.hover_at(start);
    harness.run_steps(2);

    harness.event(Event::PointerButton { pos: start, button, pressed: true, modifiers });
    harness.run_steps(2);
    for step in 1..=4 {
        harness.hover_at(start + delta * (step as f32 / 4.0));
        harness.run_steps(1);
    }
    harness.event(Event::PointerButton { pos: start + delta, button, pressed: false, modifiers });
    harness.event(Event::ModifiersChanged(Modifiers::NONE));
    harness.run_steps(3);

    harness.state().session.camera.distance
}

fn check_zoom_axes(os: OperatingSystem, button: PointerButton, modifiers: Modifiers) {
    let (mut harness, start) = harness(os);
    let camera_before_drag = harness.state().session.camera;
    assert_eq!(harness.state().ui.prefs.zoom_axis, ZoomAxis::Vertical, "vertical is the default");

    let after_sideways = distance_after_zoom_drag(&mut harness, start, vec2(120.0, 0.0), button, modifiers);
    let after_up = distance_after_zoom_drag(&mut harness, start, vec2(0.0, -120.0), button, modifiers);

    assert_eq!(after_sideways, camera_before_drag.distance, "a sideways drag leaves a vertical zoom alone");
    assert!(after_up < camera_before_drag.distance, "up zooms in");

    harness.state_mut().session.camera = camera_before_drag;
    harness.state_mut().ui.prefs.zoom_axis = ZoomAxis::Horizontal;

    let after_vertical = distance_after_zoom_drag(&mut harness, start, vec2(0.0, -120.0), button, modifiers);
    let after_right = distance_after_zoom_drag(&mut harness, start, vec2(120.0, 0.0), button, modifiers);
    let after_left = distance_after_zoom_drag(&mut harness, start, vec2(-240.0, 0.0), button, modifiers);

    assert_eq!(after_vertical, camera_before_drag.distance, "an up and down drag leaves a horizontal zoom alone");
    assert!(after_right < camera_before_drag.distance, "right zooms in");
    assert!(after_left > after_right, "left zooms out");
}

#[test]
fn alt_right_drag_in_the_3d_view_follows_the_zoom_axis() {
    check_zoom_axes(OperatingSystem::Nix, PointerButton::Secondary, Modifiers::ALT);
}

#[test]
fn mac_middle_drag_in_the_3d_view_follows_the_zoom_axis() {
    check_zoom_axes(OperatingSystem::Mac, PointerButton::Middle, Modifiers::NONE);
}
