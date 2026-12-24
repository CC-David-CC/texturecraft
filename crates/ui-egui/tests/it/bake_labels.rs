//! Baking mode's drop-downs carry their visible labels, and the Baking Visualization card its icons (#1402)

use craft::ui::contract::tooltip::DELAY;
use egui::{Rect, Role, Shape};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use texturecraft_engine::Session;
use texturecraft_engine::geom::primitives;
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::state::Mode;

/// A plane in Bake mode with the Ambient Occlusion map selected, so Mesh Map Settings shows its drop-downs
fn ambient_occlusion_settings() -> Harness<'static, TextureCraftApp> {
    let mesh = primitives::builtin("plane").unwrap();
    let session = Session::new_project("t", mesh, "builtin:plane", None, 128).unwrap();
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 1400.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|context| TextureCraftApp::new(context, session));
    harness.state_mut().ui.prefs.language = "en".into();
    harness.state_mut().ui.mode = Mode::Baking;
    harness.run_steps(4);
    harness.get_by_role_and_label(Role::ListItem, "Ambient Occlusion").click();
    harness.run_steps(4);
    // The pointer leaves the list, so no row's hover shows what the test looks for
    harness.hover_at(egui::pos2(1590.0, 1390.0));
    harness.run_steps(2);
    harness
}

/// Whether the last frame painted the text `text` clear of `except`, and shown in full
fn paints_text_outside(harness: &Harness<'_, TextureCraftApp>, text: &str, except: Rect) -> bool {
    harness.output().shapes.iter().any(|clipped| match &clipped.shape {
        Shape::Text(shape) => {
            let bounds = shape.visual_bounding_rect();
            // Beside the drop-down, not over any of it, and inside the clip it paints in, not cut away by it
            shape.galley.text() == text && !except.intersects(bounds) && clipped.clip_rect.contains_rect(bounds)
        }
        _ => false,
    })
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
fn the_ambient_occlusion_drop_downs_show_their_labels_beside_them() {
    let harness = ambient_occlusion_settings();
    for name in ["Distribution", "Ignore Backface", "Self Occlusion", "Attenuation"] {
        let select = harness.get_by_role_and_label(Role::ComboBox, name).rect();
        assert!(paints_text_outside(&harness, name, select), "{name} is printed beside its drop-down, not only its hidden name");
    }
}

#[test]
fn the_baking_visualization_eye_and_resets_draw_their_icons_and_its_help_waits_behind_an_info_icon() {
    let harness = ambient_occlusion_settings();
    for name in ["Hide Baking Meshes", "Reset Cage"] {
        let rect = harness.get_by_label(name).rect();
        assert!(draws_a_glyph_in(&harness, rect), "{name} draws its icon in {rect:?}");
    }
    let help = "Only the cage and the high poly meshes of the selected texture set show.";
    assert!(harness.query_by_label(help).is_none(), "the help is not printed in the card");
    let check = harness.query_all_by_label("Show for Selected Texture Set Only").find(|node| node.accesskit_node().role() == Role::CheckBox);
    let described = check.as_ref().and_then(|node| node.accesskit_node().description().map(|text| text.to_string()));
    assert_eq!(described.as_deref(), Some(help), "the checkbox gives its help on focus, without a hover");
    let info = harness.get_by_label("About Show for Selected Texture Set Only").rect();
    assert!(draws_a_glyph_in(&harness, info), "the info icon draws in {info:?}");
}

#[test]
fn keyboard_focus_on_show_for_selected_texture_set_only_shows_its_help() {
    let mut harness = ambient_occlusion_settings();
    let help = "Only the cage and the high poly meshes of the selected texture set show.";
    let painted = |harness: &Harness<'_, TextureCraftApp>| {
        harness.output().shapes.iter().any(|clipped| matches!(&clipped.shape, Shape::Text(shape) if shape.galley.text() == help))
    };
    assert!(!painted(&harness), "the help waits until asked for");
    harness
        .query_all_by_label("Show for Selected Texture Set Only")
        .find(|node| node.accesskit_node().role() == Role::CheckBox)
        .expect("the check box")
        .focus();
    // Tab off and back with Shift+Tab: focus arrives by the keyboard, as a Tab user's does
    harness.run_steps(2);
    harness.key_press(egui::Key::Tab);
    harness.run_steps(2);
    harness.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Tab);
    // The pointer stays away; focus rests past the tooltip delay
    harness.run_steps((DELAY * 60.0).ceil() as usize + 4);
    assert!(painted(&harness), "focus on the check box shows its help, as a rest of the pointer on the info icon does");
}
