//! Whether the user is working: painting, committing a stroke, dragging a slider, gizmo or the
//! view, typing, or giving any input within the last moment. Preview and thumbnail work (shelf and
//! orb previews, layer thumbnails, material overviews, shelf pipeline warmup) starts only while
//! this is clear, after the user's action and never during it. Work already submitted finishes.
//! The flag is shared with the worker threads that wait on it (`Thumbs`, the GPU warmup), so it is
//! an atomic the UI thread writes once per frame ([`ActivityClock::frame`]) and workers only read.

use std::sync::atomic::{AtomicBool, Ordering};

/// After the last input an edit keeps settling this long before previews start
const SETTLE_SECONDS: f64 = 0.3;

/// The flag preview work checks before it starts anything
#[derive(Default)]
pub(crate) struct UserActivity {
    active: AtomicBool,
    /// The app is gone: nothing clears `active` any more
    closed: AtomicBool,
}

impl UserActivity {
    pub(crate) fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    pub(crate) fn set_active(&self, active: bool) {
        self.active.store(active, Ordering::Release);
    }

    /// Wait on a worker thread until the user is idle and check cancellation before returning; false when the work was
    /// canceled or the app closed. A closed app cancels the work, so its callers report no failure.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn wait_until_idle(&self, cancel: Option<&AtomicBool>) -> bool {
        let stopped = || {
            let closed = self.closed.load(Ordering::Acquire);
            if closed && let Some(cancel) = cancel {
                cancel.store(true, Ordering::Release);
            }
            closed || cancel.is_some_and(|cancel| cancel.load(Ordering::Acquire))
        };
        while self.is_active() {
            if stopped() {
                return false;
            }

            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        // Cancellation and the transition to idle can both occur during the last sleep
        !stopped()
    }
}

mod activity_clock;
pub(crate) use activity_clock::ActivityClock;

mod app_activity;
pub(crate) use app_activity::AppActivity;

/// Input the user gave, as opposed to a hovering pointer or a window or system change
fn is_user_input(event: &egui::Event) -> bool {
    use egui::Event;
    matches!(
        event,
        Event::Copy
            | Event::Cut
            | Event::Paste(_)
            | Event::PasteImage(_)
            | Event::MiddleClickPaste { .. }
            | Event::Text(_)
            | Event::Key { .. }
            | Event::PointerButton { .. }
            | Event::Zoom(_)
            | Event::Rotate(_)
            | Event::Touch { .. }
            | Event::MouseWheel { .. }
    )
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn an_idle_preview_wait_still_honours_cancellation() {
        let activity = UserActivity::default();
        let cancelled = AtomicBool::new(true);

        assert!(!activity.wait_until_idle(Some(&cancelled)));
        assert!(activity.wait_until_idle(None));
    }

    /// An app closed in the middle of an edit leaves the flag set
    #[test]
    fn work_that_waits_for_an_idle_user_ends_when_the_app_closes() {
        let app = AppActivity::default();
        app.set_active(true);
        let activity = app.share();
        let (sender, ended) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let cancelled = AtomicBool::new(false);
            let idle = activity.wait_until_idle(Some(&cancelled));
            sender.send((idle, cancelled.into_inner()))
        });

        drop(app);

        assert_eq!(ended.recv_timeout(std::time::Duration::from_secs(60)), Ok((false, true)), "not idle, and canceled");
    }
}
