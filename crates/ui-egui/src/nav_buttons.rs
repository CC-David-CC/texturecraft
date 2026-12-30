//! Orbit, pan and zoom buttons in the corner of the 3D and 2D views. Pressing one with the primary button (mouse or pen tip) and
//! dragging moves the view like the mouse shortcuts do, without painting, so a pen and tablet can navigate without a keyboard or wheel.

use crate::TextureCraftApp;
use crate::i18n::tr;
pub use crate::nav_button::NavButton;
pub use crate::nav_view::NavView;
use crate::viewport::DRAG_ZOOM_PER_POINT;
use craft::behavior::canvas::zoom;
use craft::behavior::kurbo::Size;
use craft::behavior::{CanvasView, GesturePhase};
use craft::ui::canvas_controls::{NavColumn, NavColumnButton, NavColumnOutput, NavDrag};
use craft::ui::layout::Placed;

/// The 2D zoom a drag changes per point, as an exponent: four wheel steps of 0.002 per point, a gesture speed. The
/// exponential keeps a long drag down from turning the zoom's sign.
const UV_DRAG_ZOOM_PER_POINT: f32 = 0.008;

/// The column of buttons of `view` for the view's furniture; `None` while the buttons are hidden. A drag on a
/// button comes back in `out` after the furniture is arranged, for [`apply`].
pub(crate) fn placed<'c>(app: &'c TextureCraftApp, view: NavView, out: &'c mut Option<NavColumnOutput>) -> Option<Placed<'c>> {
    if !app.ui.nav_buttons {
        return None;
    }
    // Owned: `Placed` keeps the column past this function
    let (zoom_axis, invert_zoom) = (app.ui.prefs.zoom_axis, view == NavView::Scene && app.ui.prefs.zoom_inverse);
    let buttons: Vec<NavColumnButton> =
        view.buttons().iter().map(|button| NavColumnButton::new(button.icon(), tr(button.tooltip(zoom_axis, invert_zoom)))).collect();
    Some(Placed::with_output(("nav_buttons", view), NavColumn::new(tr("Navigation"), buttons), out))
}

/// Moves the view by a pass's drag on `button`, at the speeds and in the directions of the mouse shortcuts. `canvas` is
/// the 2D pane's view; the 3D pane has none and moves the session camera. The pass that begins the drag moves the
/// view by its own movement too, as the views' own drags do; a release or cancel moves nothing.
pub(crate) fn apply(app: &mut TextureCraftApp, view: NavView, button: NavButton, drag: NavDrag, canvas: Option<&mut CanvasView>, pixels_per_point: f32) {
    if !matches!(drag.phase, GesturePhase::Begin | GesturePhase::Update) || drag.delta == egui::Vec2::ZERO {
        return;
    }
    let delta = drag.delta;
    match (view, button, canvas) {
        (NavView::Scene, NavButton::Orbit, _) => crate::viewport::orbit(app, delta),
        (NavView::Scene, NavButton::Pan, _) => {
            let height = app.viewport_rect.height();
            app.session.camera.pan(delta.x / height, delta.y / height);
        }
        (NavView::Scene, NavButton::Zoom, _) => {
            // A pending glide would restore its own distance on the next frame
            app.camera_glide = None;
            app.session.camera.zoom(app.ui.prefs.drag_zoom_in(delta) * DRAG_ZOOM_PER_POINT);
        }
        // The texture follows the pointer
        (NavView::Uv, NavButton::Pan, Some(canvas)) => canvas.center -= canvas.unmap_vec(delta),
        (NavView::Uv, NavButton::Zoom, Some(canvas)) => {
            let atlas = app.session.doc.project.texture_sets.get(app.session.ts()).map_or((1, 1), |set| set.size());
            let scheme = crate::uv_view::uv_zoom_scheme(atlas, canvas.rect, pixels_per_point);
            let factor = f64::from((app.ui.prefs.zoom_axis.zoom_in_points(delta) * UV_DRAG_ZOOM_PER_POINT).exp());
            let size = Size::new(f64::from(atlas.0), f64::from(atlas.1));
            let device = scheme.clamp(zoom::device(canvas, pixels_per_point) * factor, size);
            // About the view's centre: the wheel zooms about the cursor, which is on the button here
            let centre = canvas.rect.center();
            zoom::about(canvas, centre, device, false, pixels_per_point);
        }
        (NavView::Uv, _, _) => {}
    }
}
