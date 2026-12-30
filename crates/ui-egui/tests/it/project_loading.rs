//! Opening a project and creating one are read on a worker, so a test that opens a file waits for
//! the window to finish loading before it looks at the project.

use std::time::Duration;

use egui_kittest::Harness;
use texturecraft_ui_egui::TextureCraftApp;

/// How long a test waits for a small file to load
const LOAD_LIMIT: Duration = Duration::from_secs(60);
const LOAD_POLL: Duration = Duration::from_millis(20);

/// Stop on the submission frame, before the next frame can adopt even a small mesh.
pub fn step_until_submitted(h: &mut Harness<'_, TextureCraftApp>) {
    const MAX_CLICK_FRAMES: usize = 5;

    for _ in 0..MAX_CLICK_FRAMES {
        if h.state().loading() {
            break;
        }

        h.step();
    }
}

/// Draw frames until the project being loaded is open, then a few more so the window shows it.
pub fn settle(h: &mut Harness<'_, TextureCraftApp>) {
    let start = std::time::Instant::now();

    while h.state().loading() {
        assert!(start.elapsed() < LOAD_LIMIT, "the project did not finish loading");
        h.step();
        std::thread::sleep(LOAD_POLL);
    }

    h.run_steps(3);
}

#[test]
fn settling_without_a_load_only_draws_frames() {
    let session = texturecraft_engine::sample_session(256, 64).unwrap();
    let mut h = Harness::builder().with_context_setup(texturecraft_ui_egui::framework::install_headless).build_eframe(|cc| TextureCraftApp::new(cc, session));

    settle(&mut h);

    assert!(!h.state().loading());
}
