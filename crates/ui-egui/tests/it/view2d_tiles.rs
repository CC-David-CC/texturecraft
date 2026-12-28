//! The 2D view of a UV tile project: the tile info toggle exists only there and flips the saved flag

use egui::Role;
use egui::accesskit::Toggled;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use texturecraft_engine::Session;
use texturecraft_engine::geom::primitives;
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::state::ViewLayout;

const BUTTON: &str = "UV tile info";
const SETTLE_FRAMES: usize = 3;

fn app_with(session: Session) -> Harness<'static, TextureCraftApp> {
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 1000.0))
        .with_pixels_per_point(1.0)
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    harness.state_mut().ui.prefs.language = "en".into();
    harness.state_mut().ui.layout = ViewLayout::Only3D;
    harness.run_steps(4);

    // The 3D view then fills the rect the 2D view fills
    harness.state_mut().ui.layout = ViewLayout::Only2D;
    harness.run_steps(4);
    harness
}

fn tiled_app() -> Harness<'static, TextureCraftApp> {
    app_with(Session::new_project("Tiles", primitives::udim_plane().unwrap(), "builtin:udim_plane", None, 128).unwrap())
}

/// Whether the toggle reports itself on
fn toggled_on(harness: &Harness<'_, TextureCraftApp>) -> bool {
    harness.get_by_role_and_label(Role::Button, BUTTON).accesskit_node().toggled() == Some(Toggled::True)
}

#[test]
fn the_tile_info_button_exists_only_in_uv_tile_projects_and_toggles_the_numbers() {
    let plain = app_with(texturecraft_engine::sample_session(256, 64).unwrap());
    assert!(plain.query_by_role_and_label(Role::Button, BUTTON).is_none(), "no UV tiles, no button");

    let mut harness = tiled_app();
    assert!(harness.state().ui.uv_tile_info && toggled_on(&harness), "numbers and label on to start with");
    harness.get_by_role_and_label(Role::Button, BUTTON).click();
    harness.run_steps(SETTLE_FRAMES);
    assert!(!harness.state().ui.uv_tile_info && !toggled_on(&harness), "hidden after the click");
    harness.get_by_role_and_label(Role::Button, BUTTON).click();
    harness.run_steps(SETTLE_FRAMES);
    assert!(harness.state().ui.uv_tile_info && toggled_on(&harness), "shown again");
}
