//! File picks through the host's `Files` service, on the desktop and in the browser.
//!
//! An action that needs a file calls [`TextureCraftApp::ask_file`] (paths) or, in the browser,
//! `TextureCraftApp::ask_contents` (the chosen files' bytes) and returns. The host shows the
//! picker, and [`run_file_dialog_answers`] runs the continuation with the answer on a later pass.

use std::panic::Location;
#[cfg(not(target_arch = "wasm32"))]
use std::path::PathBuf;

use craft::host::{PickId, PickRequest, Picked};

use crate::TextureCraftApp;
use crate::i18n::{tr, trf};

/// The state the answer still needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Bound {
    /// The continuation reads or changes the open project, and does not run on another one.
    Project,
    /// The continuation does not depend on the open project.
    App,
    /// The Settings draft that asked for a folder.
    #[cfg(not(target_arch = "wasm32"))]
    Settings(u64),
}

/// The code that runs with the chosen paths
#[cfg(not(target_arch = "wasm32"))]
type PathsThen = Box<dyn FnOnce(&mut TextureCraftApp, Vec<PathBuf>)>;

/// The code that runs with the chosen files' names and bytes
#[cfg(target_arch = "wasm32")]
type ContentsThen = Box<dyn FnOnce(&mut TextureCraftApp, Vec<(String, Vec<u8>)>)>;

/// What runs with the answer. The list is empty when nothing was chosen.
enum Then {
    /// Continues with the chosen paths.
    #[cfg(not(target_arch = "wasm32"))]
    Paths(PathsThen),
    /// Continues with the chosen files' names and bytes, as the browser reads them.
    #[cfg(target_arch = "wasm32")]
    Contents(ContentsThen),
}

/// Which pick was asked for, for which project or Settings draft and by which code. Asking again
/// with all of them the same while the first is unanswered asks nothing.
#[derive(Clone, Debug, PartialEq)]
struct AskKey {
    request: PickRequest,
    project: Option<u64>,
    #[cfg(not(target_arch = "wasm32"))]
    settings: Option<u64>,
    origin: &'static Location<'static>,
}

/// A pick the host has not answered yet, with the code that runs on its answer.
pub(crate) struct Asked {
    id: PickId,
    key: AskKey,
    then: Then,
}

impl TextureCraftApp {
    /// Asks the host for `request`. `then` runs on a later pass with the chosen paths, or with
    /// none after Cancel, after a picker that could not be shown, and when `bound` is
    /// [`Bound::Project`] and another project has been opened since. Returns false, and drops
    /// `then`, when the same pick from the same code is still waiting.
    #[cfg(not(target_arch = "wasm32"))]
    #[track_caller]
    pub(crate) fn ask_file(&mut self, request: PickRequest, bound: Bound, then: impl FnOnce(&mut TextureCraftApp, Vec<PathBuf>) + 'static) -> bool {
        self.ask(request, bound, Location::caller(), Then::Paths(Box::new(then)))
    }

    /// [`ask_file`](TextureCraftApp::ask_file) for the browser, where a chosen file has no path:
    /// `then` gets each chosen file's name and bytes.
    #[cfg(target_arch = "wasm32")]
    #[track_caller]
    pub(crate) fn ask_contents(
        &mut self,
        request: PickRequest,
        bound: Bound,
        then: impl FnOnce(&mut TextureCraftApp, Vec<(String, Vec<u8>)>) + 'static,
    ) -> bool {
        self.ask(request, bound, Location::caller(), Then::Contents(Box::new(then)))
    }

    fn ask(&mut self, request: PickRequest, bound: Bound, origin: &'static Location<'static>, then: Then) -> bool {
        let project = (bound == Bound::Project).then_some(self.session.project_id);
        let key = AskKey {
            request,
            project,
            #[cfg(not(target_arch = "wasm32"))]
            settings: match bound {
                Bound::Settings(id) => Some(id),
                _ => None,
            },
            origin,
        };
        // The host `Files` has no raise: an ask already waiting leaves its OS panel as it is
        if self.asked_files.iter().any(|asked| asked.key == key) {
            return false;
        }

        let id = self.framework_host.files().pick(key.request.clone());
        self.asked_files.push(Asked { id, key, then });
        true
    }

    /// Opens `path`, a folder, in the system's file manager. The opener is started and not waited
    /// for; only a failure to start it is an error, which the caller words for its own action. An
    /// app installed without windows (tests, `install_headless`) opens nothing.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn reveal_in_folder(&mut self, ctx: &egui::Context, path: &std::path::Path) -> Result<(), String> {
        if crate::framework::windowing(ctx) == crate::framework::Windowing::None {
            return Ok(());
        }

        // An absolute path keeps a folder name starting with '-' from being refused as an option
        let path = std::path::absolute(path).map_err(|error| error.to_string())?;
        // PLAN: texturecraft-ui-egui's Cargo.toml needs the `craft` facade with its `platform` feature (hub-lib); it is not yet a dependency of this crate
        craft::platform::open::open_external(&path.display().to_string())
    }
}

/// Runs the continuations of the picks the host has answered. Unanswered picks keep waiting, and a
/// continuation that asks again is answered on a later pass.
pub(crate) fn run_file_dialog_answers(app: &mut TextureCraftApp) {
    let mut answered = Vec::new();
    let mut waiting = Vec::new();
    for asked in std::mem::take(&mut app.asked_files) {
        match app.framework_host.files().take_answer(asked.id) {
            Some(answer) => answered.push((asked, answer)),
            None => waiting.push(asked),
        }
    }
    app.asked_files = waiting;

    for (asked, answer) in answered {
        settle(app, asked, answer);
    }
}

fn settle(app: &mut TextureCraftApp, asked: Asked, answer: Picked) {
    let Asked { key, then, .. } = asked;
    #[cfg(not(target_arch = "wasm32"))]
    if key.settings.is_some_and(|id| !app_settings_is_current(app, id)) {
        return;
    }

    let moved_on = key.project.is_some_and(|project| project != app.session.project_id);
    match then {
        #[cfg(not(target_arch = "wasm32"))]
        Then::Paths(then) => {
            let paths = chosen_paths(app, answer);
            let paths = unless_moved_on(app, moved_on, paths);
            then(app, paths);
        }
        #[cfg(target_arch = "wasm32")]
        Then::Contents(then) => {
            let files = chosen_contents(app, answer);
            let files = unless_moved_on(app, moved_on, files);
            then(app, files);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn chosen_paths(app: &mut TextureCraftApp, answer: Picked) -> Vec<PathBuf> {
    match answer {
        Picked::Paths(paths) => paths,
        Picked::Saved { path, .. } => vec![path],
        Picked::Unavailable(why) | Picked::Failed(why) => {
            not_shown(app, &why);
            Vec::new()
        }
        // The host answers one kind per target, so contents never answer a paths pick
        Picked::Cancelled | Picked::Downloaded(_) | Picked::Contents(_) => Vec::new(),
    }
}

#[cfg(target_arch = "wasm32")]
fn chosen_contents(app: &mut TextureCraftApp, answer: Picked) -> Vec<(String, Vec<u8>)> {
    match answer {
        Picked::Contents(files) => files,
        Picked::Unavailable(why) | Picked::Failed(why) => {
            not_shown(app, &why);
            Vec::new()
        }
        // The host answers one kind per target, so paths never answer a contents pick
        Picked::Cancelled | Picked::Downloaded(_) | Picked::Paths(_) | Picked::Saved { .. } => Vec::new(),
    }
}

fn not_shown(app: &mut TextureCraftApp, why: &str) {
    app.toast(trf("The file dialog couldn't be shown: {error}", &[("error", &why)]), true);
}

/// The chosen files, or none when the project the pick was bound to has been replaced.
fn unless_moved_on<T>(app: &mut TextureCraftApp, moved_on: bool, chosen: Vec<T>) -> Vec<T> {
    if !moved_on {
        return chosen;
    }

    if !chosen.is_empty() {
        app.toast(tr("The project changed while the dialog was open, so nothing was done"), true);
    }
    Vec::new()
}

#[cfg(not(target_arch = "wasm32"))]
fn app_settings_is_current(app: &TextureCraftApp, id: u64) -> bool {
    app.ui.windows.settings && app.ui.windows.settings_draft.as_ref().is_some_and(|draft| draft.id == id)
}

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::*;

    fn app(context: &egui::Context) -> TextureCraftApp {
        let session = texturecraft_engine::sample_session(128, 32).unwrap();
        TextureCraftApp::new(&eframe::CreationContext::_new_kittest(context.clone()), session)
    }

    /// One pass of the host's picker pump and the app's answers.
    fn pass(app: &mut TextureCraftApp) {
        app.framework_files.pump(None::<&eframe::Frame>);
        run_file_dialog_answers(app);
    }

    #[test]
    fn a_cancelled_pick_runs_its_continuation_once_with_no_paths() {
        let context = egui::Context::default();
        let mut app = app(&context);
        let calls = Rc::new(Cell::new(0));
        let chosen = Rc::new(Cell::new(None));
        let (count, seen) = (calls.clone(), chosen.clone());
        assert!(app.ask_file(PickRequest::save("layout").file_name("layout.json"), Bound::App, move |_, paths| {
            count.set(count.get() + 1);
            seen.set(Some(paths.len()));
        }));

        app.framework_host.files().answer_next(Picked::Cancelled).unwrap();
        for _ in 0..100 {
            pass(&mut app);
            if calls.get() > 0 {
                break;
            }

            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        pass(&mut app);

        assert_eq!((calls.get(), chosen.get()), (1, Some(0)), "Cancelled runs the continuation once, with no paths");
        assert!(app.asked_files.is_empty(), "nothing stays queued");
    }

    #[test]
    fn choosing_the_same_ask_twice_queues_it_once() {
        let context = egui::Context::default();
        let mut app = app(&context);

        crate::menus::invoke(&mut app, &context, "file.open");
        crate::menus::invoke(&mut app, &context, "file.open");

        assert_eq!(app.asked_files.len(), 1);
        assert!(app.framework_host.files().pending_pick().is_some(), "the first ask is waiting");
    }

    #[test]
    fn save_as_and_save_a_copy_queue_separately() {
        let context = egui::Context::default();
        let mut app = app(&context);

        crate::menus::invoke(&mut app, &context, "file.saveAs");
        crate::menus::invoke(&mut app, &context, "file.saveCopy");

        assert_eq!(app.asked_files.len(), 2, "the second one does not take the first one's place");
    }

    #[test]
    fn save_as_asks_for_the_project_format_and_a_name() {
        let context = egui::Context::default();
        let mut app = app(&context);

        crate::menus::invoke(&mut app, &context, "file.saveAs");

        let pending = app.framework_host.files().pending_pick().expect("Save As asks for a file");
        let ext = texturecraft_engine::core::PROJECT_EXT;
        assert_eq!(pending.request.filters.first().map(|filter| filter.extensions.clone()), Some(vec![ext.to_string()]));
        assert!(pending.request.file_name.is_some_and(|name| name.ends_with(ext)));
    }
}
