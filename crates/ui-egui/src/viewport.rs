//! The 3D viewport and the 2D UV view: navigation, painting input, brush cursor and the GPU
//! callbacks that render them.

use egui::Ui;
use texturecraft_engine::ViewMode;
use texturecraft_render::SetHighlight;

use crate::TextureCraftApp;

mod brush_adjust;
mod brush_cursor;
mod closed_viewport_callback;
pub(crate) mod furniture;
mod layout;
mod material_priority;
mod navigate;
mod paint_tool;
pub(crate) mod path_overlay;
mod stencil;
mod sync;
mod view_2d;
mod view_3d;

use sync::set_highlight;

pub(crate) use layout::central;
pub use layout::{VIEW_2D, VIEW_3D};
pub(crate) use material_priority::MaterialPriority;
pub(crate) use navigate::{DRAG_ZOOM_PER_POINT, ORBIT_RADIANS_PER_POINT, chord as navigation_chord};
pub(crate) use paint_tool::{Held, ViewportToolState, takes_before_gizmo};
pub(crate) use stencil::stencil_applies;
pub(crate) use view_3d::{orbit, project, view_ray};

/// The texture set a shelf material or image dragged over the 3D view `response` would drop on, its edges drawn in the accent color
fn drop_highlight(app: &TextureCraftApp, ui: &Ui, response: &egui::Response) -> Option<SetHighlight> {
    let set = crate::shelf_drop::set_under_drag(app, ui, response.rect)?;

    Some(set_highlight(ui, set))
}

/// Whether the open project's active texture set is a UV tile set
pub(crate) fn uv_tile_project(app: &TextureCraftApp) -> bool {
    app.session.project_open && app.session.doc.project.texture_sets.get(app.session.ts()).is_some_and(|set| set.tile_grid().is_some())
}

/// What bake mode's 3D view draws besides the low poly (nothing in the other modes)
fn bake_visualization(app: &TextureCraftApp) -> Option<texturecraft_render::BakeVisualization> {
    // Setup meshes can cover the low-poly map preview; keep the switches for when setup resumes
    if app.ui.mode != crate::state::Mode::Baking || app.session.bake_preview_takes_view() {
        return None;
    }

    let mut visualization = app.ui.bake_visualization.visualization(app.session.ts());
    visualization.matching_error.shown &= crate::bake_mode::matching_error_applies(&app.session);
    Some(visualization)
}

/// Whether Bake mode's view list has Neutral Material picked: the 3D view lights the mesh with the neutral material and
/// the 2D view shows flat grey, unless a bake's live preview takes the view
pub(crate) fn neutral_shown(app: &TextureCraftApp) -> bool {
    app.ui.mode == crate::state::Mode::Baking
        && app.session.view == ViewMode::Material
        && app.ui.bake_visualization.neutral_shown
        && !app.session.bake_preview_takes_view()
}

#[cfg(test)]
mod tests {
    use texturecraft_engine::core::BakedMap;

    use super::*;

    #[test]
    fn live_bake_preview_hides_setup_overlays_and_restores_their_preferences() {
        // Hold the language lock while drawing the harness
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = texturecraft_engine::sample_session(256, 64).unwrap();
        let mut harness = egui_kittest::Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .build_eframe(|context| TextureCraftApp::new(context, session));
        let app = harness.state_mut();
        app.ui.mode = crate::state::Mode::Baking;
        let before = bake_visualization(app).unwrap();

        assert!(before.high_poly.shown && before.cage_shown());

        app.start_bake(vec![0]);

        assert!(bake_visualization(app).is_none(), "setup overlays must not obscure the finished map");
        for show in [texturecraft_engine::PreviewShow::Pin(BakedMap::Normal), texturecraft_engine::PreviewShow::Material] {
            app.session.bake_preview_show(show).unwrap();
            assert!(bake_visualization(app).is_none());
        }

        app.cancel_bake();

        assert_eq!(bake_visualization(app), Some(before));
    }

    #[test]
    fn the_automatic_cage_shows_no_matching_error() {
        let session = texturecraft_engine::sample_session(256, 64).unwrap();
        let mut harness = egui_kittest::Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .build_eframe(|context| TextureCraftApp::new(context, session));
        let app = harness.state_mut();
        app.ui.mode = crate::state::Mode::Baking;
        assert!(bake_visualization(app).unwrap().matching_error.shown);

        app.session.doc.project.texture_sets[0].bake.cage.kind = texturecraft_engine::core::CageType::Automatic;

        assert!(!bake_visualization(app).unwrap().matching_error.shown);
        assert!(app.ui.bake_visualization.matching_error.shown, "the switch keeps its state for the other cage types");
    }
}
