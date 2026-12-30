//! The simple adjustment filters in Properties: Histogram Shift's signed Position and Highpass's Radius in Blur Intensity's unit

use egui::accesskit::Role;
use egui_kittest::kittest::{NodeT, Queryable};
use texturecraft_engine::core::Filter;

use crate::filter_support::{WINDOW_HEIGHT, along, app_with, click_at, filter_of};

/// Histogram Shift's Position: a click on its middle shifts by a half turn back
#[test]
fn histogram_shift_position_middle_is_a_half_turn_back() {
    let (mut harness, effect) = app_with("histogramShift", "mask", WINDOW_HEIGHT);
    let position = harness.get_by_role_and_label(Role::Slider, "Position").rect();

    click_at(&mut harness, position.center());

    let Filter::HistogramShift { offset } = filter_of(&harness, effect) else { panic!() };
    assert!((offset + 0.5).abs() < 0.05, "the middle is a half turn back: {offset}");
}

/// Highpass's Radius is stored in texels and shown divided by Blur Intensity's unit, written back through the `intensity` key
#[test]
fn highpass_radius_shows_in_blur_intensity_units() {
    let (mut harness, effect) = app_with("highPass", "mask", WINDOW_HEIGHT);
    let Filter::HighPass { radius: stored, .. } = filter_of(&harness, effect) else { panic!() };
    let radius = harness.get_by_role_and_label(Role::Slider, "Radius");
    let shown = radius.accesskit_node().numeric_value().unwrap();
    assert!((shown * f64::from(Filter::BLUR_INTENSITY) - f64::from(stored)).abs() < 0.5, "shown {shown}, stored {stored}");

    let radius = radius.rect();
    click_at(&mut harness, along(radius, 1.0));

    assert!(matches!(filter_of(&harness, effect), Filter::HighPass { radius, .. } if radius > 250.0), "Radius 16 = 256 texels at 2K");
}
