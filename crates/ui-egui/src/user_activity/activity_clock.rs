use super::*;

/// When the UI thread last saw input
pub(crate) struct ActivityClock {
    pub(super) last_input: f64,
}

impl Default for ActivityClock {
    /// Idle until the first input
    fn default() -> Self {
        ActivityClock { last_input: f64::NEG_INFINITY }
    }
}

impl ActivityClock {
    /// Update `activity` from this frame and return it. `busy`: a stroke runs, a paint release
    /// commits or the camera moves. While active, a repaint after the settle time clears the flag
    /// once input stops. Called once per frame from the app's `logic`, before the frame's passes, so
    /// the frame's input is read once however many passes the frame runs; a held button is a fact
    /// of the frame, not an event, and keeps the flag set while it is down.
    pub(crate) fn frame(&mut self, ctx: &egui::Context, busy: bool, activity: &UserActivity) -> bool {
        let (now, input, dragging) = ctx.input(|input| (input.time, input.events.iter().any(is_user_input), input.pointer.any_down()));
        if busy || input || dragging {
            self.last_input = now;
        }
        let active = now - self.last_input < SETTLE_SECONDS;
        activity.set_active(active);
        if active {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(SETTLE_SECONDS));
        }
        active
    }
}
