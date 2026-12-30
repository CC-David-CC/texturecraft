//! The light filters in Properties: Baked Lighting Stylized's nested Light 1 and Light 2 settings

use crate::filter_support::{TALL_WINDOW_HEIGHT, along, app_with, click_at, filter_of, topmost};
use egui::accesskit::Role;

/// Light 1's Intensity (the first card's) sets the first of the two extra lights and leaves the second alone
#[test]
fn baked_lighting_light_one_intensity_sets_the_first_light_only() {
    let (mut harness, effect) = app_with("bakedLighting", "content", TALL_WINDOW_HEIGHT);

    // Light 1's card comes before Light 2's
    let light_1 = topmost(&harness, Role::Slider, "Intensity");
    click_at(&mut harness, along(light_1, 1.0));

    let filter = filter_of(&harness, effect);
    let (stylized, _) = filter.stylized_lighting().unwrap();

    assert!(stylized.lights[0].intensity > 1.9 && stylized.lights[1].intensity == 0.0, "{:?}", stylized.lights);
}
