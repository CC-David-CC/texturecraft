use texturecraft_engine::Session;
use texturecraft_render::renderer::ViewDraw;

use super::material_warmup::MaterialWarmup;

mod diagnostic_sample;
use diagnostic_sample::DiagnosticSample;

mod viewport_wake;
pub(crate) use viewport_wake::ViewportWake;

#[derive(Default)]
pub(super) struct Diagnostics {
    last_report_ms: Option<f64>,
    last_frame: Option<(f64, bool)>,
    was_pending: bool,
    window: DiagnosticSample,
}

impl Diagnostics {
    pub(super) fn record_draw(&mut self, draw: ViewDraw, cpu_ms: f64, cache_bytes: u64) {
        let index = match draw {
            ViewDraw::ChangedContent => 0,
            ViewDraw::ChangedView => 1,
            ViewDraw::Accumulating => 2,
            ViewDraw::Unchanged => 3,
            ViewDraw::Reused => 4,
            ViewDraw::Unavailable => 5,
        };
        self.window.draws[index] += 1;
        self.window.max_render_cpu_ms = self.window.max_render_cpu_ms.max(cpu_ms);
        self.window.cache_bytes = cache_bytes;
    }

    pub(super) fn record_apply(&mut self, layers: [usize; 5], cpu_ms: f64) {
        for (total, count) in self.window.layers.iter_mut().zip(layers) {
            *total += count;
        }
        self.window.max_apply_cpu_ms = self.window.max_apply_cpu_ms.max(cpu_ms);
    }

    pub(super) fn record_layer_queue(&mut self, elapsed_ms: f64) {
        self.window.max_layer_queue_ms = self.window.max_layer_queue_ms.max(elapsed_ms);
    }

    pub(super) fn record_frame(&mut self, session: &Session, warmup: &mut MaterialWarmup, wake: ViewportWake, sync_cpu_ms: f64) -> Option<String> {
        let now = crate::now_ms();
        let painting = session.stroke_active();
        if painting && let Some((previous, true)) = self.last_frame {
            self.window.max_paint_gap_ms = self.window.max_paint_gap_ms.max(now - previous);
        }
        self.last_frame = Some((now, painting));
        self.window.frames += 1;
        self.window.paint_frames += usize::from(painting);
        self.window.max_sync_cpu_ms = self.window.max_sync_cpu_ms.max(sync_cpu_ms);
        for (count, requested) in
            self.window.wake.iter_mut().zip([wake.composite_changed, wake.display_pending, wake.composite_pending, wake.warmup_pending, wake.camera_pending])
        {
            *count += usize::from(requested);
        }

        const REPORT_INTERVAL_MS: f64 = 1000.0;
        let pending = wake.composite_pending || wake.display_pending || wake.warmup_pending;
        let settled = std::mem::replace(&mut self.was_pending, pending) && !pending;
        let elapsed_ms = self.last_report_ms.map_or(0.0, |previous| now - previous);
        if self.last_report_ms.is_some() && elapsed_ms < REPORT_INTERVAL_MS && !settled {
            return None;
        }

        self.last_report_ms = Some(now);
        let s = std::mem::take(&mut self.window);
        let [content, view, taa, unchanged, reused, unavailable] = s.draws;
        let [ineligible, cold, partial, covered, suffix] = s.layers;
        let [changed, display, layer, warm, camera] = s.wake;
        let cache = warmup.diagnostics();
        Some(format!(
            concat!(
                "GPU trace window: wall_ms={:.0} frames={} painting_frames={} paint_max_gap_ms={:.1} ",
                "sync_max_cpu_ms={:.1} apply_max_cpu_ms={:.1} render_max_cpu_ms={:.1} layer_max_queue_wall_ms={:.1} ",
                "draw_content={} draw_view={} draw_taa={} draw_unchanged={} draw_reused={} draw_unavailable={} ",
                "layer_ineligible={} layer_cold={} layer_partial={} layer_covered={} layer_suffix={} ",
                "wake_layer_changed={} wake_cpu_display={} wake_layer_pending={} wake_cache={} camera_wait={} ",
                "cache_bytes={} {}"
            ),
            elapsed_ms,
            s.frames,
            s.paint_frames,
            s.max_paint_gap_ms,
            s.max_sync_cpu_ms,
            s.max_apply_cpu_ms,
            s.max_render_cpu_ms,
            s.max_layer_queue_ms,
            content,
            view,
            taa,
            unchanged,
            reused,
            unavailable,
            ineligible,
            cold,
            partial,
            covered,
            suffix,
            changed,
            display,
            layer,
            warm,
            camera,
            s.cache_bytes,
            cache,
        ))
    }
}
