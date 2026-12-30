use super::{
    Arc, AtomicBool, HistogramInput, HistogramJob, HistogramRequest, HistogramStamp, LevelsDisplay, Ordering, OverviewSnapshot, PanelHistogram, Session, mpsc,
    schedule_count,
};
use texturecraft_engine::composite_device::CompositeDevice;

/// The room a compare mask's source histogram takes under where it is requested: a chart wholly outside the view starts no count
const HISTOGRAM_HEIGHT: f32 = 70.0;

/// The room a levels editor takes under where its histogram is requested: its thumb and value rows round a histogram of [`HISTOGRAM_HEIGHT`]
const EDITOR_HEIGHT: f32 = 124.0;

#[derive(Default)]
pub(crate) struct Histograms {
    pub(crate) shown: bool,
    pub(super) checked: Option<HistogramStamp>,

    // Auto writes the selected curve only while its destination input bounds are unchanged
    pending_auto: Option<(HistogramStamp, LevelsDisplay, (f32, f32))>,
    visibility: Option<(HistogramStamp, bool)>,
    pub(super) input: Option<HistogramInput>,
    next: Option<OverviewSnapshot>,
    pub(super) job: Option<HistogramJob>,
    pub(super) counts: Option<PanelHistogram>,
}

impl Histograms {
    pub(crate) fn hide(&mut self) {
        self.checked = None;
        self.pending_auto = None;
        self.input = None;
        self.next = None;
        self.counts = None;
        self.cancel_job();
        self.collect();
    }

    fn cancel_job(&mut self) {
        // The browser can discard its scheduled snapshot immediately on this thread
        #[cfg(target_arch = "wasm32")]
        {
            self.job = None;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Release);
        }
    }

    pub(crate) fn request_auto(&mut self, session: &Session, request: HistogramRequest, display: LevelsDisplay, destination_bounds: (f32, f32)) {
        if self.job.is_none() && self.next.is_none() && self.counts.is_none() {
            // An explicit retry may start a fresh snapshot after a failed count or worker launch
            self.checked = None;
        }

        let stamp = HistogramStamp::new(session, request);
        self.refresh_input(session, stamp);
        self.pending_auto = self.input.as_ref().map(|_| (stamp, display, destination_bounds));
        self.shown = true;
    }

    fn refresh_input(&mut self, session: &Session, stamp: HistogramStamp) {
        if self.checked == Some(stamp) {
            return;
        }

        let same_target = self.checked.is_some_and(|old| old.same_target(stamp));
        let previous = self.input.as_ref().filter(|_| same_target);
        match stamp.request.snapshot_if_changed(session, previous) {
            Some((_, None)) => {}
            None if same_target && self.input.is_none() => {}
            refresh => {
                self.cancel_job();
                (self.input, self.next) = refresh.map_or((None, None), |(input, snapshot)| (Some(input), snapshot));
                self.counts = None;
                self.pending_auto = None;
            }
        }
        self.checked = Some(stamp);
    }

    pub(crate) fn can_request_auto(&mut self, session: &Session, request: HistogramRequest) -> bool {
        let stamp = HistogramStamp::new(session, request);
        if self.checked == Some(stamp) {
            return self.input.is_some();
        }

        if let Some((checked, visible)) = self.visibility
            && checked == stamp
        {
            return visible;
        }

        // A clipped chart needs only eligibility until Auto is clicked
        let visible = request.is_visible(session);
        self.visibility = Some((stamp, visible));
        visible
    }

    pub(crate) fn take_auto(&mut self, display: LevelsDisplay, destination_bounds: (f32, f32)) -> bool {
        if self.pending_auto.is_some_and(|(_, requested_display, requested_bounds)| requested_display != display || requested_bounds != destination_bounds) {
            self.pending_auto = None;
        }

        self.counts.is_some() && self.pending_auto.take().is_some()
    }

    pub(crate) fn cancel_auto(&mut self) {
        self.pending_auto = None;
    }

    pub(super) fn collect(&mut self) {
        let Some(job) = &self.job else { return };
        let result = match job.result.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err("Histogram worker stopped".into()),
        };
        if !job.cancel.load(Ordering::Acquire) {
            match result {
                Ok(counts) => self.counts = counts,
                Err(error) => {
                    crate::preview_device::report_error("effect histogram", &error);
                }
            }
        }
        self.job = None;
    }

    /// The counts of `request`, counted on `device` (the app's preview device) when a count starts
    pub(crate) fn show(
        &mut self,
        session: &Session,
        device: Option<Arc<dyn CompositeDevice>>,
        ui: &mut egui::Ui,
        request: HistogramRequest,
    ) -> Option<&PanelHistogram> {
        let height = match request {
            HistogramRequest::Levels(..) | HistogramRequest::CombinedLevels(..) => EDITOR_HEIGHT,
            HistogramRequest::Compare(_) => HISTOGRAM_HEIGHT,
        };
        let graph = egui::Rect::from_min_size(ui.next_widget_position(), egui::vec2(ui.available_width(), height));
        let stamp = HistogramStamp::new(session, request);
        if !ui.is_enabled() {
            self.pending_auto = None;
            return None;
        }

        // A revision alone does not identify changed histogram input
        if self.pending_auto.is_some_and(|(requested, _, _)| !requested.same_target(stamp)) {
            self.pending_auto = None;
        }

        let visible = ui.is_rect_visible(graph);
        if !visible && self.pending_auto.is_none() {
            // A clipped chart reuses current counts but starts work only on explicit Auto
            if self.checked == Some(stamp) && self.counts.is_some() {
                self.shown = true;
                return self.counts.as_ref();
            }

            return None;
        }

        self.shown = true;
        self.refresh_input(session, stamp);
        self.collect();

        if !visible && self.pending_auto.is_none() {
            return self.counts.as_ref();
        }

        if self.job.is_none()
            && !ui.input(|i| i.pointer.any_down())
            && let Some(snap) = self.next.take()
        {
            let cancel = Arc::new(AtomicBool::new(false));
            let cancelled = cancel.clone();
            let (send, result) = mpsc::channel();
            let ctx = ui.ctx().clone();
            let count = move || {
                let counted = request.count(&snap, device.as_deref(), &cancelled);
                let _ = send.send(counted);
                ctx.request_repaint();
            };
            match schedule_count(count) {
                Ok(schedule) => self.job = Some(HistogramJob::new(cancel, result, schedule)),
                Err(error) => {
                    crate::preview_device::show_error(error);
                }
            }
        }

        self.counts.as_ref()
    }
}
