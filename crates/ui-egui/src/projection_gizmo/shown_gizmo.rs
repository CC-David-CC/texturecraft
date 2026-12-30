use craft::ui::canvas::{CanvasSpace, canvas_space};
use craft::ui::runtime::env::Env;
use egui::Ui;

use super::Gizmo;
use crate::TextureCraftApp;
use crate::frame_gizmo::FrameGizmo;
use crate::round_gizmo::RoundGizmo;

/// The selected fill's projection gizmo the 3D view shows, built once a pass: a planar or warp frame, or a round
/// projector
pub(crate) enum ShownGizmo {
    // Both boxed: each gizmo is hundreds of bytes and of a different size
    Frame(Box<FrameGizmo>),
    Round(Box<RoundGizmo>),
}

impl ShownGizmo {
    /// The gizmo of the selected fill's projection on the canvas `space` shows: none while the Projection row's eye
    /// hides it
    pub(crate) fn of(app: &TextureCraftApp, space: &CanvasSpace) -> Option<ShownGizmo> {
        if !app.session.doc.project.display.projection_gizmos {
            return None;
        }

        <FrameGizmo as Gizmo>::of(app, space)
            .map(|frame| ShownGizmo::Frame(Box::new(frame)))
            .or_else(|| <RoundGizmo as Gizmo>::of(app, space).map(|round| ShownGizmo::Round(Box::new(round))))
    }
}

/// Shows the selected fill's projection gizmo on the canvas whose body `ui` is, and runs what a drag on its handles
/// did this pass. `canvas` is the id of the `Canvas` response (`ToolPass::id`), the canvas a press goes back to when
/// Alt goes down mid-drag. The handles are parts of the canvas's arena, so the brush cursor yields over them with
/// nothing read back. `held` says which keys the canvas's tool found down this pass.
pub(crate) fn show(app: &mut TextureCraftApp, ui: &mut Ui, canvas: egui::Id, held: crate::viewport::Held<'_>) {
    let env = Env::of(ui);
    let Some(space) = canvas_space(&env.view()) else { return };

    // The two gizmos grab with different types, so the enum is matched once here
    match ShownGizmo::of(app, &space) {
        Some(ShownGizmo::Frame(frame)) => super::show_handles(app, ui, canvas, &space, frame.as_ref(), held),
        Some(ShownGizmo::Round(round)) => super::show_handles(app, ui, canvas, &space, round.as_ref(), held),
        None => {}
    }
}
