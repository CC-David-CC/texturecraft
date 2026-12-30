//! The warp controls of the top tool bar while the selected fill projects through a warp, in place of the tool's own: the transform tool's settings, the warp mode, the gizmo's mode and space, the mirrors and the resets

mod gizmo_mode;
mod gizmo_space;
mod warp_target;
mod warp_toolbar_settings;

use std::ops::RangeInclusive;

use craft::behavior::{IconId, same_in_f32};
use craft::ui::buttons::{IconButton, PopupMark, ToggleButton};
use craft::ui::choice::Segmented;
use craft::ui::contract::{Bind, Entry, Props as _, Show as _, ShowContainer as _, Trigger};
use craft::ui::display::{Divider, Text};
use craft::ui::form::{FieldDecimals, SliderField};
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::popover::Popover;
use craft::ui::runtime::access::PopupKind;
use craft::ui::style::TypeRole;
use egui::Ui;
use serde_json::json;

pub use gizmo_mode::GizmoMode;
pub use gizmo_space::GizmoSpace;
pub use warp_toolbar_settings::WarpToolbarSettings;

use crate::TextureCraftApp;
use crate::i18n::tr;
use texturecraft_engine::core::Projection;
pub(crate) use warp_target::WarpTarget;
use warp_toolbar_settings::{ANGLE_STEPS, GRID_STEPS, MANIPULATOR_SIZES};

/// The gizmo mode buttons: mode, catalog icon id, label
const MODES: [(GizmoMode, &str, &str); 4] = [
    (GizmoMode::Move, "move", "Move"),
    (GizmoMode::Rotate, "refresh", "Rotate"),
    (GizmoMode::Scale, "corners_out", "Scale"),
    (GizmoMode::PlaceOnSurface, "arrow_line_down", "Place on surface"),
];

/// The warp modes the bar lists; only the first works until the warp has a grid of vertices
const WARP_MODES: [&str; 5] = ["Transform warp", "Edit vertices", "Split both directions", "Split horizontally", "Split vertically"];

/// Why the warp modes past the first and the vertex reset are greyed out
const NEEDS_GRID: &str = "Needs the warp grid, which is not available yet";

/// The translation of `key`, which a framework label takes without copying it
fn word(key: &'static str) -> &'static str {
    tr(key)
}

/// The warp controls of the top tool bar, left to right
pub(crate) fn controls(app: &mut TextureCraftApp, ui: &mut Ui, target: WarpTarget) {
    // The only tool there is, so it stays on
    IconButton::new(IconId::new("bounding_box")).label(word("Transform tool")).tooltip(word("Transform tool")).selected(true).show(ui);
    manipulator_settings(app, ui);
    warp_mode(ui);
    Divider::vertical().show(ui);

    gizmo_mode(app, ui);
    gizmo_space(app, ui);
    Divider::vertical().show(ui);

    mirrors(app, ui, &target);
    resets(app, ui, &target);
}

/// An icon button that opens a menu of choices; its value is the row `current`
fn choice_button(ui: &mut Ui, icon: &'static str, label: &'static str, current: &'static str) -> egui::Response {
    IconButton::new(IconId::new(icon))
        .label(word(label))
        .popup(PopupKind::Menu)
        .popup_mark(PopupMark::Menu)
        .choice(word(current))
        .tooltip(word(current))
        .show(ui)
        .response
}

/// The gizmo mode: which handles the frame shows
fn gizmo_mode(app: &mut TextureCraftApp, ui: &mut Ui) {
    let entries: Vec<Entry<GizmoMode>> = MODES.into_iter().map(|(mode, icon, label)| Entry::new(mode, word(label)).icon(IconId::new(icon))).collect();
    Segmented::new(word("Gizmo mode"), Bind::bound(&mut app.ui.warp_toolbar.mode), &entries).show(ui);
}

/// The settings popover of the transform tool: the gizmo's size and the steps its drags snap to
fn manipulator_settings(app: &mut TextureCraftApp, ui: &mut Ui) {
    let button = IconButton::new(IconId::new("settings"))
        .label(word("Manipulator settings"))
        .popup(PopupKind::Dialog)
        .popup_mark(PopupMark::Menu)
        .tooltip(word("Manipulator settings"))
        .show(ui);

    Popover::new(word("Manipulator settings"), Bind::kept()).overlay(|overlay| overlay.opened_by(&button.response, Trigger::Click)).show(ui, |ui, _| {
        Text::new(word("MANIPULATOR SETTINGS")).role(TypeRole::SectionCaption).show(ui);

        let settings = &mut app.ui.warp_toolbar;
        step_field(ui, "Manipulator size", &mut settings.manipulator_size, MANIPULATOR_SIZES, 2, None);
        step_field(ui, "Grid steps", &mut settings.grid_steps, GRID_STEPS, 2, Some("Hold Ctrl while dragging to move in these steps"));
        step_field(ui, "Angle steps", &mut settings.angle_steps, ANGLE_STEPS, 0, Some("Hold Ctrl while dragging to turn in these steps"));
    });
}

/// One slider field over a saved `f32`: the field binds `f64`, and the saved value is written only when the edit moves it
fn step_field(ui: &mut Ui, label: &'static str, value: &mut f32, range: RangeInclusive<f32>, decimals: usize, tooltip: Option<&'static str>) {
    let range = f64::from(*range.start())..=f64::from(*range.end());
    let mut field = SliderField::new(word(label), Bind::given(f64::from(*value)), range).field_decimals(FieldDecimals::Fixed(decimals));
    if let Some(tooltip) = tooltip {
        field = field.tooltip(word(tooltip));
    }

    let output = field.show(ui);
    if let Some(&proposed) = output.value()
        && !same_in_f32(proposed, f64::from(*value))
    {
        *value = proposed as f32;
    }
}

/// The warp mode list: Transform warp works; the others wait for the warp grid
fn warp_mode(ui: &mut Ui) {
    let button = choice_button(ui, "frame_corners", "Warp mode", WARP_MODES[0]);
    Menu::new(word("Warp mode")).opened_by(&button, Trigger::Press).show(ui, |ui, _| {
        for (index, label) in WARP_MODES.into_iter().enumerate() {
            let row = MenuItem::new(word(label)).radio_mark(index == 0).id_salt(index);
            if index > 0 {
                row.disabled_reason(word(NEEDS_GRID)).show(ui);
            } else {
                row.show(ui);
            }
        }
    });
}

/// Object space or World space: the directions the move arrows follow
fn gizmo_space(app: &mut TextureCraftApp, ui: &mut Ui) {
    let spaces = [(GizmoSpace::Object, "cube", "Object space"), (GizmoSpace::World, "globe", "World space")];
    let current = app.ui.warp_toolbar.space;
    let (_, icon, current_label) = *spaces.iter().find(|(space, ..)| *space == current).unwrap_or(&spaces[0]);
    let button = choice_button(ui, icon, "Space", current_label);

    let mut chosen = None;
    Menu::new(word("Space")).opened_by(&button, Trigger::Press).show(ui, |ui, _| {
        for (at, (space, _, label)) in spaces.into_iter().enumerate() {
            if MenuItem::new(word(label)).radio_mark(current == space).id_salt(at).show(ui).ran {
                chosen = Some(space);
            }
        }
    });

    if let Some(space) = chosen {
        app.ui.warp_toolbar.space = space;
    }
}

/// The two mirror toggles: the image flipped left to right and top to bottom inside the frame
fn mirrors(app: &mut TextureCraftApp, ui: &mut Ui, target: &WarpTarget) {
    for (axis, icon, label, field) in [(0, "flip_horizontal", "Mirror horizontally", "flipU"), (1, "flip_vertical", "Mirror vertically", "flipV")] {
        let flipped = target.flip[axis];
        let output = ToggleButton::new(word(label), Bind::given(flipped)).icon(IconId::new(icon)).icon_only().tooltip(word(label)).show(ui);
        if let Some(&flip) = output.value() {
            let mut fields = json!({});
            fields[field] = json!(flip);
            app.run("layer.decal.set", target.params(fields));
        }
    }
}

/// The reset list: the frame back around the mesh, or the corners back on the frame
fn resets(app: &mut TextureCraftApp, ui: &mut Ui, target: &WarpTarget) {
    let button =
        IconButton::new(IconId::new("reset")).label(word("Reset")).popup(PopupKind::Menu).popup_mark(PopupMark::Menu).tooltip(word("Reset")).show(ui).response;
    let mut command = None;
    Menu::new(word("Reset")).opened_by(&button, Trigger::Press).show(ui, |ui, _| {
        if MenuItem::new(word("Reset warp transform")).id_salt(0).show(ui).ran {
            command = Some(("layer.fill.resetFrame", json!({"keepCorners": true})));
        }
        if MenuItem::new(word("Reset all vertices")).id_salt(1).show(ui).ran {
            command = Some(("layer.fill.projection", json!({"warpCorners": Projection::FRAME_CORNERS})));
        }

        // Vertices cannot be selected before the warp has a grid
        MenuItem::new(word("Reset selected vertices")).id_salt(2).disabled_reason(word(NEEDS_GRID)).show(ui);
    });

    if let Some((id, fields)) = command {
        app.run(id, target.params(fields));
    }
}

#[cfg(test)]
mod tests {
    use egui::accesskit::Role;
    use egui::{Modifiers, Pos2, vec2};
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use serde_json::json;
    use texturecraft_engine::core::Projection;
    use texturecraft_engine::geom::glam::{Vec2, Vec3};

    use super::*;
    use crate::frame_gizmo::FrameGrab;
    use crate::frame_gizmo::tests::{drag, fill_app, gizmo, grab_at, projection};
    use crate::projection_gizmo::Gizmo;

    fn click_label(harness: &mut Harness<'_, TextureCraftApp>, label: &str) {
        harness.get_by_label(label).click();
        harness.run_steps(2);
    }

    /// Picks the gizmo mode `label`: an option of the bar's mode strip, not the Fill section's Scale row of the same name
    fn pick_mode(harness: &mut Harness<'_, TextureCraftApp>, label: &str) {
        harness.get_by_role_and_label(Role::RadioButton, label).click();
        harness.run_steps(2);
    }

    /// Opens the menu button `opener` (of `role`) and picks its row `row`
    fn pick(harness: &mut Harness<'_, TextureCraftApp>, role: Role, opener: &str, row: &str) {
        harness.get_by_role_and_label(role, opener).click();
        harness.run_steps(2);
        click_label(harness, row);
    }

    /// The warp's frame and corners
    fn warp_parts(harness: &Harness<'_, TextureCraftApp>, layer: texturecraft_engine::core::LayerId) -> (texturecraft_engine::core::Decal, [[f32; 2]; 4]) {
        let Projection::Warp { frame, corners, .. } = projection(harness, layer) else { panic!("a warp") };
        (frame, corners)
    }

    #[test]
    fn the_bar_shows_for_a_warp_fill_only() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (mut harness, layer) = fill_app("warp");

        assert!(harness.query_by_label("Transform tool").is_some());

        harness.state_mut().run("layer.fill.projection", json!({"layer": layer.0, "projection": "planar"}));
        harness.run_steps(2);

        assert!(harness.query_by_label("Transform tool").is_none(), "a planar frame has no warp tools");
        assert!(gizmo(&harness).handles().iter().all(|(grab, ..)| *grab != FrameGrab::Place), "a planar frame has no Place on surface");
    }

    #[test]
    fn each_mode_offers_only_its_handles() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (mut harness, _) = fill_app("warp");
        let start = gizmo(&harness);
        pick_mode(&mut harness, "Rotate");
        let ring = gizmo(&harness).ring.expect("a frame facing the camera shows its ring");
        let ring_point = *ring.iter().max_by(|first, second| first.y.total_cmp(&second.y)).unwrap();
        let handles: [(FrameGrab, Pos2, GizmoMode); 4] = [
            (FrameGrab::Slide, start.center, GizmoMode::Move),
            (FrameGrab::Axis(0), start.arrows[0].unwrap(), GizmoMode::Move),
            (FrameGrab::Turn, ring_point, GizmoMode::Rotate),
            (FrameGrab::Side(1), start.sides[1], GizmoMode::Scale),
        ];

        for (_, _, label) in MODES {
            pick_mode(&mut harness, label);
            let shown = gizmo(&harness);
            let mode = shown.tools.unwrap().mode;
            let offers = |grab: FrameGrab, at: Pos2| grab_at(&shown, at) == Some(grab);

            for (grab, at, offered_in) in handles {
                assert_eq!(offers(grab, at), mode == offered_in, "{grab:?} in {mode:?}");
            }

            assert!(offers(FrameGrab::Corner(1), shown.corners[1]), "a warp's corners stay in {mode:?}");
        }
    }

    #[test]
    fn place_on_surface_puts_the_frame_where_the_pointer_touches_the_model() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (mut harness, layer) = fill_app("warp");
        let rect = harness.state().viewport_rect;
        let middle = crate::viewport::project(harness.state(), rect, Vec3::ZERO).unwrap();
        let (from, onto) = (middle + vec2(30.0, 20.0), middle + vec2(-60.0, -40.0));
        let steps = harness.state().session.history_labels().len();
        let (before, corners_before) = warp_parts(&harness, layer);
        click_label(&mut harness, "Place on surface");

        drag(&mut harness, from, onto, Modifiers::NONE);

        let (placed, corners) = warp_parts(&harness, layer);
        let on_view = onto - rect.min;
        let hit = harness.state().session.pick(Vec2::new(on_view.x, on_view.y), harness.state().session.viewport).expect("the model is under the pointer");
        assert!(Vec3::from(placed.center).distance(hit.pos) < 1e-2, "the frame centre sits at the surface hit: {:?} {:?}", placed.center, hit.pos);
        assert!(Vec3::from(placed.normal).dot(hit.nrm) > 0.99, "the frame faces along the surface normal");
        assert_eq!((placed.size, placed.rotation, corners), (before.size, before.rotation, corners_before), "its size, rotation and corners stay");
        assert_eq!(harness.state().session.history_labels().len(), steps + 1, "one undo step per drag");

        // Past the model's edge the frame waits where it last touched it
        drag(&mut harness, onto, rect.left_bottom() + vec2(10.0, -10.0), Modifiers::NONE);

        let (waiting, _) = warp_parts(&harness, layer);
        assert!((Vec3::from(waiting.center).length() - 1.0).abs() < 0.05, "still on the ball: {:?}", waiting.center);
    }

    #[test]
    fn place_on_surface_keeps_a_warp_on_its_own_texture_set() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mesh = texturecraft_engine::geom::primitives::material_ball().unwrap();
        let session = texturecraft_engine::Session::new_project("Warp placement", mesh, "builtin:material_ball", None, 128).unwrap();
        let mut harness = Harness::builder()
            .with_size(vec2(1600.0, 960.0))
            .with_context_setup(crate::framework::install_headless)
            .build_eframe(|context| TextureCraftApp::new(context, session));
        let layer = harness.state_mut().run("layer.add.fill", json!({})).unwrap()["layer"].as_u64().unwrap();
        harness.state_mut().run("layer.fill.projection", json!({"layer": layer, "projection": "warp"})).unwrap();
        harness.run_steps(2);
        click_label(&mut harness, "Place on surface");

        let app = harness.state();
        let rect = app.viewport_rect;
        let frame = gizmo(&harness);
        let place =
            frame.handles().into_iter().find(|(grab, ..)| *grab == FrameGrab::Place).map(|(_, shape, _)| shape).expect("Place on surface offers its handle");
        let on_other_set = |point: Pos2| {
            let local = point - rect.min;
            app.session.texture_set_at(Vec2::new(local.x, local.y), app.session.viewport).is_some_and(|set| set != app.session.ts())
        };
        let movement = vec2(12.0, 0.0);
        let rows = (0..rect.height() as usize).step_by(8);
        let columns = (0..rect.width() as usize).step_by(8);
        let mut candidates = rows.flat_map(|y| columns.clone().map(move |x| rect.min + vec2(x as f32, y as f32)));
        let from = candidates
            .find(|point| place.hit(*point) && (0..=4).all(|step| on_other_set(*point + movement * (step as f32 / 4.0))))
            .expect("a drag entirely on the material ball's other set");
        let layer = frame.layer;
        let before = projection(&harness, layer);
        let steps = app.session.history_labels().len();

        drag(&mut harness, from, from + movement, Modifiers::NONE);

        assert_eq!(projection(&harness, layer), before, "the foreign surface must not take the warp");
        assert_eq!(harness.state().session.history_labels().len(), steps);
    }

    #[test]
    fn world_space_arrows_ignore_the_frames_turn() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (mut harness, layer) = fill_app("warp");
        let turn = |harness: &mut Harness<'_, TextureCraftApp>| {
            harness.state_mut().run("layer.decal.set", json!({"layer": layer.0, "rotation": 30}));
            harness.run_steps(2);
        };
        let arrow = |harness: &Harness<'_, TextureCraftApp>| {
            let shown = gizmo(harness);
            (shown.arrows[0].unwrap() - shown.center).normalized()
        };
        let frame_arrow = arrow(&harness);
        turn(&mut harness);

        assert!(arrow(&harness).dot(frame_arrow) < 0.95, "an object space arrow turns with the frame");

        harness.state_mut().run("layer.decal.set", json!({"layer": layer.0, "rotation": 0}));
        pick(&mut harness, Role::ComboBox, "Space", "World space");
        let world_arrow = arrow(&harness);
        turn(&mut harness);

        assert!(arrow(&harness).dot(world_arrow) > 0.999, "a world space arrow stays on its world axis");
    }

    #[test]
    fn holding_ctrl_moves_in_whole_grid_steps() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (mut harness, layer) = fill_app("warp");
        let grid_step = harness.state().ui.warp_toolbar.grid_step();
        let start = gizmo(&harness);
        let tip = start.arrows[0].unwrap();
        let along = (tip - start.center).normalized();

        // On macOS Ctrl is independent of the platform Command modifier
        drag(&mut harness, tip, tip + along * 37.0, Modifiers::CTRL);

        let (frame, _) = warp_parts(&harness, layer);
        let steps = frame.offset[0] / grid_step;
        assert!(frame.offset[0].abs() > 1e-3 && (steps - steps.round()).abs() < 1e-3, "moved by whole steps of {grid_step}: {:?}", frame.offset);
    }

    #[test]
    fn the_mirror_and_reset_buttons_edit_the_warp_in_one_undo_step_each() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (mut harness, layer) = fill_app("warp");

        let (fitted, _) = warp_parts(&harness, layer);
        let pulled = [[-0.5, 0.5], [0.9, 0.9], [0.5, -0.5], [-0.5, -0.5]];
        harness.state_mut().run("layer.fill.projection", json!({"layer": layer.0, "warpCorners": pulled}));
        harness.state_mut().run("layer.decal.set", json!({"layer": layer.0, "rotation": 30}));
        harness.run_steps(2);
        let steps = harness.state().session.history_labels().len();

        click_label(&mut harness, "Mirror horizontally");

        assert_eq!(warp_parts(&harness, layer).0.flip, [true, false]);

        click_label(&mut harness, "Mirror vertically");
        click_label(&mut harness, "Mirror horizontally");

        assert_eq!(warp_parts(&harness, layer).0.flip, [false, true], "each button toggles its own direction");
        assert_eq!(harness.state().session.history_labels().len(), steps + 3);

        pick(&mut harness, Role::Button, "Reset", "Reset warp transform");

        let (frame, corners) = warp_parts(&harness, layer);
        assert_eq!((frame, corners), (fitted, pulled), "the frame goes back and the corners stay");

        pick(&mut harness, Role::Button, "Reset", "Reset all vertices");

        assert_eq!(warp_parts(&harness, layer).1, Projection::FRAME_CORNERS);
        assert_eq!(harness.state().session.history_labels().len(), steps + 5);
    }
}
