//! The gradient filters in Properties: Gradient Map's Color Quantity drag and its evenly spaced ramp

use crate::filter_support::{WINDOW_HEIGHT, along, app_with, click_at, drag, drag_through, filter_of, undo, undo_depth};
use egui::accesskit::Role;
use egui_kittest::kittest::Queryable;
use texturecraft_engine::core::{EffectKind, Filter};
use texturecraft_engine::filter_lib::GRADIENT_QUANTITY_MIN;

/// egui's click distance (`InputOptions::max_click_dist`): a press whose pointer travels further is a drag
const DRAG_THRESHOLD: f32 = 6.0;

/// A Color Quantity drag whose first change rounds to the count it had starts its own undo step: undo leaves the edit before it alone
#[test]
fn a_color_quantity_drag_is_its_own_undo_step() {
    let (mut harness, effect) = app_with("gradientMap", "content", WINDOW_HEIGHT);
    let linear = harness.get_by_role_and_label(Role::Switch, "Blend Color in Linear").rect();
    click_at(&mut harness, linear.center());

    assert!(matches!(filter_of(&harness, effect), Filter::GradientMap { linear: false, .. }));

    let depth = undo_depth(&harness);

    // From 2.6 colors to 3.2 (both round to the 3 it has), then to 4.2
    let track = harness.get_by_role_and_label(Role::Slider, "Color Quantity").rect();
    let (least, most) = (f32::from(GRADIENT_QUANTITY_MIN), f32::from(Filter::MAX_GRADIENT_COLORS));
    let at = |colors: f32| along(track, (colors - least) / (most - least));
    assert!(at(3.2).x - at(2.6).x > DRAG_THRESHOLD, "the first move already drags: {track:?}");

    drag_through(&mut harness, at(2.6), &[at(3.2), at(4.2)]);

    assert_eq!(filter_of(&harness, effect).ramp_colors().len(), 4);
    assert_eq!(undo_depth(&harness), depth + 1, "one undo step for the drag");

    undo(&mut harness);
    let filter = filter_of(&harness, effect);
    assert_eq!(filter.ramp_colors().len(), 3, "the drag undone");
    assert!(matches!(filter, Filter::GradientMap { linear: false, .. }), "Blend Color in Linear stays off: {filter:?}");
}

/// A ramp stored without places shows them evenly spaced, and moving one stop writes every place, the others at their even shares
#[test]
fn an_evenly_spaced_ramp_writes_every_place_once_one_moves() {
    let (mut harness, effect) = app_with("gradientMap", "content", WINDOW_HEIGHT);
    let mut filter = filter_of(&harness, effect);
    if let Filter::GradientMap { positions, .. } = &mut filter {
        positions.clear();
    }
    harness.state_mut().session.doc.project.effect_mut(effect).unwrap().kind = EffectKind::Filter(filter);
    harness.run_steps(2);

    let stop = harness.get_by_label_contains("Color stop 2").rect();
    drag(&mut harness, stop.center(), stop.center() + egui::vec2(10.0, 0.0));

    let filter = filter_of(&harness, effect);
    let count = filter.ramp_colors().len();
    let Filter::GradientMap { positions, colors, .. } = filter else { panic!("{filter:?}") };
    assert_eq!(positions.len(), colors.len(), "every place is written, hidden colours' too: {positions:?}");
    assert_ne!(positions.get(1), Some(&(1.0 / (count - 1) as f32)), "Color 2 moved: {positions:?}");
    assert!((positions[0]).abs() < 1e-3 && (positions[count - 1] - 1.0).abs() < 1e-3, "the others keep their even shares: {positions:?}");
}
