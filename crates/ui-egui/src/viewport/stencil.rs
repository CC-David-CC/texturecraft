//! The brush tools' stencil in the 3D view: the image laid over the view with its dashed outline, and the drag that
//! turns, scales or moves it while the stencil key is held.

use craft::behavior::PointerButton;
use craft::host::queue::Priority;
use craft::ui::canvas::{CanvasSpace, ToolPointer};
use craft::ui::primitives::StrokeWidth;
use egui::{Pos2, Rect, Ui, pos2};

use super::paint_tool::tool_acts;
use crate::TextureCraftApp;
use crate::keymap::Mouse;
use crate::thumbs::AppThumbKey;

/// Stencil turn per point of a primary drag (degrees)
const STENCIL_DEGREES_PER_POINT: f32 = 0.4;

/// Step of a Shift + primary drag's turn (degrees)
const STENCIL_SNAP_DEGREES: f32 = 15.0;

/// A full turn (degrees): the stencil's rotation stays in `0..FULL_TURN`
const FULL_TURN: f32 = 360.0;

/// Stencil scale change per point of a secondary drag, as a fraction of the scale
const STENCIL_SCALE_PER_POINT: f32 = 0.005;

/// Smallest and largest stencil scale a secondary drag reaches
const MIN_STENCIL_SCALE: f32 = 0.05;
const MAX_STENCIL_SCALE: f32 = 10.0;

/// Whether the equipped tool's strokes go through the stencil: quick mask strokes never do, so it is not shown or
/// moved then.
pub(crate) fn stencil_applies(app: &TextureCraftApp) -> bool {
    app.session.tool.tool.uses_stencil() && !app.session.quick_mask.editing
}

/// Lays the stencil of the equipped brush tool over the 3D view of `space`, at its opacity, with a dashed outline
/// round the middle copy. Nothing while the tool cannot act, does not paint through the stencil, or has no image;
/// nothing either in a pass before the image's overlay texture is ready.
pub(crate) fn show(app: &TextureCraftApp, ui: &mut Ui, space: &CanvasSpace) {
    if !tool_acts(app) || !stencil_applies(app) {
        return;
    }
    let Some(stencil) = &app.session.tool.stencil else { return };
    let Some(image) = app.session.images.get(&stencil.image) else { return };

    let rect = space.view.rect;
    let side = rect.width().max(rect.height());
    let Some(texture) = app.thumbs.texture(ui.ctx(), &AppThumbKey::stencil(image), side, Priority::VISIBLE) else { return };
    let image_aspect = image.width as f32 / image.height.max(1) as f32;
    let [top_left, top_right, bottom_right, bottom_left] = crate::stencil_sheet::stencil_corners(rect, stencil, image_aspect);

    let outline = [top_left, top_right, bottom_right, bottom_left, top_left];
    space.paint_overlay(ui, |draw, _| {
        // The opacity is the document's own value: the stencil is document content laid over the view, not a themed mark.
        draw.faded(stencil.opacity, |draw| {
            draw.texture_quad([top_left, top_right, bottom_right, bottom_left], texture, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)));
        });
        let line = draw.role(|colors| colors.overlay.stroke);
        draw.dashed(&outline, draw.dashes(), StrokeWidth::Thin, line);
    });
}

/// A drag of the stencil while its hold is down, which the 3D view's tool holds from the press to the release.
// PLAN: vp.A1 names `Gesture::StencilMove` without fields; viewport-w7 holds this value in it (`StencilMove(StencilDrag)`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct StencilDrag {
    /// The pointer at the last applied sample, from which the next sample's travel is measured. A second pass of a
    /// frame brings the same sample, so it adds no travel.
    last: Pos2,
    /// The unsnapped turn of a Shift drag, so slow drags still reach the next step; `None` while Shift is up.
    unsnapped: Option<f32>,
}

/// Starts a stencil drag at `pointer` when the stencil hold is down (the tool's `ToolContext::held_chord`): only while the
/// equipped brush tool can act and paints through a stencil that is set, and only with the primary, secondary or
/// middle button. `None` leaves the press to the tool's other gestures.
pub(crate) fn begin(app: &TextureCraftApp, pointer: &ToolPointer) -> Option<StencilDrag> {
    let moves = tool_acts(app) && stencil_applies(app) && app.session.tool.stencil.is_some();
    let button = matches!(pointer.button, PointerButton::Primary | PointerButton::Secondary | PointerButton::Middle);
    (moves && button).then_some(StencilDrag { last: pointer.pos, unsnapped: None })
}

/// Applies the travel from the last sample to `pointer` in the 3D view of `space`, as the stencil binding the press
/// began (`Bindings::stencil_action`, which Shift switches between the turn and its snap) says: the turn (in
/// `STENCIL_SNAP_DEGREES` steps for the snap), the scale by the horizontal travel, or the move of its centre by the
/// travel over the view's size. A sample where the pointer did not move changes nothing.
pub(crate) fn drag(app: &mut TextureCraftApp, gesture: &mut StencilDrag, pointer: &ToolPointer, space: &CanvasSpace) {
    let delta = pointer.pos - gesture.last;
    gesture.last = pointer.pos;
    if !stencil_applies(app) {
        return;
    }
    let size = space.view.rect.size();
    let Some(stencil) = app.session.tool.stencil.as_mut() else { return };
    let action = app.bindings.stencil_action(pointer.mods.shift);
    if action != Some(Mouse::StencilSnap) {
        gesture.unsnapped = None;
    }
    if delta == egui::Vec2::ZERO {
        return;
    }
    match action {
        Some(Mouse::StencilSnap) => {
            let unsnapped = gesture.unsnapped.unwrap_or(stencil.rotation) + delta.x * STENCIL_DEGREES_PER_POINT;
            gesture.unsnapped = Some(unsnapped);
            stencil.rotation = ((unsnapped / STENCIL_SNAP_DEGREES).round() * STENCIL_SNAP_DEGREES).rem_euclid(FULL_TURN);
        }
        Some(Mouse::StencilRotate) => {
            stencil.rotation = (stencil.rotation + delta.x * STENCIL_DEGREES_PER_POINT).rem_euclid(FULL_TURN);
        }
        Some(Mouse::StencilScale) => {
            stencil.scale = (stencil.scale * (1.0 + delta.x * STENCIL_SCALE_PER_POINT)).clamp(MIN_STENCIL_SCALE, MAX_STENCIL_SCALE);
        }
        Some(Mouse::StencilMove) => {
            stencil.center[0] += delta.x / size.x.max(1.0) * 2.0;
            stencil.center[1] -= delta.y / size.y.max(1.0) * 2.0;
        }
        _ => {}
    }
}

/// The release at `pointer`: its last travel, as [`drag`] applies it. A press released where it began changes
/// nothing.
pub(crate) fn end(app: &mut TextureCraftApp, mut gesture: StencilDrag, pointer: &ToolPointer, space: &CanvasSpace) {
    drag(app, &mut gesture, pointer, space);
}
