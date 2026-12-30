use craft::behavior::IconId;

use crate::i18n::n_;
use crate::zoom_axis::ZoomAxis;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NavButton {
    Orbit,
    Pan,
    Zoom,
}

impl NavButton {
    /// The button's icon in the framework's icon catalog
    pub(crate) fn icon(self) -> IconId {
        match self {
            NavButton::Orbit => IconId::new("rotate_cw"),
            NavButton::Pan => IconId::new("hand"),
            NavButton::Zoom => IconId::new("search"),
        }
    }

    pub(crate) fn tooltip(self, zoom_axis: ZoomAxis, invert_zoom: bool) -> &'static str {
        match self {
            NavButton::Orbit => n_("Orbit: press and drag to turn the view around the model"),
            NavButton::Pan => n_("Pan: press and drag to move the view"),
            NavButton::Zoom => match (zoom_axis, invert_zoom) {
                (ZoomAxis::Vertical, false) => n_("Zoom: press and drag up to zoom in, down to zoom out"),
                (ZoomAxis::Vertical, true) => n_("Zoom: press and drag down to zoom in, up to zoom out"),
                (ZoomAxis::Horizontal, false) => n_("Zoom: press and drag right to zoom in, left to zoom out"),
                (ZoomAxis::Horizontal, true) => n_("Zoom: press and drag left to zoom in, right to zoom out"),
            },
        }
    }
}
