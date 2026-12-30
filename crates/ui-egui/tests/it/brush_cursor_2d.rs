//! The 2D view's pointer while painting: the brush outline where a brush can paint, the normal pointer where it
//! cannot, and the footprint a light pen paints.

use craft::behavior::{Cursor, PaintedCursor};
use egui::{CursorIcon, Event, TouchDeviceId, TouchId, TouchPhase};
use egui_kittest::Harness;
use serde_json::json;
use texturecraft_engine::execute;
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::state::{Mode, ViewLayout};

fn harness() -> Harness<'static, TextureCraftApp> {
    let session = texturecraft_engine::sample_session(256, 64).unwrap();
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 960.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|context| TextureCraftApp::new(context, session));
    harness.state_mut().ui.layout = ViewLayout::Only2D;
    harness.run_steps(4);
    harness
}

fn cursor(harness: &Harness<'_, TextureCraftApp>) -> CursorIcon {
    harness.output().platform_output.cursor_icon
}

#[test]
fn outside_painting_the_2d_view_keeps_the_normal_pointer() {
    let mut harness = harness();
    harness.state_mut().ui.mode = Mode::Baking;
    harness.run_steps(3);
    let center = egui::pos2(800.0, 480.0);
    harness.hover_at(center);
    harness.run_steps(3);
    assert_ne!(cursor(&harness), CursorIcon::None);
}

#[test]
fn unavailable_paint_tool_keeps_the_pointer_and_hides_the_2d_brush_outline() {
    let mut harness = harness();
    let fill = execute(&mut harness.state_mut().session, "layer.add.fill", &json!({})).unwrap()["layer"].as_u64().unwrap();
    execute(&mut harness.state_mut().session, "layer.select", &json!({"layer": fill, "target": "content"})).unwrap();

    let pointer = egui::pos2(800.0, 480.0);
    harness.hover_at(pointer);
    harness.run_steps(3);

    assert_ne!(cursor(&harness), CursorIcon::None, "a fill layer cannot take the paint tool");
    assert!(outline_radius(&harness).is_none(), "an unavailable brush has no outline");
}

/// The radius, in screen points, of the brush outline the last pass asked the host to draw for the pointer: the
/// circle of a round tip or half the wider side of a shaped tip's rings; `None` when the pass asked for no outline.
fn outline_radius(harness: &Harness<'_, TextureCraftApp>) -> Option<f32> {
    match craft::ui::runtime::cursor::current(&harness.ctx)? {
        Cursor::Painted(PaintedCursor::Circle { radius, .. }) => Some(radius),
        Cursor::Painted(PaintedCursor::Outline { rings, .. }) => {
            let points = rings.iter().flatten();
            let bounds = egui::Rect::from_points(&points.copied().collect::<Vec<_>>());
            Some(bounds.width().max(bounds.height()) / 2.0)
        }
        _ => None,
    }
}

#[test]
fn a_light_pen_shows_the_smaller_footprint_it_paints() {
    let mut harness = harness();
    harness.state_mut().session.tool.brush.size = 0.05;
    harness.state_mut().session.tool.brush.min_size = 0.5;
    let center = egui::pos2(800.0, 600.0);
    harness.hover_at(center);
    harness.run_steps(3);
    let full = outline_radius(&harness).expect("an outline at full pressure");

    // The pen's contact goes down: a touch move with no contact down is a hovering pen, whose force paints nothing
    let events = &mut harness.input_mut().events;
    events.push(Event::Touch { device_id: TouchDeviceId(1), id: TouchId(1), phase: TouchPhase::Start, pos: center, force: Some(0.5) });
    events.push(Event::PointerMoved(center));
    harness.step();
    let light = outline_radius(&harness).expect("an outline under a light pen");
    assert!(light < full, "a light pen shows the smaller footprint it paints: {light} vs {full}");
}

#[test]
fn a_waiting_eyedropper_hides_the_2d_brush_outline() {
    let mut harness = harness();
    harness.state_mut().screen_pick.arm("a colour bar");
    let pointer = egui::pos2(800.0, 480.0);
    harness.hover_at(pointer);
    harness.run_steps(3);

    assert!(outline_radius(&harness).is_none(), "no brush outline under the eyedropper (its own pointer is drawn instead)");

    harness.state_mut().screen_pick.cancel();
    harness.run_steps(3);

    assert!(outline_radius(&harness).is_some(), "without a pick the outline is back");
}
