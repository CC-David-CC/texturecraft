//! Rendering mode's card: where its controls stand

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::state::Mode;

use crate::{BAKE_RESOLUTION, STARTUP_FRAMES, TEXTURE_RESOLUTION};

#[test]
fn the_rendering_card_puts_samples_and_bounces_side_by_side() {
    let session = texturecraft_engine::sample_session(TEXTURE_RESOLUTION, BAKE_RESOLUTION).unwrap();
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 960.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    harness.state_mut().ui.prefs.language = "en".into();
    harness.run_steps(STARTUP_FRAMES);
    harness.state_mut().ui.mode = Mode::Rendering;
    harness.run_steps(STARTUP_FRAMES);

    let samples: Vec<egui::Rect> = harness.query_all_by_label("Samples").map(|node| node.rect()).collect();
    let bounces: Vec<egui::Rect> = harness.query_all_by_label("Bounces").map(|node| node.rect()).collect();
    assert!(
        samples.iter().any(|samples| bounces.iter().any(|bounces| samples.max.x <= bounces.min.x && samples.y_range().intersects(bounces.y_range()))),
        "Bounces stands beside Samples on one line, clear of it: {samples:?} {bounces:?}"
    );
}
