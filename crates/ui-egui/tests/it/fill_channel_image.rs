//! A fill channel's source picker offers only the image resources that decoded

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::json;
use texturecraft_ui_egui::TextureCraftApp;

use crate::fill_support::click_node;

/// Opens the Roughness slot's source picker from the Material jump tab and types `search` into its search field, which has the focus
fn open_roughness_source_menu(harness: &mut Harness<'_, TextureCraftApp>, search: &str) {
    click_node(harness, egui::Role::Tab, "Material");
    harness.run_steps(3);
    click_node(harness, egui::Role::ComboBox, "Roughness");
    harness.run_steps(2);
    harness.event(egui::Event::Text(search.into()));
    harness.run_steps(2);
}

/// A resource that did not decode is not offered, since the commands that take an image refuse it.
#[test]
fn the_source_picker_offers_only_images_that_were_decoded() {
    let mut session = texturecraft_engine::sample_session(256, 64).unwrap();
    let mut png_bytes = Vec::new();
    image::RgbaImage::from_pixel(4, 4, image::Rgba([90, 90, 90, 255])).write_to(&mut std::io::Cursor::new(&mut png_bytes), image::ImageFormat::Png).unwrap();
    let name = session.import_resource_bytes("rough.png", png_bytes).unwrap();

    // Bytes that are not an image never reach the decoded images
    session.doc.resources.insert("broken.png".into(), std::sync::Arc::new(vec![1, 2, 3]));
    texturecraft_engine::execute(&mut session, "layer.add.fill", &json!({"roughness": 0.6})).unwrap();
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 1400.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));

    // Use English so first-run locale does not change queried labels
    harness.state_mut().ui.prefs.language = "en".into();
    harness.run_steps(4);

    // Both names match the search, so only the decoded one may show
    open_roughness_source_menu(&mut harness, "png");

    assert!(harness.query_by_label(&name).is_some(), "a decoded image is offered");
    assert!(harness.query_by_label("broken.png").is_none(), "an image that did not decode is not");
}
