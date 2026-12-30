use craft::behavior::{CursorIcon, HitShape};
use egui::Pos2;

use super::SIZE_ARROW;
use crate::frame_gizmo::GRAB;

/// A handle that resizes the projector
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SizeHandle {
    pub at: Pos2,
    /// The projector directions it scales
    pub axes: [bool; 3],
    /// A double arrow's direction on screen; None for a dot
    pub along: Option<egui::Vec2>,
}

impl SizeHandle {
    /// Where a press grabs the handle: a double arrow from anywhere along it, a dot round its centre, each within `GRAB`
    pub(super) fn hit_shape(&self) -> HitShape {
        match self.along {
            Some(along) => HitShape::polyline_within(vec![self.at - along * SIZE_ARROW, self.at + along * SIZE_ARROW], false, GRAB),
            None => HitShape::circle(self.at, GRAB),
        }
    }

    /// The resize cursor along its arrow, or a diagonal one for a dot
    pub(super) fn cursor(&self) -> CursorIcon {
        match self.along {
            Some(along) if along.y.abs() >= along.x.abs() => CursorIcon::ResizeVertical,
            Some(_) => CursorIcon::ResizeHorizontal,
            None => CursorIcon::ResizeNeSw,
        }
    }
}
