#[derive(Default)]
pub(super) struct DiagnosticSample {
    pub(super) frames: usize,
    pub(super) paint_frames: usize,
    pub(super) max_paint_gap_ms: f64,
    pub(super) max_sync_cpu_ms: f64,
    pub(super) max_apply_cpu_ms: f64,
    pub(super) max_render_cpu_ms: f64,
    pub(super) max_layer_queue_ms: f64,
    pub(super) wake: [usize; 5],
    pub(super) draws: [usize; 6],
    pub(super) layers: [usize; 5],
    pub(super) cache_bytes: u64,
}
