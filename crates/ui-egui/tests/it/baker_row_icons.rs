//! The Mesh Map Bakers row of the selected map shows its buttons' icons without the pointer over it (#1401)

use egui::{Rect, Shape};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::json;
use texturecraft_engine::geom::primitives;
use texturecraft_engine::{Session, execute};
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::state::Mode;

/// A plane in Bake mode with its position and ID maps baked, so ID, the first checked map, is the selected row
fn baking() -> Harness<'static, TextureCraftApp> {
    let mesh = primitives::builtin("plane").unwrap();
    let mut session = Session::new_project("t", mesh, "builtin:plane", None, 128).unwrap();
    execute(&mut session, "bake.run", &json!({ "resolution": 64, "maps": ["position", "id"], "dilation": 0 })).unwrap();

    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 1000.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|context| TextureCraftApp::new(context, session));
    harness.state_mut().ui.prefs.language = "en".into();
    harness.state_mut().ui.mode = Mode::Baking;
    harness.run_steps(4);
    harness
}

/// Whether the last frame drew anything inside `rect` besides plain rectangles: a button's icon
fn draws_a_glyph_in(harness: &Harness<'_, TextureCraftApp>, rect: Rect) -> bool {
    harness.output().shapes.iter().any(|clipped| {
        !matches!(clipped.shape, Shape::Rect(_) | Shape::Noop) && {
            let bounds = clipped.shape.visual_bounding_rect();
            bounds.is_positive() && rect.expand(1.0).contains_rect(bounds)
        }
    })
}

#[test]
fn the_selected_rows_bake_and_auto_rebake_buttons_show_their_icons_without_hover() {
    let harness = baking();
    for name in ["Bake ID Only", "Auto-rebake ID"] {
        let rect = harness.get_by_label(name).rect();
        assert!(draws_a_glyph_in(&harness, rect), "{name} draws its icon in {rect:?}, not a blank square");
    }
}
