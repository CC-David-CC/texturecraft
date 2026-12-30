use super::live_preview_target::LivePreviewTarget;

/// A map preview bake on the preview queue: what it bakes and whether a dragged slider asked for it (a drag step cancels a running refine bake, not a running drag bake)
pub(super) struct RunningPreview {
    pub(super) target: LivePreviewTarget,
    pub(super) dragging: bool,
}
