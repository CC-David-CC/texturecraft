//! The status bar over the real app

use egui::accesskit::{Live, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use texturecraft_engine::Session;
use texturecraft_ui_egui::TextureCraftApp;

/// Frames for the app to lay out its shell and fill the status bar
const SETTLE_FRAMES: usize = 4;

/// Guards that the status bar names the compositor mode with the reason app logic gives (the CPU fallback without a
/// GPU, `gpu.rs` `compositor_status`) and announces it through the bar's polite live region
#[test]
fn compositor_status_announces_the_cpu_fallback_and_its_reason() {
    let session = Session::new_project("Compositor status", texturecraft_engine::geom::primitives::cube(1.0).unwrap(), "builtin:cube", None, 128).unwrap();
    let mut harness = Harness::builder()
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|creation| TextureCraftApp::new(creation, session));
    harness.state_mut().ui.prefs.language = "en".into();
    harness.run_steps(SETTLE_FRAMES);

    let status = harness.get_by_label("Layers: CPU");
    let reason = status.accesskit_node().description();
    assert!(reason.is_some_and(|reason| !reason.is_empty()), "the compositor label carries its reason");

    let label = status.rect();
    let announced = harness.query_all_by_role(Role::Status).any(|region| region.accesskit_node().live() == Live::Polite && region.rect().contains_rect(label));
    assert!(announced, "the compositor label sits in the status bar's polite live region");
}
