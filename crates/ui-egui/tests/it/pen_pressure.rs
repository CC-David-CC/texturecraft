//! Pen pressure thins strokes in the 2D view as it does in the 3D view. The pressure reaches the paint tool as the
//! canvas pointer's sample, which the framework fills from the pen's touch force or from the frame's pen force that
//! craft-tablet's adapter reads; these trials drive the window's input and compare what the strokes painted.

use egui::{Event, Modifiers, PointerButton, Pos2, TouchDeviceId, TouchId, TouchPhase, pos2};
use egui_kittest::Harness;
use texturecraft_engine::core::Channel;
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::state::ViewLayout;

/// One frame of input: the windowing layer sends a pen sample as a touch (`pen`: its phase and
/// force) plus the pointer events it drives, in the same frame. A mouse sends no touch.
fn frame(harness: &mut Harness<'_, TextureCraftApp>, pen: Option<(TouchPhase, Option<f32>)>, position: Pos2, button: Option<bool>) {
    let events = &mut harness.input_mut().events;
    if let Some((phase, force)) = pen {
        events.push(Event::Touch { device_id: TouchDeviceId(1), id: TouchId(1), phase, pos: position, force });
    }
    events.push(Event::PointerMoved(position));
    if let Some(pressed) = button {
        events.push(Event::PointerButton { pos: position, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
    }

    harness.step();
}

/// Paint in the 2D view with `input` and return the summed base color alpha it added.
fn paint_2d(input: impl FnOnce(&mut Harness<'_, TextureCraftApp>)) -> f64 {
    let session = texturecraft_engine::sample_session(256, 64).unwrap();
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 1500.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|creation_context| TextureCraftApp::new(creation_context, session));
    harness.state_mut().ui.layout = ViewLayout::Only2D;
    harness.state_mut().session.tool.brush.min_size = 0.0;
    harness.run_steps(4);
    let before = painted(&harness);

    input(&mut harness);
    harness.run_steps(3);

    painted(&harness) - before
}

const STROKE_START: Pos2 = pos2(600.0, 500.0);

/// One stroke across the view, with pen `force` on every sample (None: a mouse).
fn stroke(force: Option<f32>) -> f64 {
    let pen = |phase| force.map(|pressure| (phase, Some(pressure)));
    let stroke_end = pos2(800.0, 500.0);

    paint_2d(|harness| {
        frame(harness, pen(TouchPhase::Start), STROKE_START, Some(true));
        for sample_index in 1..=8 {
            frame(harness, pen(TouchPhase::Move), STROKE_START + (stroke_end - STROKE_START) * (sample_index as f32 / 8.0), None);
        }
        frame(harness, pen(TouchPhase::End), stroke_end, Some(false));
    })
}

/// A tap; a pen lifts reporting no pressure (as Windows Ink does), and the dab paints then.
fn tap(force: Option<f32>) -> f64 {
    paint_2d(|harness| {
        frame(harness, force.map(|pressure| (TouchPhase::Start, Some(pressure))), STROKE_START, Some(true));
        frame(harness, force.map(|_| (TouchPhase::End, None)), STROKE_START, Some(false));
    })
}

/// The selected layer's summed base color alpha.
fn painted(harness: &Harness<'_, TextureCraftApp>) -> f64 {
    let session = &harness.state().session;
    let layer_id = session.selected_layer().expect("a selected layer");
    let Some(image) = session.doc.pixels.layer(layer_id, Channel::BaseColor) else { return 0.0 };

    let (width, height) = session.doc.project.texture_sets[session.ts()].size();
    (0..height).flat_map(|y| (0..width).map(move |x| (x, y))).map(|(x, y)| image.get(x, y)[3] as f64 / 65535.0).sum()
}

/// The paint tool hands each sample's pressure to the 2D stroke: a light pen paints less than a mouse along the same path.
#[test]
fn pen_pressure_thins_strokes_in_the_2d_view() {
    let mouse = stroke(None);
    let light = stroke(Some(0.2));

    assert!(mouse > 10.0, "the mouse stroke painted: {mouse}");
    assert!(light > 0.0 && light < mouse * 0.5, "a light pen paints a thinner stroke: {light} vs {mouse}");
}

/// The press's pressure starts the 2D stroke: a light tap whose lift carries no force paints a smaller dab than a mouse click.
#[test]
fn a_light_pen_tap_paints_a_small_dab() {
    let mouse = tap(None);
    let light = tap(Some(0.2));

    assert!(mouse > 1.0, "the mouse click painted: {mouse}");
    assert!(light > 0.0 && light < mouse * 0.25, "the tap keeps its contact pressure: {light} vs {mouse}");
}

/// The desktop app's pen adapter (craft-tablet's `egui::Tablet`, on X11, Wayland and macOS) hands each frame the pen's
/// pressure as the frame's pen force, and none once the pen lifts.
#[test]
fn a_light_pen_through_the_tablet_adapter_thins_strokes() {
    let stroke_end = pos2(800.0, 500.0);
    let pen = |harness: &mut Harness<'_, TextureCraftApp>, position, button| {
        let events = &mut harness.input_mut().events;
        events.push(Event::PointerMoved(position));
        if let Some(pressed) = button {
            events.push(Event::PointerButton { pos: position, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        }
        craft::tablet::egui::set_pen_force(&harness.ctx, Some(0.2));
        harness.step();
    };
    let light = paint_2d(|harness| {
        pen(harness, STROKE_START, Some(true));
        for sample_index in 1..=8 {
            pen(harness, STROKE_START + (stroke_end - STROKE_START) * (sample_index as f32 / 8.0), None);
        }
        craft::tablet::egui::set_pen_force(&harness.ctx, None);
        frame(harness, None, stroke_end, Some(false));
    });
    let mouse = stroke(None);

    assert!(light > 0.0 && light < mouse * 0.5, "the adapter's pen force thins the stroke: {light} vs {mouse}");
}
