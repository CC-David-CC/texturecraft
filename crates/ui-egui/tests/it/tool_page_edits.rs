//! The Tool page's band resets: each is live only while its band differs from its defaults

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use texturecraft_engine::paint::{BrushSettings, alphas};
use texturecraft_ui_egui::TextureCraftApp;

use crate::alpha_parameters::app_with_brush;

const SETTLE_FRAMES: usize = 3;

/// The reset on the band whose header is named `header`
fn reset_on<'tree>(harness: &'tree Harness<'_, TextureCraftApp>, header: &str) -> egui_kittest::Node<'tree> {
    let band = harness.get_by_role_and_label(egui::Role::Button, header).rect();
    harness
        .query_all_by_role_and_label(egui::Role::Button, "Restore defaults")
        .find(|node| node.rect().y_range().intersects(band.y_range()))
        .unwrap_or_else(|| panic!("no reset on the {header} band"))
}

fn show_reset(harness: &mut Harness<'_, TextureCraftApp>, header: &str) {
    reset_on(harness, header).scroll_to_me();
    harness.run_steps(SETTLE_FRAMES);
}

#[test]
fn band_resets_are_live_only_on_changed_bands() {
    // A library alpha's option alone makes the Parameters band differ from its defaults
    let alpha = alphas::library().iter().find(|alpha| !alpha.options().is_empty()).expect("a library alpha with options");
    let option = &alpha.options()[0];
    let mut brush = BrushSettings::default();
    brush.alpha_library = Some(alpha.id.to_string());
    brush.alpha_library_params.insert(option.control, option.maximum);
    let mut harness = app_with_brush(brush);
    show_reset(&mut harness, "Parameters");
    assert!(!reset_on(&harness, "Parameters").accesskit_node().is_disabled(), "a held library option is a change");

    // The Stencil reset follows the stencil's placement
    let mut harness = app_with_brush(BrushSettings::default());
    let image =
        harness.state_mut().run("resource.text", json!({"text": "A"})).and_then(|result| result["name"].as_str().map(str::to_string)).expect("a text image");
    harness.state_mut().run("tool.stencil", json!({"image": image}));
    harness.run_steps(SETTLE_FRAMES);
    // The page's tab strip brings the Stencil band into view
    harness.get_by_role_and_label(egui::Role::Tab, "Stencil").click();
    harness.run_steps(SETTLE_FRAMES);
    show_reset(&mut harness, "Stencil");
    assert!(reset_on(&harness, "Stencil").accesskit_node().is_disabled(), "a stencil in its start placement has nothing to restore");

    harness.state_mut().run("tool.stencil", json!({"scale": 2.0}));
    harness.run_steps(SETTLE_FRAMES);
    assert!(!reset_on(&harness, "Stencil").accesskit_node().is_disabled(), "a moved stencil can be restored");
}
