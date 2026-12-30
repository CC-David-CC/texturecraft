//! Bake mode: with the skew brush on, dragging in the 2D view paints the skew map, and the
//! brush controls are in Common Settings.

use egui_kittest::Harness;
use egui_kittest::kittest::{Queryable, by};
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::state::{Mode, ViewLayout};

/// Half the stroke's length, in points: the stroke crosses the middle of the view, where the 2D view fits the texture
const STROKE_HALF: f32 = 60.0;

/// A stroke across the middle of the view named `view`: its start and end
fn stroke(h: &Harness<'_, TextureCraftApp>, view: &str) -> (egui::Pos2, egui::Pos2) {
    let centre = h.get_by_role_and_label(egui::accesskit::Role::Canvas, view).rect().center();
    (centre - egui::vec2(STROKE_HALF, 0.0), centre + egui::vec2(STROKE_HALF, 0.0))
}

/// A bake-mode app with a high poly, the 2D view, and Common Settings in front
fn harness() -> Harness<'static, TextureCraftApp> {
    let mut session = texturecraft_engine::sample_session(256, 64).unwrap();
    session.add_high_poly_bytes("High.obj", b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n".to_vec()).unwrap();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1600.0, 1500.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    h.state_mut().ui.mode = Mode::Baking;
    h.state_mut().ui.layout = ViewLayout::Only2D;
    h.run_steps(4);
    h.state_mut().ui.dock.focus(texturecraft_ui_egui::docking::Panel::CommonSettings);
    h.run_steps(3);
    h
}

#[test]
fn the_bake_panel_has_the_bake_paint_brush_and_dragging_paints_the_map() {
    let mut h = harness();
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Reset Skew Correction");
    assert!(h.state().session.doc.bake_paint.is_empty() && !h.state().ui.bake_paint_brush.on);

    // Off: bake mode keeps the chosen 2D layout, and a drag in the view paints nothing
    let (start, end) = stroke(&h, "2D view");
    h.drag_at(start);
    h.hover_at(end);
    h.drop_at(end);
    h.run_steps(3);

    assert!(h.state().session.doc.bake_paint.is_empty(), "the brush is off");

    // On: the checkbox turns it on, and the same drag makes a map with paint along the stroke
    h.get(by().label_contains("Paint Skew Correction")).scroll_to_me();
    h.run_steps(3);
    h.get(by().label_contains("Paint Skew Correction")).click();
    h.run_steps(3);

    assert!(h.state().ui.bake_paint_brush.on);
    h.get_by_role_and_label(egui::accesskit::Role::SpinButton, "Radius");
    let (start, end) = stroke(&h, "2D view");
    h.drag_at(start);
    h.run_steps(2);
    h.hover_at(end);
    h.run_steps(2);
    h.drop_at(end);
    h.run_steps(3);
    let map = h.state().session.doc.bake_paint.get(&(0, texturecraft_engine::core::BakePaintTarget::Skew)).cloned().expect("the stroke made a skew map");
    let painted = map.values.iter().filter(|v| **v > 0.5).count();
    assert!(painted > 50 && painted < map.values.len() / 2, "a stroke, not the whole map: {painted} of {}", map.values.len());

    // The section's reset menu clears the map
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Reset Skew Correction").click();
    h.run_steps(3);
    // The reset button opens a menu whose entries are menu items
    h.get_by_role_and_label(egui::accesskit::Role::MenuItem, "Clear All Skew Paint Strokes").click();
    h.run_steps(3);

    assert!(h.state().session.doc.bake_paint.is_empty());
}

#[test]
fn turning_average_normals_off_stops_the_skew_brush() {
    let mut h = harness();
    h.state_mut().ui.bake_paint_brush.on = true;
    h.run_steps(2);
    assert!(h.state().ui.bake_paint_brush.on, "skew correction applies with the default cage");

    h.state_mut().session.doc.project.texture_sets[0].bake.cage.average_normals = false;
    h.run_steps(2);
    assert!(!h.state().ui.bake_paint_brush.on, "the bake would leave the skew map out");
}
