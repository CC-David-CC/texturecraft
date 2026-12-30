//! Which way a drag zooms the views (Settings > Camera options > Zoom axis).

use serde::{Deserialize, Serialize};

use crate::i18n::n_;

/// The drag direction that zooms: up and down, or left and right.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ZoomAxis {
    /// Right zooms in, left zooms out.
    Horizontal,
    /// Up zooms in, down zooms out: the built-in navigation. An unknown value (a newer settings
    /// file) loads as this (serde wants it last).
    #[default]
    #[serde(other)]
    Vertical,
}

impl ZoomAxis {
    pub const ALL: [ZoomAxis; 2] = [ZoomAxis::Vertical, ZoomAxis::Horizontal];

    /// The English label (translated where it is shown).
    pub fn label(self) -> &'static str {
        match self {
            ZoomAxis::Vertical => n_("Vertical"),
            ZoomAxis::Horizontal => n_("Horizontal"),
        }
    }

    /// The points of a drag by `delta` that zoom in; negative when the drag zooms out.
    pub fn zoom_in_points(self, delta: egui::Vec2) -> f32 {
        match self {
            ZoomAxis::Vertical => -delta.y,
            ZoomAxis::Horizontal => delta.x,
        }
    }
}
