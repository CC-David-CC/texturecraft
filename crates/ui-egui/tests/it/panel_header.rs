//! The Properties header names what it shows, and Texture Set Settings lines its channel formats up

use egui::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use texturecraft_ui_egui::TextureCraftApp;

use crate::{BAKE_RESOLUTION, SETTLE_FRAMES, STARTUP_FRAMES, TEXTURE_RESOLUTION, click_at};

const WINDOW_SIZE: egui::Vec2 = egui::vec2(1600.0, 960.0);

fn app() -> Harness<'static, TextureCraftApp> {
    let session = texturecraft_engine::sample_session(TEXTURE_RESOLUTION, BAKE_RESOLUTION).unwrap();
    let mut harness = Harness::builder()
        .with_size(WINDOW_SIZE)
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));

    // The labels below are English; a first run would speak the system's language
    harness.state_mut().ui.prefs.language = "en".into();
    harness.run_steps(STARTUP_FRAMES);

    harness
}

/// The rect of the tab whose name starts with `name`
fn tab_rect(harness: &Harness<'_, TextureCraftApp>, name: &str) -> egui::Rect {
    harness
        .get_all_by_role(Role::Tab)
        .find(|tab| tab.accesskit_node().label().is_some_and(|label| label.starts_with(name)))
        .map(|tab| tab.rect())
        .unwrap_or_else(|| panic!("a {name} tab"))
}

/// With an effect selected the Properties header names its type, not the effect's own name (every filter reads "Filter")
#[test]
fn the_properties_header_names_the_selected_effects_type() {
    let mut harness = app();
    let session = &mut harness.state_mut().session;
    let layer = texturecraft_engine::execute(session, "layer.add.fill", &serde_json::Value::Null).unwrap()["layer"].as_u64().unwrap();
    let blur = texturecraft_engine::execute(session, "effect.add.filter", &serde_json::json!({"layer": layer, "target": "content", "filter": "blur"})).unwrap()
        ["effect"]
        .as_u64()
        .unwrap();
    texturecraft_engine::execute(session, "effect.set", &serde_json::json!({"effect": blur, "name": "Soften edges"})).unwrap();
    texturecraft_engine::execute(session, "layer.select", &serde_json::json!({"layer": layer, "target": blur})).unwrap();
    harness.run_steps(SETTLE_FRAMES);

    tab_rect(&harness, "Properties - Filter");

    let level = texturecraft_engine::execute(&mut harness.state_mut().session, "effect.add.levels", &serde_json::json!({"layer": layer, "target": "content"}))
        .unwrap()["effect"]
        .as_u64()
        .unwrap();
    texturecraft_engine::execute(&mut harness.state_mut().session, "layer.select", &serde_json::json!({"layer": layer, "target": level})).unwrap();
    harness.run_steps(SETTLE_FRAMES);
    tab_rect(&harness, "Properties - Levels");
}

/// Where the format gear of `channel`'s row stands: the row's format ends at its gear, for each gear of that channel
fn gear_columns(harness: &Harness<'_, TextureCraftApp>, channel: &str) -> Vec<(f32, f32)> {
    harness.query_all_by_role_and_label(Role::Button, &format!("{channel} format")).map(|gear| (gear.rect().left(), gear.rect().right())).collect()
}

/// Texture Set Settings keeps Base color's remove room, so its format ends where the other channels' formats do (it ended 24 px right)
#[test]
fn every_channels_format_ends_on_one_column() {
    let mut harness = app();
    let settings = tab_rect(&harness, "Texture Set Settings");
    click_at(&mut harness, settings.center());
    harness.run_steps(SETTLE_FRAMES);

    let base_color = gear_columns(&harness, "Base color");
    let roughness = gear_columns(&harness, "Roughness");

    assert!(base_color.len() == 1 && base_color == roughness, "Base color's format gear stands at {base_color:?}, Roughness's at {roughness:?}");
}
