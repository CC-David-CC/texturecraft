//! The layer picker the Layers panel has open

use egui::Rect;
use texturecraft_engine::core::LayerId;

/// The one open layer picker and the toolbar rect it hangs under, at the toolbar's width
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum LayerPicker {
    /// No picker is open.
    #[default]
    Closed,
    /// Add bitmap mask's texture picker: a pick masks `layer`, and only while it stays the selected layer.
    Bitmap {
        /// The layer the pick masks.
        layer: LayerId,
        /// The toolbar's rect.
        under: Rect,
    },
    /// The smart material picker: a pick adds the material above the selection.
    SmartMaterial {
        /// The toolbar's rect.
        under: Rect,
    },
}
