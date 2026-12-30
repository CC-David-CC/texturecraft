//! After a run that did not close normally, a dialog offers the autosave copies it left that may hold work their saved
//! projects lack: recover one, show it in its folder, or discard it. What is left unanswered is offered again. Opening
//! a saved project offers its own such copies the same way

use std::cell::Cell;
use std::collections::HashSet;
use std::path::Path;

use craft::theme::variant::Tone;
use craft::ui::buttons::Button;
use craft::ui::contract::overlay::UnfocusedEscape;
use craft::ui::contract::{Bind, Gap, Props as _, Scroll, Show as _, ShowContainer as _};
use craft::ui::dialog::{Dialog, DialogId, DialogResult, PromptChoice, StackDialog as _, StandardPrompt};
use craft::ui::display::Text;
use craft::ui::layout_components::{Row, Stack};
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::runtime::access::Politeness;
use craft::ui::runtime::focus::{FocusRequest, Initial};
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::style::Variant;
use serde_json::json;
use texturecraft_engine::autosave_cmds::{AutosaveCopy, current_copy_version, newer_copies_of, recovery_copies};
use texturecraft_engine::copy_claim::CopyClaim;
use texturecraft_engine::session_marker::SessionMarker;

use crate::autosave_name::project_stem;
use crate::i18n::{tr, trf};
use crate::recovery_opening::RecoveryOpening;
use crate::recovery_request::RecoveryRequest;
use crate::{TextureCraftApp, user_dir};

/// The dialog's width, as production's was
const DIALOG_WIDTH_POINTS: f32 = 420.0;
/// Bound layout and accessibility work per frame while keeping every copy reachable by keyboard
const COPIES_PER_PAGE: usize = 16;
/// The most height the list of copies takes before it scrolls, as production had it
const LIST_HEIGHT_POINTS: f32 = 280.0;

/// The interrupted runs this app has taken on, and the copies of theirs still unanswered
pub(crate) struct AutosaveRecovery {
    markers: Vec<SessionMarker>,
    copies: Vec<AutosaveCopy>,
    /// Names that need the copy suffix to distinguish their actions
    shared_names: HashSet<String>,
    /// Closed by Not now: the copies stay unanswered
    closed: bool,
    /// The path of the copy waiting for the answer to its delete question
    deleting: Option<String>,
    page: usize,
    /// The row whose safest answer should take keyboard focus on the next frame
    focus_row: Option<usize>,
    /// The copy about to load: the dialog announces it before starting the worker
    opening: Option<RecoveryOpening>,
    /// The name of the saved project whose historical copies are listed
    opened_project: Option<String>,
}

impl TextureCraftApp {
    /// Mark this run in the autosave folder and offer what interrupted runs left there. The desktop app calls this
    /// once at startup; scripted runs do not, so no dialog covers their window
    pub fn watch_sessions(&mut self) {
        if self.session_recovery_enabled {
            return;
        }

        self.session_recovery_enabled = true;
        let folder = user_dir(crate::autosave_name::AUTOSAVE_DIR);
        if let Err(error) = self.ensure_session_marker(&folder) {
            log::warn!("could not mark this session for recovery: {error}");
            self.toast(trf("Automatic recovery may be unavailable for this session: {error}", &[("error", &error)]), true);
        }

        match AutosaveRecovery::of(&folder) {
            Ok(recovery) => self.autosave_recovery = recovery,
            Err(error) => {
                log::warn!("could not look for interrupted sessions and their autosaves: {error}");
                self.toast(trf("Could not look for unsaved work: {error}", &[("error", &error)]), true);
            }
        }

        // A restart after a GPU reset may already have opened one of the offered copies
        if let Some(opened) = self.startup_autosave.take() {
            self.answer_recovery(&opened);
        }

        self.offer_newer_copies();
    }

    /// Retry a failed startup marker before choosing and tagging an autosave
    pub(crate) fn ensure_session_marker(&mut self, folder: &Path) -> std::io::Result<()> {
        if self.session_recovery_enabled && self.session_marker.is_none() {
            self.session_marker = Some(SessionMarker::start(folder)?);
        }

        Ok(())
    }

    /// A normal quit: retire this run's marker and those of the interrupted runs whose copies were all answered
    pub fn finish_session(&mut self) {
        if let Some(marker) = self.session_marker.take() {
            retire(marker);
        }

        if let Some(mut recovery) = self.autosave_recovery.take() {
            retire_answered(&mut recovery.markers, &recovery.copies);
        }
    }

    /// Remove the answered copy and report whether it belonged to the recovery list
    pub(crate) fn answer_recovery(&mut self, path: &Path) -> bool {
        let Some(recovery) = &mut self.autosave_recovery else { return false };
        let Some(index) = recovery.copies.iter().position(|copy| Path::new(&copy.path) == path) else { return false };

        recovery.copies.remove(index);
        if recovery.deleting.as_deref().is_some_and(|asked| Path::new(asked) == path) {
            recovery.deleting = None;
        }

        recovery.focus(index.min(recovery.copies.len().saturating_sub(1)));
        true
    }

    /// Offer the autosave copies of the saved project just opened that may hold work its file lacks, as after an
    /// interrupted run. The desktop app only: scripted runs never watch the sessions
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn offer_newer_copies(&mut self) {
        let Some(project) = self.session.path.as_deref().filter(|_| self.session_recovery_enabled) else { return };

        let folder = user_dir(crate::autosave_name::AUTOSAVE_DIR);
        let own_run = self.session_marker.as_ref().map(SessionMarker::id);
        let recovery = self.autosave_recovery.get_or_insert_with(|| AutosaveRecovery::new(Vec::new(), Vec::new()));
        if let Err(error) = recovery.offer_project(&folder, Path::new(project), &self.session.doc.project.name, own_run) {
            log::warn!("could not look for autosave copies of {project}: {error}");
            self.toast(trf("Could not look for unsaved work: {error}", &[("error", &error)]), true);
        }
    }

    /// Restore keyboard focus after an attempted recovery failed; the error notice announces itself
    pub(crate) fn recovery_failed(&mut self, path: &str) {
        if let Some(recovery) = &mut self.autosave_recovery
            && !recovery.closed
            && let Some(index) = recovery.copies.iter().position(|copy| copy.path == path)
        {
            recovery.focus(index);
        }
    }
}

fn retire(marker: SessionMarker) {
    if let Err(error) = marker.retire() {
        log::warn!("could not remove a session marker: {error}");
    }
}

/// Retire markers with no unanswered copies, leaving the others locked for their caller
fn retire_answered(markers: &mut Vec<SessionMarker>, copies: &[AutosaveCopy]) {
    let outstanding: HashSet<&str> = copies.iter().filter_map(|copy| copy.session.as_deref()).collect();
    for marker in markers.extract_if(.., |marker| !outstanding.contains(marker.id())) {
        retire(marker);
    }
}

impl AutosaveRecovery {
    /// Offer newer copies left by interrupted runs. A marker with nothing to offer is retired.
    /// A listing error releases the locks and leaves the markers for a later start.
    fn of(folder: &Path) -> std::io::Result<Option<Self>> {
        let mut markers = SessionMarker::claim_interrupted(folder)?;
        if markers.is_empty() {
            return Ok(None);
        }

        let interrupted: HashSet<&str> = markers.iter().map(SessionMarker::id).collect();
        let mut offered = recovery_copies(folder, &interrupted)?;
        offered.shrink_to_fit();
        retire_answered(&mut markers, &offered);

        Ok((!offered.is_empty()).then(|| Self::new(markers, offered)))
    }

    fn new(markers: Vec<SessionMarker>, copies: Vec<AutosaveCopy>) -> Self {
        let shared_names = shared_names(&copies);
        Self { markers, copies, shared_names, closed: false, deleting: None, page: 0, focus_row: Some(0), opening: None, opened_project: None }
    }

    fn offer_project(&mut self, folder: &Path, project: &Path, name: &str, own_run: Option<&str>) -> std::io::Result<()> {
        let claimed: HashSet<&str> = self.markers.iter().map(SessionMarker::id).collect();
        let listed: HashSet<&str> = self.copies.iter().filter(|copy| run_is_claimed(copy, &claimed)).map(|copy| copy.path.as_str()).collect();
        let mut checked_runs = HashSet::new();
        let mut new_markers = Vec::new();
        let mut project_copies = Vec::new();
        let mut focus_path = None;

        for copy in newer_copies_of(folder, project)? {
            if own_run.is_some() && copy.session.as_deref() == own_run {
                continue;
            }

            if run_is_claimed(&copy, &claimed) {
                // Only offer the rows still unanswered from an already claimed run
                if listed.contains(copy.path.as_str()) {
                    focus_path.get_or_insert_with(|| copy.path.clone());
                }
            } else if let Some(run) = copy.session.as_deref()
                && SessionMarker::remains(folder, run)
            {
                if checked_runs.insert(run.to_owned())
                    && let Some(marker) = SessionMarker::claim_run(folder, run)?
                {
                    focus_path.get_or_insert_with(|| copy.path.clone());
                    new_markers.push(marker);
                }
            } else if CopyClaim::is_available(Path::new(&copy.path))? {
                focus_path.get_or_insert_with(|| copy.path.clone());
                project_copies.push(copy);
            }
        }

        let has_project_copies = !project_copies.is_empty();
        if !new_markers.is_empty() {
            // Retirement needs every unanswered copy from the newly claimed runs
            let new_runs = new_markers.iter().map(SessionMarker::id).collect();
            let interrupted_copies = recovery_copies(folder, &new_runs)?;
            retire_answered(&mut new_markers, &interrupted_copies);
            project_copies.extend(interrupted_copies);
        }

        if focus_path.is_none() && listed.len() == self.copies.len() {
            return Ok(());
        }

        if listed.is_empty() {
            self.copies = project_copies;
        } else {
            // A different writer can reuse the path of a discarded interrupted copy
            let replaced: HashSet<_> = project_copies.iter().map(|copy| copy.path.as_str()).filter(|path| listed.contains(path)).collect();
            self.copies.retain(|copy| run_is_claimed(copy, &claimed) && !replaced.contains(copy.path.as_str()));
            self.copies.splice(..0, project_copies);
        }

        self.markers.extend(new_markers);
        self.opened_project = has_project_copies.then(|| name.to_owned());
        self.shared_names = shared_names(&self.copies);
        self.deleting = None;
        self.opening = None;
        if focus_path.is_some() {
            self.closed = false;
        }

        self.focus(focus_path.and_then(|path| self.copies.iter().position(|copy| copy.path == path)).unwrap_or(0));

        Ok(())
    }

    fn focus(&mut self, index: usize) {
        self.page = index / COPIES_PER_PAGE;
        self.focus_row = Some(index);
    }

    fn owns_run(&self, copy: &AutosaveCopy) -> bool {
        self.markers.iter().any(|marker| Some(marker.id()) == copy.session.as_deref())
    }

    fn cancel_discard(&mut self) {
        if let Some(path) = self.deleting.take()
            && let Some(index) = self.copies.iter().position(|copy| copy.path == path)
        {
            self.focus(index);
        }
    }
}

fn run_is_claimed(copy: &AutosaveCopy, claimed: &HashSet<&str>) -> bool {
    copy.session.as_deref().is_some_and(|run| claimed.contains(run))
}

/// Find collisions across all pages once so a row keeps the same name as other copies are answered
fn shared_names(copies: &[AutosaveCopy]) -> HashSet<String> {
    let mut seen = HashSet::new();
    let mut shared = HashSet::new();
    for copy in copies {
        let name = project_stem(&copy.name);
        if !seen.insert(name) && !shared.contains(name) {
            shared.insert(name.to_owned());
        }
    }

    shared
}

/// Whether the dialog is on screen
pub(crate) fn visible(app: &TextureCraftApp) -> bool {
    app.autosave_recovery.as_ref().is_some_and(|recovery| !recovery.closed && !recovery.copies.is_empty())
}

/// Check a selection and return its live archive version
pub(crate) fn checked_version(app: &mut TextureCraftApp, copy: &AutosaveCopy, expected: Option<u64>) -> Option<u64> {
    match current_copy_version(copy) {
        Ok(Some(version)) if expected.is_none_or(|expected| expected == version) => return Some(version),
        Ok(_) => {
            app.toast(trf("{name} has changed since this list was made", &[("name", &project_stem(&copy.name))]), true);
            if expected.is_some() {
                // An interrupted open keeps the original row and returns focus to it
                app.recovery_failed(&copy.path);
            } else {
                app.answer_recovery(Path::new(&copy.path));
            }
        }
        Err(error) => {
            app.toast(trf("Could not read the autosave copy: {error}", &[("error", &error)]), true);
            app.recovery_failed(&copy.path);
        }
    }

    None
}

/// The id the discard question of the copy at `path` has on the dialog host
fn discard_prompt_id(path: &str) -> DialogId {
    StandardPrompt::custom(String::new()).instance(path.to_owned()).id()
}

/// What the answered discard question asks for: the copy's deletion, or keeping it
fn discard_answer(app: &mut TextureCraftApp) -> Option<RecoveryRequest> {
    let recovery = app.autosave_recovery.as_ref()?;
    let path = recovery.deleting.clone()?;
    let index = recovery.copies.iter().position(|copy| copy.path == path);
    let result = app.framework_dialogs.take_by_id::<StandardPrompt>(discard_prompt_id(&path))?;
    Some(match (result, index) {
        (DialogResult::Ok(answer), Some(index)) if matches!(answer.choice, PromptChoice::Proceed) => RecoveryRequest::Discard(index),
        _ => RecoveryRequest::Keep,
    })
}

/// Draws the dialog; its buttons act after it ran. It stays open beside the other windows, so the offered copies stay
/// available while the user works in another project.
pub(crate) fn show(app: &mut TextureCraftApp, ui: &mut egui::Ui) {
    if !visible(app) {
        return;
    }

    let ctx = ui.ctx().clone();
    if let Some(request) = discard_answer(app) {
        answer(app, &ctx, request);
    }

    if !visible(app) || app.ui.windows.unsaved.is_some() {
        return;
    }

    let Some(recovery) = &mut app.autosave_recovery else { return };

    if let Some(opening) = &mut recovery.opening {
        if opening.announced && ctx.cumulative_frame_nr() > opening.frame {
            open_copy(app);
            return;
        }

        // A later pass of the frame that announced it draws it again and reads nothing yet
        if !opening.announced {
            opening.frame = ctx.cumulative_frame_nr();
        }
        opening.announced = true;
        ctx.request_repaint();
    }

    let focus_row = recovery.focus_row.take();
    let recovery = &*recovery;
    let opening = recovery.opening.is_some();
    let page = recovery.page;
    let pages = recovery.copies.len().div_ceil(COPIES_PER_PAGE);
    let first = recovery.page * COPIES_PER_PAGE;
    let shown: Vec<(usize, &AutosaveCopy)> = recovery.copies.iter().enumerate().skip(first).take(COPIES_PER_PAGE).collect();
    let focus_path = focus_row.and_then(|index| recovery.copies.get(index)).map(|copy| copy.path.as_str());
    let opening_name = recovery
        .opening
        .as_ref()
        .and_then(|opening| recovery.copies.iter().find(|copy| copy.path == opening.path))
        .map(|copy| project_stem(&copy.name).to_owned());
    let shared_names = &recovery.shared_names;

    let asked: Cell<Option<RecoveryRequest>> = Cell::new(None);
    let mut step: Option<bool> = None;
    let mut open = true;

    // Copies offered for a project just opened say so; those of an interrupted run say the app did not close normally
    let heading = match (&recovery.opened_project, recovery.markers.is_empty()) {
        (Some(project), true) => trf("These autosave copies of {name} may hold work its saved file lacks.", &[("name", project)]),
        (Some(_), false) => tr("These autosave copies may hold work your saved projects lack.").to_owned(),
        (None, _) => tr("TextureCraft did not close normally. These autosave copies may hold work your saved projects lack.").to_owned(),
    };

    let output = Dialog::new(tr("Recover Unsaved Work"))
        .opened(Bind::bound(&mut open))
        .modeless()
        .resizable(true)
        // Narrower than the smallest window, as production's 420 point dialog was
        .default_body_size(egui::vec2(DIALOG_WIDTH_POINTS, 320.0))
        .buttons([FooterButton::new(tr("Not now"), DialogRole::Cancel).enabled(!opening).disabled_reason(tr("A copy is being opened"))])
        // It offers itself at start-up, on top of the window: Escape answers it before the user has clicked into it
        .unfocused_escape(UnfocusedEscape::Layer)
        // The dialog's own first focus must not take the keyboard from the row that asks for it, once, when it opens
        .initial_focus(Initial::Keep)
        .show(ui, |ui, _| {
            Text::new(heading.clone()).show(ui);

            if pages > 1 {
                Row::new().show(ui, |ui, _| {
                    let previous = Button::new(tr("Previous page")).enabled(page > 0 && !opening).show(ui).clicked();
                    Text::new(trf("Page {page} of {pages}", &[("page", &(page + 1)), ("pages", &pages)])).show(ui);
                    let next = Button::new(tr("Next page")).enabled(page + 1 < pages && !opening).show(ui).clicked();
                    if previous || next {
                        step = Some(next);
                    }
                });
            }

            // Production's blocks: each copy's name, time and project on lines of their own, then its buttons in a row
            // that wraps, so they stay inside the dialog whatever its width
            let list_height = Row::new().fill_width().room_height(LIST_HEIGHT_POINTS).show(ui, |ui, _| {
                // Its scroll state belongs to the page and the list as they are, so a new page or a shorter list starts at the top
                // (production keyed its scroll area by page); the focused row's Recover button reveals itself when it takes focus
                Stack::new().id_salt(("recovery_copies", page, recovery.copies.len())).fill().scroll(Scroll::vertical()).gap(Gap::Section).show(ui, |ui, _| {
                    for (index, copy) in shown.iter().copied() {
                        let focus = focus_path == Some(copy.path.as_str());
                        let stem = project_stem(&copy.name);
                        // Every copy has the same buttons: each says which copy it acts on, the copy's whole name when another shares its project's
                        let action_name = if shared_names.contains(stem) { copy.name.as_str() } else { stem };
                        let asked = &asked;
                        Stack::new().show(ui, |ui, _| {
                            Text::new(stem.to_string()).show(ui);
                            Text::new(trf("Autosaved {time}", &[("time", &local_time(&copy.modified))])).show(ui);
                            match &copy.saved_project {
                                Some(project) => Text::new(trf("Project: {path}", &[("path", project)])).show(ui),
                                None => Text::new(tr("No known saved project").to_string()).show(ui),
                            };
                            Row::new().wrap(true).show(ui, |ui, _| {
                                let mut recover = Button::new(format!("{} {}", tr("Recover"), action_name))
                                    .painted(tr("Recover"))
                                    .variant(Variant::PRIMARY)
                                    .enabled(!opening);
                                if focus {
                                    // The framework's own focus request: a response's egui focus does not move the framework's
                                    recover = recover.request_focus(FocusRequest::Take);
                                }
                                if recover.show(ui).clicked() {
                                    asked.set(Some(RecoveryRequest::Recover(index)));
                                }
                                if Button::new(format!("{} {}", tr("Show in folder"), action_name))
                                    .painted(tr("Show in folder"))
                                    .enabled(!opening)
                                    .show(ui)
                                    .clicked()
                                {
                                    asked.set(Some(RecoveryRequest::Show(index)));
                                }
                                let discard = Button::new(format!("{} {}", tr("Discard"), action_name)).painted(tr("Discard")).enabled(!opening).show(ui);
                                if discard.clicked() {
                                    asked.set(Some(RecoveryRequest::AskToDiscard(index)));
                                }
                            });
                        });
                    }
                });
            });
            let _ = list_height;

            if let Some(name) = &opening_name {
                Notice::new(Tone::Neutral, trf("Recovering {name}...", &[("name", name)])).layout(NoticeLayout::Inline).announce(Politeness::Polite).show(ui);
            }
        });

    let not_now = output.picked == Some(0) || output.closed.is_some() || !open;
    let request = asked.take();

    if let Some(forward) = step
        && let Some(recovery) = &mut app.autosave_recovery
    {
        recovery.focus(if forward { page + 1 } else { page.saturating_sub(1) } * COPIES_PER_PAGE);
    }

    // Keep a pending open until the next frame reads its copy
    if let Some(request) = request {
        answer(app, &ctx, request);
    } else if not_now
        && let Some(recovery) = &mut app.autosave_recovery
        && recovery.opening.is_none()
    {
        recovery.closed = true;
    }
}

fn answer(app: &mut TextureCraftApp, ctx: &egui::Context, request: RecoveryRequest) {
    let Some(recovery) = &mut app.autosave_recovery else { return };
    let index = match request {
        RecoveryRequest::Keep => {
            recovery.cancel_discard();
            return;
        }
        RecoveryRequest::Recover(index) | RecoveryRequest::Show(index) | RecoveryRequest::AskToDiscard(index) | RecoveryRequest::Discard(index) => index,
    };
    let Some(copy) = recovery.copies.get(index).cloned() else { return };

    if matches!(request, RecoveryRequest::Recover(_)) {
        // Announce the recovery before asking to save or starting the load
        let name = project_stem(&copy.name).to_owned();
        recovery.opening = Some(RecoveryOpening { path: copy.path, announced: false, frame: 0 });
        app.toast(trf("Recovering {name}...", &[("name", &name)]), false);
        return;
    }

    let expected = match request {
        RecoveryRequest::AskToDiscard(_) | RecoveryRequest::Discard(_) if !recovery.owns_run(&copy) => copy.version,
        _ => None,
    };
    let Some(live_version) = checked_version(app, &copy, expected) else { return };

    let Some(recovery) = &mut app.autosave_recovery else { return };
    match request {
        RecoveryRequest::Recover(_) => {}
        RecoveryRequest::Show(_) => {
            let folder = Path::new(&copy.path).parent().map(Path::to_path_buf).unwrap_or_default();
            if let Err(error) = app.reveal_in_folder(ctx, &folder) {
                app.toast(trf("Could not show {folder}: {error}", &[("folder", &folder.display()), ("error", &error)]), true);
            }
        }
        RecoveryRequest::AskToDiscard(_) => {
            // Pin the version when asking so confirmation cannot delete a later replacement
            recovery.copies[index].version = Some(live_version);
            recovery.deleting = Some(copy.path.clone());
            // No focus request for the row here: the question takes the keyboard on Cancel, and the row asks for it
            // again once the question is answered (`cancel_discard`)
            let name = project_stem(&copy.name).to_owned();
            let prompt = StandardPrompt::custom(trf("Delete the autosave copy of {name}? This cannot be undone.", &[("name", &name)]))
                .instance(copy.path)
                .title(tr("Discard").to_owned())
                .button(PromptChoice::Proceed, tr("Delete copy").to_owned())
                .button(PromptChoice::Cancel, tr("Cancel").to_owned())
                .default_choice(PromptChoice::Cancel);
            // From inside the pass, so the question holds the window from the press that asked it
            app.framework_dialogs.open_in(ctx, prompt);
        }
        RecoveryRequest::Discard(_) => {
            recovery.deleting = None;
            if app.run("project.autosave.discard", json!({ "path": copy.path, "ifVersion": copy.version })).is_some() {
                app.answer_recovery(Path::new(&copy.path));
            } else {
                app.recovery_failed(&copy.path);
            }
        }
        RecoveryRequest::Keep => {}
    }
}

/// Open the copy Recover was pressed for, now that the dialog has said so
fn open_copy(app: &mut TextureCraftApp) {
    let Some(recovery) = &mut app.autosave_recovery else { return };
    let Some(opening) = recovery.opening.take() else { return };
    let Some(index) = recovery.copies.iter().position(|copy| copy.path == opening.path) else {
        return;
    };
    let copy = recovery.copies[index].clone();

    // Return to this row if the unsaved-changes question is canceled
    recovery.focus(index);

    let expected = if recovery.owns_run(&copy) { None } else { copy.version };
    if let Some(version) = checked_version(app, &copy, expected) {
        crate::windows::recover_path(app, copy, version);
    }
}

/// The RFC 3339 time `modified` in local time, as written when it is not one
fn local_time(modified: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(modified)
        .map_or_else(|_| modified.to_owned(), |time| time.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
}
