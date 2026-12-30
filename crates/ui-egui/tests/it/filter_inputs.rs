//! Filter image inputs in Properties: Warp's Custom Noise slot shows only in its source mode and sets the input it reads

use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use texturecraft_engine::core::{LayerId, Source};
use texturecraft_ui_egui::TextureCraftApp;

use crate::filter_support::{WINDOW_HEIGHT, along, app_with, click_at, lowest, pick};

/// The source effect `effect` holds in its input `id`
fn input(harness: &Harness<'_, TextureCraftApp>, effect: LayerId, id: &str) -> Option<Source> {
    harness.state().session.doc.project.effect(effect).unwrap().1.inputs.get(id).cloned()
}

/// A click on the lowest node named `label`: a picker's tile, under the card that shows the same name. The picker
/// builds only the tiles in view, so its search, which has the focus as it opens, brings the tile up first
fn click_lowest(harness: &mut Harness<'_, TextureCraftApp>, label: &str) {
    harness.event(egui::Event::Text(label.to_owned()));
    harness.run_steps(3);
    let at = harness.get_all_by_label(label).map(|node| node.rect()).max_by(|a, b| a.top().total_cmp(&b.top())).unwrap().center();
    click_at(harness, at);
}

/// Warp's Custom Noise slot is absent until Source Mode is Custom Noise; its gray ramp then sets the input, and a picked pattern's Scale sets the pattern
#[test]
fn the_custom_noise_slot_follows_the_source_mode() {
    let (mut harness, effect) = app_with("warp", "mask", WINDOW_HEIGHT);
    assert!(harness.query_by_role_and_label(Role::ComboBox, "Custom Noise").is_none(), "no slot in the default mode");

    pick(&mut harness, "Default Noise", "Custom Noise");

    let ramp = harness.get_by_role_and_label(Role::Slider, "Custom Noise").rect();
    click_at(&mut harness, along(ramp, 0.25));

    let Some(Source::Uniform([gray, ..])) = input(&harness, effect, "customNoise") else { panic!("expected a uniform input") };
    assert!((gray - 0.25).abs() < 0.05, "{gray}");

    let slot = lowest(&harness, Role::ComboBox, "Custom Noise");
    click_at(&mut harness, slot.center());
    click_lowest(&mut harness, "Clouds");

    let Some(Source::Procedural { pattern, .. }) = input(&harness, effect, "customNoise") else { panic!("a procedural custom noise") };

    let scale = harness.get_by_role_and_label(Role::Slider, "Scale").rect();
    click_at(&mut harness, along(scale, 0.0));

    let Some(Source::Procedural { pattern: scaled, .. }) = input(&harness, effect, "customNoise") else { panic!("still a procedural") };
    assert!(scaled.scale < pattern.scale, "{} -> {}", pattern.scale, scaled.scale);
}
