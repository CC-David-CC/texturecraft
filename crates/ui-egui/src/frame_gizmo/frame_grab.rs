use craft::behavior::CursorIcon;

use super::warp_toolbar::GizmoMode;

/// What a drag on the frame does
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum FrameGrab {
    /// The centre square: slide the frame across its own plane
    Slide,
    /// Along the frame's across (0), up (1) or out (2) direction
    Axis(usize),
    /// A planar's corner: scale it about its centre
    Scale,
    /// A planar's edge dot (top, right, bottom, left): stretch that side
    Side(usize),
    /// A warp's corner (top left, top right, bottom right, bottom left): pull it
    Corner(usize),
    /// The ring: turn it round its normal
    Turn,
    /// Place on surface: anywhere over the model puts the frame where the pointer touches it
    Place,
}

impl FrameGrab {
    /// Whether a warp's gizmo in `mode` offers this handle: its corners stay in every mode
    pub(super) fn offered_in(self, mode: GizmoMode) -> bool {
        match self {
            FrameGrab::Slide | FrameGrab::Axis(_) => mode == GizmoMode::Move,
            FrameGrab::Turn => mode == GizmoMode::Rotate,
            FrameGrab::Side(_) => mode == GizmoMode::Scale,
            FrameGrab::Place => mode == GizmoMode::PlaceOnSurface,
            FrameGrab::Scale | FrameGrab::Corner(_) => true,
        }
    }

    pub(super) fn cursor(self, dragging: bool) -> CursorIcon {
        match self {
            FrameGrab::Slide if dragging => CursorIcon::Grabbing,
            FrameGrab::Slide => CursorIcon::Grab,
            FrameGrab::Axis(_) | FrameGrab::Corner(_) | FrameGrab::Turn => CursorIcon::Move,
            FrameGrab::Scale => CursorIcon::ResizeNwSe,
            FrameGrab::Place => CursorIcon::Crosshair,
            FrameGrab::Side(side) if side % 2 == 0 => CursorIcon::ResizeVertical,
            FrameGrab::Side(_) => CursorIcon::ResizeHorizontal,
        }
    }
}
