//! The shape filters in Properties: a legacy Warp's seed past 2^24 opens as stored, and Blur Slope's source Blur shows 0..20 over the stored 0..1

use crate::filter_support::{WINDOW_HEIGHT, along, app_with, click_at, filter_of};
use egui::accesskit::Role;
use egui_kittest::kittest::{NodeT, Queryable};
use texturecraft_engine::core::{EffectKind, Filter};

/// A legacy Warp's seed past 2^24 opens in the Seed field exactly as stored (it read through an f32, one less)
#[test]
fn legacy_warp_seed_past_two_to_the_24_opens_as_stored() {
    const LARGE_SEED: u32 = 16_777_217;
    let (mut harness, effect) = app_with("warp", "mask", WINDOW_HEIGHT);
    let project = &mut harness.state_mut().session.doc.project;
    project.effect_mut(effect).unwrap().kind = EffectKind::Filter(Filter::Warp { intensity: 8.0, scale: 4.0, seed: LARGE_SEED, divider: 1 });
    harness.run_steps(2);

    let shown: Vec<String> = harness.query_all_by_label("Seed").filter_map(|node| node.accesskit_node().value()).collect();

    assert!(shown.contains(&LARGE_SEED.to_string()), "{shown:?}");
}

/// Blur Slope's source Blur shows 0..20 over the stored 0..1: the middle stores about 0.5 and shows about 10
#[test]
fn slope_blur_source_blur_shows_0_to_20_over_the_stored_0_to_1() {
    let (mut harness, effect) = app_with("blurSlope", "mask", WINDOW_HEIGHT);

    let blur = harness.get_by_role_and_label(Role::Slider, "Blur").rect();
    click_at(&mut harness, along(blur, 0.5));

    let Filter::SourceSlopeBlur(slope) = filter_of(&harness, effect) else { panic!("{:?}", filter_of(&harness, effect)) };
    assert!((slope.source.blur - 0.5).abs() < 0.01, "stored on 0..1: {}", slope.source.blur);

    let shown = harness.get_by_role_and_label(Role::Slider, "Blur").accesskit_node().numeric_value().unwrap();

    assert!((shown - 10.0).abs() < 0.2, "shown on 0..20: {shown}");
}
