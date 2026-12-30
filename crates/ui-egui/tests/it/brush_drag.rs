//! Ctrl+drag changes the brush instead of painting or orbiting, and Shift or Ctrl + wheel sizes it instead of zooming.

use egui::{Event, Key, Modifiers, PointerButton, Pos2, vec2};
use egui_kittest::Harness;
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::state::ViewLayout;

/// Drag with `button` from `from` by `by` in a few moves.
fn drag(h: &mut Harness<'_, TextureCraftApp>, button: PointerButton, from: Pos2, by: egui::Vec2, modifiers: Modifiers) {
    h.event(Event::ModifiersChanged(modifiers));
    h.hover_at(from);
    h.event(Event::PointerButton { pos: from, button, pressed: true, modifiers });
    h.run_steps(2);
    for k in 1..=4 {
        h.hover_at(from + by * (k as f32 / 4.0));
        h.run_steps(1);
    }
    h.event(Event::PointerButton { pos: from + by, button, pressed: false, modifiers });
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(3);
}

#[test]
fn ctrl_drag_changes_the_brush_instead_of_painting_or_orbiting() {
    let mut h = app(ViewLayout::Only3D);
    let c = h.state().viewport_rect.center();
    let (brush, yaw, history) = {
        let s = &h.state().session;
        (s.tool.brush.clone(), s.camera.yaw, s.history_labels().len())
    };

    // Right drag to the right and down: a bigger, harder brush; the camera stays
    drag(&mut h, PointerButton::Secondary, c, vec2(80.0, 40.0), Modifiers::COMMAND);
    let b = h.state().session.tool.brush.clone();
    assert!(b.size > brush.size && b.hardness > brush.hardness, "{} {} → {} {}", brush.size, brush.hardness, b.size, b.hardness);
    assert_eq!(h.state().session.camera.yaw, yaw, "no orbit");

    // Left drag to the left and up: less flow, a turned brush, and no stroke
    drag(&mut h, PointerButton::Primary, c, vec2(-80.0, -40.0), Modifiers::COMMAND);
    let b2 = h.state().session.tool.brush.clone();
    assert!(b2.flow < b.flow && b2.angle != b.angle, "{} {} → {} {}", b.flow, b.angle, b2.flow, b2.angle);
    assert_eq!(h.state().session.history_labels().len(), history, "nothing painted");

    // Escape during a resize puts the size and the hardness back
    h.event(Event::ModifiersChanged(Modifiers::COMMAND));
    h.hover_at(c);
    h.event(Event::PointerButton { pos: c, button: PointerButton::Secondary, pressed: true, modifiers: Modifiers::COMMAND });
    h.run_steps(2);
    for k in 1..=4 {
        h.hover_at(c + vec2(60.0, 30.0) * (k as f32 / 4.0));
        h.run_steps(1);
    }
    let during = h.state().session.tool.brush.clone();
    assert!(during.size > b2.size && during.hardness > b2.hardness, "the drag changes the brush as it goes");
    h.key_press(Key::Escape);
    h.run_steps(2);
    h.event(Event::PointerButton { pos: c + vec2(60.0, 30.0), button: PointerButton::Secondary, pressed: false, modifiers: Modifiers::COMMAND });
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(3);
    let back = h.state().session.tool.brush.clone();
    assert_eq!((back.size, back.hardness), (b2.size, b2.hardness), "Escape puts the brush back");

    // Without Ctrl, a right drag orbits again and the brush keeps its values
    drag(&mut h, PointerButton::Secondary, c, vec2(80.0, -40.0), Modifiers::NONE);
    assert_ne!(h.state().session.camera.yaw, yaw);
    assert_eq!(h.state().session.tool.brush, b2);
}

/// How many meshes the last frame painted centred within a point of `at`
fn meshes_centred_on(h: &Harness<'_, TextureCraftApp>, at: Pos2) -> usize {
    fn count(shape: &egui::Shape, at: Pos2, found: &mut usize) {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| count(shape, at, found)),
            egui::Shape::Mesh(mesh) if !mesh.vertices.is_empty() && mesh.calc_bounds().center().distance(at) <= 1.0 => *found += 1,
            _ => {}
        }
    }
    let mut found = 0;
    h.output().shapes.iter().for_each(|clipped| count(&clipped.shape, at, &mut found));
    found
}

#[test]
fn a_ctrl_right_drag_in_the_2d_view_previews_the_tip_at_the_press() {
    let mut h = app(ViewLayout::Only2D);
    let c = egui::pos2(800.0, 480.0);
    h.hover_at(c);
    h.run_steps(2);
    let before = meshes_centred_on(&h, c);

    h.event(Event::ModifiersChanged(Modifiers::COMMAND));
    h.event(Event::PointerButton { pos: c, button: PointerButton::Secondary, pressed: true, modifiers: Modifiers::COMMAND });
    h.run_steps(2);
    for k in 1..=4 {
        h.hover_at(c + vec2(60.0, 30.0) * (k as f32 / 4.0));
        h.run_steps(1);
    }
    let during = meshes_centred_on(&h, c);
    assert!(during > before, "the falloff preview stays centred on the press while the pointer moves away");

    h.event(Event::PointerButton { pos: c + vec2(60.0, 30.0), button: PointerButton::Secondary, pressed: false, modifiers: Modifiers::COMMAND });
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(3);
    assert!(meshes_centred_on(&h, c) < during, "the preview ends with the resize");
}

fn app(layout: ViewLayout) -> Harness<'static, TextureCraftApp> {
    let session = texturecraft_engine::sample_session(256, 64).unwrap();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1600.0, 960.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    h.state_mut().ui.layout = layout;
    h.run_steps(4);
    h
}

/// One wheel notch of `delta_y` points with `modifiers` held, as egui gets it from the system.
fn wheel(h: &mut Harness<'_, TextureCraftApp>, at: Pos2, delta_y: f32, modifiers: Modifiers) {
    h.event(Event::ModifiersChanged(modifiers));
    h.hover_at(at);
    h.event(Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, delta_y),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers,
    });
    h.run_steps(12);
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(2);
}

/// The 2D view's saved zoom, in fit units of its pane.
fn uv_zoom(h: &Harness<'_, TextureCraftApp>) -> f64 {
    h.state().ui.uv_view.zoom
}

#[test]
fn shift_wheel_changes_the_brush_size_in_the_3d_view_and_does_not_zoom() {
    let mut h = app(ViewLayout::Only3D);
    let c = h.state().viewport_rect.center();
    let (size, distance) = (h.state().session.tool.brush.size, h.state().session.camera.distance);
    wheel(&mut h, c, 20.0, Modifiers::SHIFT);
    let bigger = h.state().session.tool.brush.size;
    assert!(bigger > size, "{size} -> {bigger}");
    assert_eq!(h.state().session.camera.distance, distance, "no zoom");
    wheel(&mut h, c, -20.0, Modifiers::SHIFT);
    assert!(h.state().session.tool.brush.size < bigger);

    // Without Shift the wheel zooms and keeps the size
    let size = h.state().session.tool.brush.size;
    wheel(&mut h, c, 20.0, Modifiers::NONE);
    assert_eq!(h.state().session.tool.brush.size, size);
    assert_ne!(h.state().session.camera.distance, distance, "plain wheel zooms");
}

#[test]
fn shift_wheel_changes_the_brush_size_in_the_2d_view_and_does_not_zoom() {
    let mut h = app(ViewLayout::Only2D);
    let c = egui::pos2(800.0, 480.0);
    let (size, zoom) = (h.state().session.tool.brush.size, uv_zoom(&h));
    wheel(&mut h, c, 20.0, Modifiers::SHIFT);
    assert!(h.state().session.tool.brush.size > size);
    assert_eq!(uv_zoom(&h), zoom, "no zoom");
}

#[test]
fn shift_during_a_ctrl_right_drag_changes_size_and_hardness_in_fine_steps() {
    let mut h = app(ViewLayout::Only3D);
    let c = h.state().viewport_rect.center();
    let before = h.state().session.tool.brush.clone();
    let history = h.state().session.history_labels().len();

    // Compare Ctrl and Ctrl+Shift on the same right drag
    drag(&mut h, PointerButton::Secondary, c, vec2(20.0, 40.0), Modifiers::COMMAND);
    let coarse = h.state().session.tool.brush.clone();
    h.state_mut().session.tool.brush = before.clone();
    h.run_steps(2);
    drag(&mut h, PointerButton::Secondary, c, vec2(20.0, 40.0), Modifiers::COMMAND | Modifiers::SHIFT);
    let fine = h.state().session.tool.brush.clone();
    assert_eq!(h.state().session.history_labels().len(), history, "nothing painted");
    assert!(coarse.hardness > before.hardness && coarse.size > before.size, "the coarse drag changes both: {before:?} {coarse:?}");
    assert!(fine.hardness >= before.hardness && fine.hardness < coarse.hardness, "hardness {} {} {}", before.hardness, fine.hardness, coarse.hardness);
    assert!(fine.size >= before.size && fine.size < coarse.size, "size {} {} {}", before.size, fine.size, coarse.size);
}

#[test]
fn ctrl_wheel_sizes_the_brush_in_both_views_up_smaller_and_does_not_zoom() {
    for layout in [ViewLayout::Only3D, ViewLayout::Only2D] {
        let mut h = app(layout);
        let c = if layout == ViewLayout::Only3D { h.state().viewport_rect.center() } else { egui::pos2(800.0, 480.0) };
        let (size, distance, zoom) = (h.state().session.tool.brush.size, h.state().session.camera.distance, uv_zoom(&h));
        wheel(&mut h, c, 20.0, Modifiers::COMMAND);
        let smaller = h.state().session.tool.brush.size;
        assert!(smaller < size, "{layout:?}: wheel up makes it smaller: {size} -> {smaller}");
        wheel(&mut h, c, -20.0, Modifiers::COMMAND);
        assert!(h.state().session.tool.brush.size > smaller, "{layout:?}: wheel down makes it larger");
        assert_eq!(h.state().session.camera.distance, distance, "{layout:?}: no camera zoom");
        assert_eq!(uv_zoom(&h), zoom, "{layout:?}: no 2D zoom");
    }
}

#[test]
fn a_trackpad_pinch_zooms_each_view_and_keeps_the_brush_size() {
    for layout in [ViewLayout::Only3D, ViewLayout::Only2D] {
        let mut h = app(layout);
        let at = if layout == ViewLayout::Only3D { h.state().viewport_rect.center() } else { egui::pos2(800.0, 480.0) };
        let size = h.state().session.tool.brush.size;
        let distance = h.state().session.camera.distance;
        let zoom = uv_zoom(&h);

        h.hover_at(at);
        h.event(Event::Zoom(1.25));
        h.run_steps(2);

        assert_eq!(h.state().session.tool.brush.size, size);
        if layout == ViewLayout::Only3D {
            assert!(h.state().session.camera.distance < distance);
        } else {
            assert!(uv_zoom(&h) > zoom);
        }
    }
}
