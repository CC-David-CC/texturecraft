//! The Transform filter in Properties: Scaling's link flag

use egui::accesskit::Role;
use egui_kittest::kittest::{NodeT, Queryable};
use texturecraft_engine::core::Filter;

use crate::filter_support::{WINDOW_HEIGHT, app_with, click_at, filter_of};

/// An unlinked Scaling stays unlinked while both values are equal: the flag lives in the app's view state, and the equal-values fallback applies only while it is absent
#[test]
fn an_unlinked_scaling_stays_unlinked_while_both_values_are_equal() {
    let (mut harness, effect) = app_with("transform", "mask", WINDOW_HEIGHT);

    // Scaling's link is LinkedFields' ratio toggle; its sliders are named by the group and their place
    let link = harness.get_by_role_and_label(Role::Button, "Maintain aspect ratio").rect();
    click_at(&mut harness, link.center());
    harness.run_steps(4);

    assert_eq!(
        harness.get_by_role_and_label(Role::Button, "Maintain aspect ratio").accesskit_node().toggled(),
        Some(egui::accesskit::Toggled::False),
        "the toggle reads off after frames with equal values"
    );

    let before = match filter_of(&harness, effect) {
        Filter::Transform(transform) => transform.scaling,
        other => panic!("not a transform: {other:?}"),
    };
    let field = harness.get_by_role_and_label(Role::Slider, "Scaling 1").rect();
    click_at(&mut harness, field.center());
    harness.key_press(egui::Key::ArrowUp);
    harness.run_steps(3);

    let Filter::Transform(after) = filter_of(&harness, effect) else { panic!() };
    assert!(after.scaling[0] != before[0] && after.scaling[1] == before[1], "one value moved: {before:?} {:?}", after.scaling);
}
