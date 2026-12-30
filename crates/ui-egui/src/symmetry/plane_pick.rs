//! Placing the symmetry planes by clicking the model: the next press sets the offsets so the planes pass through the pressed point

use craft::behavior::{Cursor, CursorIcon};
use craft::keymap::Mods;
use craft::ui::primitives::{Draw, HAlign, TextRun};
use craft::ui::style::TypeRole;
use egui::{Pos2, Rect, pos2, vec2};
use texturecraft_engine::geom::glam::{Vec2, Vec3};

use super::movable_axes;
use crate::TextureCraftApp;
use crate::i18n::tr;

/// Distance from the view's top edge to the hint (points)
const HINT_INSET: f32 = 12.0;

/// What the view says while picking
const HINT: &str = "Click the model to place the symmetry plane there (Esc cancels)";

/// The offsets that put the movable planes and axes through `point`, the others unchanged, kept inside the mesh bounds like the sliders
pub(crate) fn offsets_through(symmetry: &texturecraft_engine::paint::Symmetry, bounds: (Vec3, Vec3), point: Vec3) -> [f32; 3] {
    let center = (bounds.0 + bounds.1) * 0.5;
    let half_extent = (bounds.1 - bounds.0) * 0.5;
    let movable = movable_axes(symmetry);
    let mut offset = symmetry.offset;
    for axis in 0..3 {
        if movable[axis] {
            offset[axis] = (point[axis] - center[axis]).clamp(-half_extent[axis], half_extent[axis]);
        }
    }

    offset
}

/// Whether picking is on. A pick that can no longer act ends here: outside the Painting mode (the settings popover
/// lives there) or with no plane or axis that can move
pub(crate) fn armed(app: &mut TextureCraftApp) -> bool {
    if !app.picking_symmetry_plane {
        return false;
    }

    if app.ui.mode != crate::state::Mode::Painting || !movable_axes(&app.session.tool.brush.symmetry).contains(&true) {
        app.picking_symmetry_plane = false;
        return false;
    }

    true
}

/// A click at `pos` (screen points) while picking: on the model it places the planes there and ends picking; off the
/// model picking stays on. Returns whether picking owns the click, so nothing paints under it. A camera gesture
/// leaves the planes where they are and is not owned by picking. The tool calls it for a primary-button release with no
/// drag only, so a press that turns into a drag picks nothing
pub(crate) fn press(app: &mut TextureCraftApp, pos: Pos2, mods: Mods) -> bool {
    if !armed(app) {
        return false;
    }
    // A press that is a camera gesture under the user's mouse bindings navigates instead of placing the planes
    if crate::viewport::navigation_chord(&app.bindings, craft::behavior::PointerButton::Primary, mods).is_some() {
        return false;
    }

    let view = app.viewport_rect;
    let local = Vec2::new(pos.x - view.left(), pos.y - view.top());
    if let Some(hit) = app.session.pick(local, app.session.viewport) {
        let offset = offsets_through(&app.session.tool.brush.symmetry, app.session.mesh.bounds(), hit.pos);
        app.run("tool.brush", serde_json::json!({"symmetryOffset": offset}));
        app.picking_symmetry_plane = false;
    }

    true
}

/// The pointer while picking
pub(crate) fn cursor() -> Cursor {
    Cursor::System(CursorIcon::Crosshair)
}

/// The hint along the top of the view `rect` while picking, in the view's text ink
pub(crate) fn paint_hint(draw: &Draw, rect: Rect) {
    let run = TextRun::new(tr(HINT)).role(TypeRole::Body).align(HAlign::Center);
    let height = draw.layout(&run, rect.width()).size().y;
    let line = Rect::from_min_size(pos2(rect.left(), rect.top() + HINT_INSET), vec2(rect.width(), height));
    draw.text_on_line(line, &run, TypeRole::Body);
}

#[cfg(test)]
mod tests {
    use texturecraft_engine::paint::Symmetry;

    use super::*;

    #[test]
    fn only_the_movable_axes_move_and_stay_inside_the_mesh() {
        let bounds = (Vec3::new(0.0, 0.0, 0.0), Vec3::new(2.0, 4.0, 6.0));
        let symmetry = Symmetry { x: true, z: true, offset: [0.0, 0.25, 0.0], ..Symmetry::default() };

        let offset = offsets_through(&symmetry, bounds, Vec3::new(1.5, 3.0, 9.0));

        assert_eq!(offset, [0.5, 0.25, 3.0], "x is picked minus center, y is untouched, z is clamped to the mesh");
    }

    /// Escape closes an open colour popover first and leaves Pick point armed; the next Escape cancels Pick point
    #[test]
    fn escape_closes_an_open_colour_picker_before_it_cancels_pick_point() {
        use egui_kittest::kittest::Queryable;

        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (mut harness, _) = crate::frame_gizmo::tests::fill_app("triplanar");
        // The popover's picker carries the screen sample button (the bar's own eyedropper is named "Pick color")
        let popover_open = |harness: &egui_kittest::Harness<'_, TextureCraftApp>| {
            harness.query_by_role_and_label(egui::accesskit::Role::Button, "Sample color from the screen").is_some()
        };
        harness.state_mut().session.tool.brush.symmetry.x = true;
        harness.get_by_role_and_label(egui::accesskit::Role::Tab, "Material").click();
        harness.run_steps(25);
        assert!(!popover_open(&harness), "no popover is open before the colour bar is clicked");
        harness.get_by_role_and_label(egui::accesskit::Role::ColorWell, "Base color").click();
        harness.run_steps(2);
        assert!(popover_open(&harness), "the colour popover is open");
        harness.state_mut().picking_symmetry_plane = true;
        harness.run_steps(1);

        harness.key_press(egui::Key::Escape);
        harness.run_steps(2);
        assert!(!popover_open(&harness), "Escape closed the colour popover");
        assert!(harness.state().picking_symmetry_plane, "and left Pick point armed");

        harness.key_press(egui::Key::Escape);
        harness.run_steps(2);
        assert!(!harness.state().picking_symmetry_plane, "the next Escape cancels Pick point");
    }
}
