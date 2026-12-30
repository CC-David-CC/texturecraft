//! The colour filters in Properties: HSL's centred sliders and the Highlights card of Color Balance

use crate::filter_support::{WINDOW_HEIGHT, along, app_with, click_at, filter_of, topmost};
use egui::accesskit::Role;
use egui_kittest::kittest::{NodeT, Queryable};
use texturecraft_engine::core::Filter;

/// HSL shows saturation and lightness as `0.5 + stored / 2` and stores `(shown - 0.5) * 2`
#[test]
fn hsl_sliders_sit_at_the_middle_and_store_the_doubled_distance() {
    let (mut harness, effect) = app_with("hsl", "content", WINDOW_HEIGHT);
    for label in ["Hue", "Saturation", "Lightness"] {
        let value = harness.get_by_role_and_label(Role::Slider, label).accesskit_node().numeric_value();
        assert_eq!(value, Some(0.5), "{label} unchanged reads 0.50");
    }

    // A click at the right end of Saturation doubles it (stored 1)
    let track = harness.get_by_role_and_label(Role::Slider, "Saturation").rect();
    click_at(&mut harness, along(track, 1.0));

    assert!(matches!(filter_of(&harness, effect), Filter::Hsl { saturation, .. } if saturation > 0.95), "{:?}", filter_of(&harness, effect));
}

/// A stored hue past half a turn (0.75, the same hue as -0.25) shows wrapped round on the centred Hue slider, not pinned at its right end
#[test]
fn hsl_hue_past_half_a_turn_shows_wrapped_round() {
    let (mut harness, effect) = app_with("hsl", "content", WINDOW_HEIGHT);
    harness.state_mut().run("effect.set", serde_json::json!({"effect": effect.0, "hue": 0.75}));
    harness.run_steps(2);

    let shown = harness.get_by_role_and_label(Role::Slider, "Hue").accesskit_node().numeric_value().unwrap();

    assert!((shown - 0.25).abs() < 1e-3, "a quarter turn back shows a quarter left of the middle: {shown}");

    harness.state_mut().run("effect.set", serde_json::json!({"effect": effect.0, "hue": 0.5}));
    harness.run_steps(2);

    assert_eq!(harness.get_by_role_and_label(Role::Slider, "Hue").accesskit_node().numeric_value(), Some(1.0));
}

/// Color Balance's first card is Highlights: its Yellow row edits the highlights and no other tone
#[test]
fn color_balance_first_card_edits_the_highlights() {
    let (mut harness, effect) = app_with("colorBalance", "content", WINDOW_HEIGHT);

    // Highlights comes first: its Yellow row's left end pushes the highlights to yellow
    let track = topmost(&harness, Role::Slider, "Yellow");
    click_at(&mut harness, along(track, 0.0));

    let Filter::ColorBalance { highlights, shadows, midtones } = filter_of(&harness, effect) else { panic!() };
    assert!(highlights[2] < -0.9 && shadows == [0.0; 3] && midtones == [0.0; 3], "{highlights:?} {midtones:?} {shadows:?}");
}
