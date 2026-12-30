//! A folder's mask selected: the paint tool's third tab is Grayscale, a slot card for the gray a stroke paints (with
//! its ramp) or an image picked from the slot's picker

use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::json;
use texturecraft_engine::core::LayerId;
use texturecraft_engine::execute;
use texturecraft_ui_egui::TextureCraftApp;

use crate::{BAKE_RESOLUTION, FRAME_SECONDS, PROPERTIES_WINDOW, SETTLE_FRAMES, STARTUP_FRAMES, TEXTURE_RESOLUTION};

/// An 8 × 8 gray picture
fn gray_png() -> Vec<u8> {
    let image = image::RgbaImage::from_pixel(8, 8, image::Rgba([90, 90, 90, 255]));
    let mut bytes = Vec::new();
    image.write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png).unwrap();
    bytes
}

/// A folder with a white mask, the mask selected and the tool's Grayscale tab open: (harness, the imported image's name)
fn folder_mask_harness() -> (Harness<'static, TextureCraftApp>, String) {
    let mut session = texturecraft_engine::sample_session(TEXTURE_RESOLUTION, BAKE_RESOLUTION).unwrap();
    let image = session.import_resource_bytes("scratches.png", gray_png()).unwrap();
    let folder = LayerId(execute(&mut session, "layer.add.group", &json!({})).unwrap()["layer"].as_u64().unwrap());
    execute(&mut session, "mask.add.white", &json!({"layer": folder.0})).unwrap();
    execute(&mut session, "layer.select", &json!({"layer": folder.0, "target": "mask"})).unwrap();
    let mut harness = Harness::builder()
        .with_size(PROPERTIES_WINDOW)
        .with_step_dt(FRAME_SECONDS)
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    harness.state_mut().ui.prefs.language = "en".into();
    harness.run_steps(STARTUP_FRAMES);
    harness.get_by_role_and_label(Role::Tab, "Grayscale").click();
    harness.run_steps(SETTLE_FRAMES);
    (harness, image)
}

fn click(harness: &mut Harness<'_, TextureCraftApp>, role: Role, label: &str) {
    harness.get_by_role_and_label(role, label).click();
    harness.run_steps(SETTLE_FRAMES);
}

/// Guards the slot's rule that an image source hides the ramp and that the card's clear part returns to the uniform
/// gray the tool kept while the image was set.
#[test]
fn the_slot_picks_an_image_to_paint_and_clear_goes_back_to_the_gray() {
    let (mut harness, image) = folder_mask_harness();
    harness.state_mut().run("tool.material", json!({"maskValue": 0.25}));
    harness.run_steps(SETTLE_FRAMES);
    let kept_gray = harness.state().session.tool.mask_value;
    assert!(harness.query_by_role_and_label(Role::Slider, "Grayscale").is_some(), "a uniform gray shows its ramp");

    click(&mut harness, Role::ComboBox, "Grayscale source");
    // The picker builds only the tiles in view: its search, which has the focus as it opens, brings the image's up
    harness.event(egui::Event::Text(image.clone()));
    harness.run_steps(SETTLE_FRAMES);
    click(&mut harness, Role::ListItem, &image);

    assert_eq!(harness.state().session.tool.mask_image.as_deref(), Some(image.as_str()), "the picked image is painted");
    assert!(harness.query_by_role_and_label(Role::Slider, "Grayscale").is_none(), "an image has no ramp");

    click(&mut harness, Role::Button, "Clear");

    assert_eq!(harness.state().session.tool.mask_image, None, "clear leaves the image");
    assert!(harness.query_by_role_and_label(Role::Slider, "Grayscale").is_some(), "the ramp is back");
    assert_eq!(harness.state().session.tool.mask_value, kept_gray, "the gray kept while the image was set comes back");
}
