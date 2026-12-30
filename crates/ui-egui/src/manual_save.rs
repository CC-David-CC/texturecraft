//! Manual desktop saves share the atomic archive writer with autosave and headless saves.

use std::sync::Arc;
use std::time::Duration;

use craft::host::queue::Priority;
use craft::ui::runtime::windows::{WindowAction, WindowHost};
use egui::ViewportId;
use texturecraft_engine::formats::project_file::SaveProgress;

// PLAN: assumed bk.A1's module path `crate::jobs::{Taken, take}`, the hub-lib `save_jobs` field and bake-w6's `SaveJob` without `output`; none is in this tree until those sets land
use crate::jobs::{Taken, take};

use crate::{
    TextureCraftApp,
    i18n::{tr, trf},
    state::Unsaved,
};

mod save_job;

pub(crate) use save_job::SaveJob;

const SAVE_POLL_INTERVAL: Duration = Duration::from_millis(80);

pub(crate) fn is_save(id: &str) -> bool {
    matches!(id, "file.save" | "file.saveAs" | "file.saveCopy")
}

impl TextureCraftApp {
    pub(crate) fn start_save(&mut self, path: &str, adopt: bool, for_prompt: bool, remember: bool) -> bool {
        if self.save_job.is_some() {
            self.toast(tr("A project save is already running"), true);
            return false;
        }

        if let Some(queued) = self.paint_release.defer_save(path, adopt, for_prompt, remember) {
            if !queued {
                self.toast(tr("A project save is already running"), true);
            }
            return queued;
        }

        if let Err(error) = self.session.end_stroke() {
            self.toast(error.to_string(), true);
            return false;
        }

        let task = self.session.save_task(path, adopt);
        let progress = Arc::new(SaveProgress::default());
        let worker_progress = progress.clone();
        let project_id = self.session.project_id;
        self.save_jobs.submit(project_id, Priority::VISIBLE, move |_| task.run(Some(&worker_progress)));
        self.save_job = Some(SaveJob { progress, project_id, for_prompt, remember, quit_requested_by: None });
        true
    }

    /// Wait for the save running in the background and apply its result as `poll_save` does, but
    /// without any close or prompt handling: for a restart that must not drop the file the user
    /// asked for (a Save As still writing). The message of a failed save is returned for the
    /// restart notice
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn finish_save_before_restart(&mut self) -> Option<String> {
        let job = self.save_job.take()?;
        // The restart cannot go on without the user's file: wait for the save however long it takes
        self.save_jobs.finish(Duration::MAX);
        let failure = match take(&self.save_jobs, &job.project_id) {
            Taken::Done(Ok(output)) => {
                output.apply(&mut self.session);
                if job.remember {
                    crate::windows::remember(self, &output.path);
                }
                return None;
            }
            Taken::Done(Err(error)) => trf("Could not save project: {error}", &[("error", &error)]),
            Taken::Running | Taken::Lost => tr("The project save worker stopped").to_owned(),
        };
        self.session.log.warn("Project", failure.clone());
        Some(failure)
    }

    pub(crate) fn hold_close_for_save(&mut self) -> bool {
        let Some(job) = &mut self.save_job else { return false };

        // A close on a replacement project still waits for the outstanding archive
        job.quit_requested_by = Some(self.session.project_id);
        true
    }

    pub(crate) fn close_waiting_for_save(&self) -> bool {
        self.save_job.as_ref().is_some_and(|job| job.quit_requested_by == Some(self.session.project_id))
    }

    pub(crate) fn cancel_close_after_save(&mut self) {
        self.quit_after_stroke = None;
        if let Some(job) = &mut self.save_job {
            job.quit_requested_by = None;
        }
    }

    pub(crate) fn resume_close_after_stroke(&mut self, ctx: &egui::Context) {
        let Some(project_id) = self.quit_after_stroke else { return };

        if project_id == self.session.project_id && self.session.stroke_active() {
            return;
        }

        self.quit_after_stroke = None;
        if project_id == self.session.project_id && !crate::windows::close_requested(self) {
            let _ = WindowHost::of(ctx).act(ViewportId::ROOT, WindowAction::Close);
        }
    }

    pub(crate) fn save_progress(&self) -> Option<f32> {
        self.save_job.as_ref().map(|job| job.progress.fraction())
    }

    pub(crate) fn poll_save(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.save_job else { return };

        let result = match take(&self.save_jobs, &job.project_id) {
            Taken::Done(result) => result.map_err(|error| error.to_string()),
            // The progress bar follows the running save
            Taken::Running => {
                ctx.request_repaint_after(SAVE_POLL_INTERVAL);
                return;
            }
            Taken::Lost => Err(tr("The project save worker stopped").into()),
        };

        let Some(job) = self.save_job.take() else { return };
        let same_project = job.project_id == self.session.project_id;
        let quit_requested = job.quit_requested_by == Some(self.session.project_id);
        let continue_prompt = same_project && job.for_prompt && self.saving_for_prompt;
        if continue_prompt {
            self.saving_for_prompt = false;
        }

        let save_succeeded = result.is_ok();
        match result {
            Ok(output) => {
                output.apply(&mut self.session);
                if job.remember {
                    crate::windows::remember(self, &output.path);
                }

                if continue_prompt {
                    self.prompt_saved = !self.session.modified && !self.session.stroke_active() && !quit_requested;
                }

                self.toast(trf("Saved {path}", &[("path", &output.path)]), false);
            }
            Err(error) => {
                let message = trf("Could not save project: {error}", &[("error", &error)]);
                self.session.log.warn("Project", message.clone());
                self.toast(message, true);
            }
        }

        if quit_requested {
            if self.session.stroke_active() {
                self.quit_after_stroke = Some(self.session.project_id);
            } else if !self.session.modified && (save_succeeded || !same_project) {
                // A replacement project's own close only needs the previous writer to finish
                self.ui.windows.unsaved = None;
                let _ = WindowHost::of(ctx).act(ViewportId::ROOT, WindowAction::Close);
            } else {
                crate::windows::ask_to_save(self, Unsaved::Quit);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use egui::{ViewportCommand, ViewportEvent};
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT as _, Queryable as _};
    use texturecraft_engine::{
        EngineError, Result,
        file_cmds::{SaveOutput, SaveTask},
    };

    use super::*;

    fn harness() -> Harness<'static, TextureCraftApp> {
        let mut session = texturecraft_engine::sample_session(256, 64).unwrap();
        session.modified = true;
        let mut h = Harness::builder()
            .with_size(egui::vec2(1600.0, 960.0))
            .with_context_setup(crate::framework::install_headless)
            .build_eframe(|cc| TextureCraftApp::new(cc, session));

        // Match English labels independently of the system locale
        h.state_mut().ui.prefs.language = "en".into();
        h.run_steps(2);
        h
    }

    fn temp_file(test: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("tc-manual-save-{test}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("project.tcraft")
    }

    /// A save the test finishes by hand, so the close lands while it is still running
    fn start_held_save(h: &mut Harness<'_, TextureCraftApp>, path: &std::path::Path, adopt: bool) -> (SaveTask, mpsc::Sender<Result<SaveOutput>>) {
        let app = h.state_mut();
        let task = app.session.save_task(&path.display().to_string(), adopt);
        let (sender, output) = mpsc::channel::<Result<SaveOutput>>();
        let project_id = app.session.project_id;
        // The job returns what the test sends; a test that drops its sender lets the job end as a failed save
        app.save_jobs
            .submit(project_id, Priority::VISIBLE, move |_| output.recv().unwrap_or_else(|_| Err(EngineError::Other("the test dropped its save".into()))));
        app.save_job = Some(SaveJob { progress: Arc::default(), project_id, for_prompt: false, remember: false, quit_requested_by: None });
        (task, sender)
    }

    /// The text of a shown error notice
    fn shown_error(h: &Harness<'_, TextureCraftApp>) -> Option<String> {
        h.state().notices.shown().into_iter().find(|notice| notice.error).map(|notice| notice.text)
    }

    fn request_close(h: &mut Harness<'_, TextureCraftApp>) {
        h.input_mut().viewports.entry(ViewportId::ROOT).or_default().events.push(ViewportEvent::Close);
        h.step();
        h.input_mut().viewports.entry(ViewportId::ROOT).or_default().events.clear();
        h.run_steps(2);
    }

    /// Hands the worker's result over and reports whether the app asked to close in the next frames
    fn finish(h: &mut Harness<'_, TextureCraftApp>, task: SaveTask, sender: &mpsc::Sender<Result<SaveOutput>>) -> bool {
        sender.send(task.run(None)).unwrap();
        sends_close(h)
    }

    /// Whether the app asks to close in the next frames
    fn sends_close(h: &mut Harness<'_, TextureCraftApp>) -> bool {
        (0..3).any(|_| {
            h.step();
            h.output().viewport_output.get(&ViewportId::ROOT).is_some_and(|v| v.commands.contains(&ViewportCommand::Close))
        })
    }

    fn prompt_is_usable(h: &Harness<'_, TextureCraftApp>) -> bool {
        ["Save", "Don't Save", "Cancel"].iter().all(|label| !h.get_by_role_and_label(egui::Role::Button, label).accesskit_node().is_disabled())
    }

    fn with_a_running_rebake(h: &mut Harness<'_, TextureCraftApp>) {
        use serde_json::json;

        // The app harness uses a real stale map so a canceled job can become eligible again
        let app = h.state_mut();
        texturecraft_engine::execute(&mut app.session, "bake.run", &json!({"resolution": 16, "cpu": true, "maps": ["position"]})).unwrap();
        app.run("bake.autoRebake", json!({"map": "position"})).unwrap();
        let position_mode = &app.session.doc.project.texture_sets[0].bake.maps.position.parameters.normalization;
        let changed_mode = if *position_mode == texturecraft_engine::core::PositionMode::BoundingBox { "boundingSphere" } else { "boundingBox" };
        app.run("bake.settings", json!({"positionMode": changed_mode})).unwrap();
        app.ui.mode = crate::state::Mode::Baking;
        app.session.modified = false;
        poll_rebake_until_settled(h);

        assert!(h.state().bake.as_ref().is_some_and(|job| job.rebake.is_some()));
    }

    fn poll_rebake_until_settled(h: &mut Harness<'_, TextureCraftApp>) {
        let context = h.ctx.clone();
        let app = h.state_mut();
        crate::auto_rebake::poll(app, &context);
        app.last_time += 1.0;
        crate::auto_rebake::poll(app, &context);
    }

    #[test]
    fn quitting_while_saving_keeps_automatic_rebakes_stopped() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();
        with_a_running_rebake(&mut h);
        let file = temp_file("close-with-rebake");
        let (task, sender) = start_held_save(&mut h, &file, true);

        assert!(crate::windows::close_requested(h.state_mut()));
        assert!(h.state().ui.windows.unsaved.is_none());
        assert!(h.state().bake.is_none(), "Quit stops the previous rebake");
        poll_rebake_until_settled(&mut h);

        assert!(h.state().bake.is_none(), "the rebake must wait while Quit is pending");
        assert!(finish(&mut h, task, &sender), "after saving, Quit can close the clean project");
        assert!(h.state().ui.windows.unsaved.is_none());
    }

    #[test]
    fn canceling_quit_while_saving_allows_an_automatic_rebake_again() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();
        with_a_running_rebake(&mut h);
        let file = temp_file("cancel-close-with-rebake");
        let (_task, _sender) = start_held_save(&mut h, &file, true);
        h.state_mut().session.modified = true;

        request_close(&mut h);
        assert!(h.state().close_waiting_for_save());

        // The action buttons are disabled while the writer is active; Escape answers as the dialog's close action does
        h.key_press(egui::Key::Escape);
        h.run_steps(2);
        poll_rebake_until_settled(&mut h);

        assert!(h.state().ui.windows.unsaved.is_none());
        assert!(h.state().save_job.is_some());
        assert!(h.state().bake.as_ref().is_some_and(|job| job.rebake.is_some()));
    }

    #[test]
    fn closing_after_a_released_stroke_waits_for_a_running_save() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();
        let file = temp_file("close-after-release");
        let (task, sender) = start_held_save(&mut h, &file, true);
        let app = h.state_mut();
        app.session.modified = false;
        app.quit_after_stroke = Some(app.session.project_id);

        assert!(!sends_close(&mut h));
        assert!(finish(&mut h, task, &sender));
        assert!(file.exists());
    }

    #[test]
    fn closing_during_a_regular_save_quits_once_it_has_saved() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let file = temp_file("close-then-saved");
        let mut h = harness();
        h.state_mut().session.path = Some(file.display().to_string());
        let (task, sender) = start_held_save(&mut h, &file, true);

        request_close(&mut h);
        assert_eq!(h.state().ui.windows.unsaved, Some(Unsaved::Quit), "the changes are not written yet");
        assert!(h.get_by_role_and_label(egui::Role::Button, "Save").accesskit_node().is_disabled(), "the prompt waits for the running save");
        let closed = finish(&mut h, task, &sender);

        assert!(closed, "the close goes on after the save");
        assert!(file.exists());
        assert!(!h.state().session.modified);
        assert!(h.state().ui.windows.unsaved.is_none(), "no question is left once the changes are saved");
    }

    #[test]
    fn closing_during_a_failed_save_keeps_a_usable_prompt() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let file = temp_file("close-then-failed").with_file_name("missing").join("project.tcraft");
        let mut h = harness();
        let (task, sender) = start_held_save(&mut h, &file, true);

        request_close(&mut h);
        let closed = finish(&mut h, task, &sender);

        assert!(!closed);
        assert!(h.state().session.modified);
        assert_eq!(h.state().ui.windows.unsaved, Some(Unsaved::Quit));
        assert!(prompt_is_usable(&h), "the prompt answers again after the failed write");

        let message = shown_error(&h).expect("the failed write shows an error");
        assert!(message.contains("Could not save project"), "{message}");
        let announced = h.get_all_by_label(&message).any(|node| node.accesskit_node().live() == egui::accesskit::Live::Polite);
        assert!(announced, "the save error is announced away from focus");
    }

    #[test]
    fn autosave_failure_is_announced_until_a_successful_save() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();
        let path = std::path::PathBuf::from("backup.tcraft");
        let context = egui::Context::default();

        h.state().autosave_notice.reporter(&context).report(path.clone(), Err("disk full".into()));
        h.run_steps(2);

        let message = shown_error(&h).expect("the failed autosave shows an error");
        assert!(
            h.get_all_by_label(&message).any(|node| node.accesskit_node().live() == egui::accesskit::Live::Polite),
            "the failure is announced away from focus"
        );

        h.state().autosave_notice.reporter(&context).report(path, Ok(()));
        h.run_steps(2);

        assert!(h.state().notices.shown().iter().all(|notice| notice.text != message), "a successful save takes the failure back");
    }

    #[test]
    fn closing_during_a_save_a_copy_keeps_the_prompt() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let file = temp_file("close-then-copied");
        let mut h = harness();
        let (task, sender) = start_held_save(&mut h, &file, false);

        request_close(&mut h);
        let closed = finish(&mut h, task, &sender);

        assert!(!closed, "a copy leaves the project's own changes unsaved");
        assert!(file.exists());
        assert!(h.state().session.modified);
        assert_eq!(h.state().ui.windows.unsaved, Some(Unsaved::Quit));
        assert!(prompt_is_usable(&h));
    }

    #[test]
    fn closing_during_a_save_keeps_the_prompt_for_later_edits() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let file = temp_file("close-then-edited");
        let mut h = harness();
        h.state_mut().session.path = Some(file.display().to_string());
        let (task, sender) = start_held_save(&mut h, &file, true);
        let rename = h.state_mut().run("textureSet.rename", serde_json::json!({"ts": 0, "name": "Edited while saving"}));
        assert!(rename.is_some());

        request_close(&mut h);
        let closed = finish(&mut h, task, &sender);

        assert!(!closed, "the edit made after the snapshot is not in the file");
        assert!(h.state().session.modified);
        assert_eq!(h.state().ui.windows.unsaved, Some(Unsaved::Quit));
        assert!(prompt_is_usable(&h));
    }

    #[test]
    fn an_edit_after_a_clean_close_asks_once_the_save_returns() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let file = temp_file("clean-close-then-edited");
        let mut h = harness();
        h.state_mut().session.modified = false;
        h.state_mut().session.path = Some(file.display().to_string());
        let (task, sender) = start_held_save(&mut h, &file, true);

        request_close(&mut h);
        assert!(h.state().ui.windows.unsaved.is_none(), "nothing to ask while the project is clean");
        let rename = h.state_mut().run("textureSet.rename", serde_json::json!({"ts": 0, "name": "Edited while saving"}));
        assert!(rename.is_some());
        let closed = finish(&mut h, task, &sender);

        assert!(!closed);
        assert!(h.state().session.modified);
        assert_eq!(h.state().ui.windows.unsaved, Some(Unsaved::Quit), "the close asks about the edit instead of being dropped");
        assert!(prompt_is_usable(&h));
    }

    /// A clean project closed during its save, with paint still held down when the save returns
    fn stroke_open_when_the_save_returns(test: &str) -> Harness<'static, TextureCraftApp> {
        let file = temp_file(test);
        let mut h = harness();
        h.state_mut().session.modified = false;
        h.state_mut().session.path = Some(file.display().to_string());
        let (task, sender) = start_held_save(&mut h, &file, true);
        request_close(&mut h);
        h.state_mut().session.begin_stroke_uv(texturecraft_engine::geom::glam::Vec2::splat(0.5), 1.0).unwrap();

        let closed = finish(&mut h, task, &sender);

        assert!(!closed, "the open stroke may still change the project");
        assert!(h.state().session.stroke_active());
        assert!(h.state().ui.windows.unsaved.is_none());
        h
    }

    #[test]
    fn a_stroke_open_when_the_save_returns_asks_once_it_is_painted() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = stroke_open_when_the_save_returns("stroke-painted");

        h.state_mut().session.end_stroke().unwrap();
        let closed = sends_close(&mut h);

        assert!(!closed);
        assert!(h.state().session.modified);
        assert_eq!(h.state().ui.windows.unsaved, Some(Unsaved::Quit), "the close asks about the painted stroke");
    }

    #[test]
    fn a_stroke_open_when_the_save_returns_quits_once_it_is_canceled() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = stroke_open_when_the_save_returns("stroke-canceled");

        h.state_mut().session.cancel_stroke();
        let closed = sends_close(&mut h);

        assert!(closed, "nothing is left to save, so the close goes on");
        assert!(h.state().ui.windows.unsaved.is_none());
    }

    #[test]
    fn opening_another_project_drops_the_close_that_waited_for_a_stroke() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = stroke_open_when_the_save_returns("stroke-replaced");

        h.state_mut().session = texturecraft_engine::sample_session(256, 64).unwrap();
        let closed = sends_close(&mut h);

        assert!(!closed, "the old project's close does not quit the new one");
        assert!(h.state().ui.windows.unsaved.is_none());
        assert!(h.state().quit_after_stroke.is_none());
    }

    #[test]
    fn replacing_the_project_during_a_save_drops_its_pending_close() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for stroke_active in [false, true] {
            let test = if stroke_active { "replace-saving-stroke" } else { "replace-saving-dirty" };
            let file = temp_file(test);
            let mut h = harness();
            h.state_mut().session.modified = false;
            let (task, sender) = start_held_save(&mut h, &file, true);

            request_close(&mut h);
            assert_eq!(h.state().save_job.as_ref().unwrap().quit_requested_by, Some(h.state().session.project_id));
            h.state_mut().session = texturecraft_engine::sample_session(256, 64).unwrap();
            if stroke_active {
                h.state_mut().session.begin_stroke_uv(texturecraft_engine::geom::glam::Vec2::splat(0.5), 1.0).unwrap();
            } else {
                assert!(h.state_mut().run("textureSet.rename", serde_json::json!({"ts": 0, "name": "Replacement edit"})).is_some());
            }

            assert!(!finish(&mut h, task, &sender));
            assert!(file.exists(), "the old archive still finished");
            assert!(h.state().session.path.is_none(), "the replacement does not adopt the old archive");
            assert!(h.state().ui.windows.unsaved.is_none(), "the old close does not prompt about the replacement");
            if stroke_active {
                h.state_mut().session.cancel_stroke();
                assert!(!sends_close(&mut h), "the old close does not survive the replacement's stroke");
            }
        }
    }

    #[test]
    fn replacing_a_project_with_an_open_quit_prompt_discards_its_answer() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let file = temp_file("replace-prompt");
        let mut h = harness();
        let (task, sender) = start_held_save(&mut h, &file, true);
        request_close(&mut h);
        assert_eq!(h.state().ui.windows.unsaved, Some(Unsaved::Quit));

        let ctx = h.ctx.clone();
        let result = crate::control::handle(h.state_mut(), &ctx, "command.run", &serde_json::json!({ "id": "file.close" }));
        assert_eq!(result["ok"], true);
        assert!(!finish(&mut h, task, &sender));

        assert!(h.state().ui.windows.unsaved.is_none(), "the discarded project's prompt cannot act on the replacement");
    }

    #[test]
    fn closing_the_replacement_waits_for_the_original_archive() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let file = temp_file("close-replacement");
        let mut h = harness();
        let (task, sender) = start_held_save(&mut h, &file, true);
        let replacement = texturecraft_engine::sample_session(256, 64).unwrap();
        h.state_mut().session.switch_to(replacement);

        assert!(crate::windows::close_requested(h.state_mut()), "the new close must hold the process open for the pending write");
        let closed = finish(&mut h, task, &sender);

        assert!(file.exists());
        assert!(closed, "the replacement's own close resumes once the writer finishes");
        assert!(h.state().session.path.is_none());
        assert!(h.state().ui.windows.unsaved.is_none());
    }

    #[test]
    fn closing_the_replacement_resumes_after_the_original_save_fails() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let file = temp_file("close-replacement-after-failure").with_file_name("missing").join("project.tcraft");
        let mut h = harness();
        let (task, sender) = start_held_save(&mut h, &file, true);
        let replacement = texturecraft_engine::sample_session(256, 64).unwrap();
        h.state_mut().session.switch_to(replacement);

        request_close(&mut h);
        assert!(!sends_close(&mut h), "the replacement waits for the original save");
        let result = task.run(None);
        assert!(result.is_err(), "the original write fails");
        sender.send(result).unwrap();

        assert!(sends_close(&mut h), "the replacement's own close resumes after the failed write");
        assert!(h.state().ui.windows.unsaved.is_none());
    }

    #[test]
    fn canceling_a_stroke_after_a_successful_save_leaves_the_saved_edits_clean() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let file = temp_file("saved-then-cancel-stroke");
        let mut h = harness();
        let (task, sender) = start_held_save(&mut h, &file, true);
        h.state_mut().session.begin_stroke_uv(texturecraft_engine::geom::glam::Vec2::splat(0.5), 1.0).unwrap();

        assert!(!finish(&mut h, task, &sender));
        h.state_mut().session.cancel_stroke();

        assert!(!crate::windows::close_requested(h.state_mut()), "the saved edits and canceled stroke need no second save");
    }

    #[test]
    fn dismissing_the_prompt_during_a_save_cancels_the_quit() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let file = temp_file("close-then-dismissed");
        let mut h = harness();
        h.state_mut().session.path = Some(file.display().to_string());
        let (task, sender) = start_held_save(&mut h, &file, true);
        request_close(&mut h);
        assert!(h.get_by_role_and_label(egui::Role::Button, "Cancel").accesskit_node().is_disabled(), "the replies wait for the save");

        // Escape answers as the dialog's close action does, which stays live while the replies wait
        h.key_press(egui::Key::Escape);
        h.run_steps(2);
        assert!(h.state().ui.windows.unsaved.is_none(), "the prompt is dismissed while the save runs");

        let closed = finish(&mut h, task, &sender);

        assert!(!closed, "a dismissed prompt keeps the app open");
        assert!(!h.state().session.modified);
    }
}
