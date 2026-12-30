//! Height To Normal's whole-centimetre Surface Size in Properties

use egui::accesskit::Role;
use egui_kittest::kittest::Queryable;

use crate::filter_support::{WINDOW_HEIGHT, along, app_with, click_at, filter_of, undo_depth};

/// Where along Surface Size's track the click lands: away from the default and between whole centimetres, so rounding shows
const OFF_DEFAULT_SHARE: f32 = 0.37;

/// A click on Surface Size that rounds to the centimetres it holds changes nothing, so it adds no undo step
#[test]
fn height_to_normal_click_rounding_to_the_stored_size_adds_no_step() {
    let (mut harness, effect) = app_with("heightToNormal", "mask", WINDOW_HEIGHT);
    let size = harness.get_by_role_and_label(Role::Slider, "Surface Size (cm)").rect();
    click_at(&mut harness, along(size, OFF_DEFAULT_SHARE));
    let (depth, after_first) = (undo_depth(&harness), filter_of(&harness, effect));

    click_at(&mut harness, along(size, OFF_DEFAULT_SHARE));

    assert_eq!(filter_of(&harness, effect), after_first);
    assert_eq!(undo_depth(&harness), depth, "the same whole centimetres again: no new step");
}
