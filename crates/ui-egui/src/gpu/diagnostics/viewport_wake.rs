/// Repaint requests made by the viewport's scene synchronization.
pub(crate) struct ViewportWake {
    pub(crate) composite_changed: bool,
    pub(crate) display_pending: bool,
    pub(crate) composite_pending: bool,
    pub(crate) warmup_pending: bool,
    pub(crate) camera_pending: bool,
}
