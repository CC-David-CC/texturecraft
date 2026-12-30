//! The app's one way to post notices: every toast goes through the framework's `NoticeCenter`, which the root pass
//! delivers in [`show`]. A post needs no `Context`, so a floating window's pass, a worker's result or a command
//! posts the same way; the center announces each toast once when it is shown.
//!
//! The follow list keeps what the app still needs to know about each post (its text, whether it is an error, its
//! action) from the post until its toast ends, so `ui.inspect` and the in-crate tests read the notices with
//! [`Notices::shown`] whether the center has delivered them yet or not.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use craft::theme::variant::Tone;
use craft::ui::notices::{NoticeCenter, NoticeEnd, NoticeId, PostedNotice};
use craft::ui::runtime::toast::ToastId;
use egui::Ui;

use crate::TextureCraftApp;
use crate::i18n::tr;

/// Seconds a failure notice stays.
const ERROR_SECONDS: f32 = 6.0;
/// Seconds a plain notice stays.
const NOTICE_SECONDS: f32 = 3.0;

/// What a toast's button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToastAction {
    /// "Update": read every outdated resource file of `project` again (the desktop's "changed on disk" notice; the
    /// browser has no files to read again).
    #[cfg(not(target_arch = "wasm32"))]
    UpdateResources {
        /// The project the notice is about; the button does nothing once another one is open.
        project: u64,
    },
    /// "Open Log": show the Log panel on its General channel (a bake that failed points there).
    OpenLog,
}

impl ToastAction {
    /// The button's text (English; translated where it is posted).
    pub(crate) fn label(self) -> &'static str {
        match self {
            #[cfg(not(target_arch = "wasm32"))]
            ToastAction::UpdateResources { .. } => "Update",
            ToastAction::OpenLog => "Open Log",
        }
    }

    /// Does what the button says.
    pub(crate) fn run(self, app: &mut TextureCraftApp) {
        match self {
            // Another project's notice is stale
            #[cfg(not(target_arch = "wasm32"))]
            ToastAction::UpdateResources { project } if project != app.session.project_id => {}
            #[cfg(not(target_arch = "wasm32"))]
            ToastAction::UpdateResources { .. } => crate::resources_updater::update(app, None),
            ToastAction::OpenLog => {
                app.ui.log_channel = crate::log_panel::LogChannel::General;
                crate::docking::open_panel(app, crate::docking::Panel::Log);
            }
        }
    }
}

/// A notice as the app reads it back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Shown {
    /// The text the notice shows.
    pub text: String,
    /// Whether it reports a failure.
    pub error: bool,
}

/// One post the app follows until its toast ends.
#[derive(Debug)]
struct Follow {
    notice: NoticeId,
    /// The toast the center delivered the post as; `None` until the next `show`.
    toast: Option<ToastId>,
    action: Option<ToastAction>,
    text: String,
    error: bool,
    /// The app took the notice back; `show` removes its toast once it has one.
    withdrawn: bool,
}

/// The notice center and the posts the app follows. A clone posts to the same center and follow list, so a worker
/// thread's post (a preview's GPU error) is read back like the app's own.
#[derive(Clone, Debug, Default)]
pub(crate) struct Notices {
    center: NoticeCenter,
    follow: Arc<Mutex<Vec<Follow>>>,
}

impl Notices {
    /// A center for the main window, following nothing yet.
    pub(crate) fn new() -> Self {
        Notices::default()
    }

    /// The framework center the notices go through.
    pub(crate) fn center(&self) -> &NoticeCenter {
        &self.center
    }

    /// Every notice posted and not ended or withdrawn, oldest first, delivered or still queued.
    pub(crate) fn shown(&self) -> Vec<Shown> {
        self.follow().iter().filter(|entry| !entry.withdrawn).map(|entry| Shown { text: entry.text.clone(), error: entry.error }).collect()
    }

    /// A failure notice, from any thread.
    pub(crate) fn post_error(&self, text: impl Into<String>) {
        self.post(text.into(), true, false, None);
    }

    fn follow(&self) -> MutexGuard<'_, Vec<Follow>> {
        self.follow.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn post(&self, text: String, error: bool, sticky: bool, action: Option<ToastAction>) -> NoticeId {
        // Plain notices hide after 3 s and failures after 6 s, as the old toasts did.
        self.post_for(text, error, sticky, action, if error { ERROR_SECONDS } else { NOTICE_SECONDS })
    }

    /// Posts a notice that hides after `seconds` unless it is sticky.
    fn post_for(&self, text: String, error: bool, sticky: bool, action: Option<ToastAction>, seconds: f32) -> NoticeId {
        // PLAN: assumed `PostedNotice::timeout(Option<f32>)` (L-146, chrome-w1 adds it); the center hands it to the card.
        let mut notice = PostedNotice::new(text.clone()).tone(if error { Tone::Bad } else { Tone::Accent }).timeout(Some(seconds));
        if sticky {
            notice = notice.sticky();
        }
        if let Some(action) = action {
            notice = notice.action(tr(action.label()).to_string());
        }
        let id = self.center.enqueue(notice);
        self.follow().push(Follow { notice: id, toast: None, action, text, error, withdrawn: false });
        id
    }
}

impl TextureCraftApp {
    /// A notice that hides after the center's timeout; `error` shows it as a failure.
    pub fn toast(&mut self, text: impl Into<String>, error: bool) {
        self.notices.post(text.into(), error, false, None);
    }

    /// A warning that stays until the user dismisses it (a failure the user must read).
    pub(crate) fn toast_sticky(&mut self, text: impl Into<String>) -> NoticeId {
        self.notices.post(text.into(), true, true, None)
    }

    /// A notice with a button that runs `action`.
    pub(crate) fn toast_with_action(&mut self, text: impl Into<String>, error: bool, action: ToastAction) {
        self.notices.post(text.into(), error, false, Some(action));
    }

    /// A notice with a button that runs `action`, up for `seconds` (a notice the user needs longer to act on).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn toast_with_action_for(&mut self, text: impl Into<String>, error: bool, action: ToastAction, seconds: f32) {
        self.notices.post_for(text.into(), error, false, Some(action), seconds);
    }

    /// Posts the notice unless one with the same text is still up.
    pub(crate) fn post_once(&mut self, text: impl Into<String>, error: bool) {
        let text = text.into();
        if self.notices.follow().iter().any(|entry| !entry.withdrawn && entry.text == text) {
            return;
        }
        self.notices.post(text, error, false, None);
    }

    /// Takes back every notice showing `text`; its toast goes at the next [`show`], also when it was not delivered
    /// yet.
    pub(crate) fn withdraw(&mut self, text: &str) {
        for entry in self.notices.follow().iter_mut().filter(|entry| entry.text == text) {
            entry.withdrawn = true;
        }
    }
}

/// Delivers the queued notices in the root pass, removes the withdrawn ones and runs the action a toast's button
/// took. The center hands a frame's queue and ends to its first pass only, so a second pass applies just what was
/// posted or ended since.
pub(crate) fn show(app: &mut TextureCraftApp, ui: &mut Ui) {
    let output = app.notices.center.clone().show(ui);
    let ctx = ui.ctx().clone();
    let center = &app.notices.center;
    let mut follow = app.notices.follow();

    for (notice, toast) in output.delivered {
        if let Some(entry) = follow.iter_mut().find(|entry| entry.notice == notice) {
            entry.toast = Some(toast);
        }
    }
    follow.retain(|entry| match (entry.withdrawn, entry.toast) {
        (true, Some(toast)) => {
            center.remove(&ctx, toast);
            false
        }
        _ => true,
    });

    let mut taken = Vec::new();
    for end in output.ends {
        let (toast, acted) = match end {
            NoticeEnd::Action(toast) => (toast, true),
            NoticeEnd::Closed(toast) | NoticeEnd::Expired(toast) | NoticeEnd::Dropped(toast) => (toast, false),
            NoticeEnd::Silenced { id, .. } => (id, false),
            _ => continue,
        };
        let Some(index) = follow.iter().position(|entry| entry.toast == Some(toast)) else { continue };
        let entry = follow.remove(index);
        if acted && let Some(action) = entry.action {
            taken.push(action);
        }
    }
    drop(follow);
    for action in taken {
        action.run(app);
    }
}
