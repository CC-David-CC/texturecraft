//! Desktop Open and New Project build a session on a worker. The current project stays
//! visible with editing disabled. Owner control requests wait until the load settles.
//! Cancel disconnects the result channel, so a read already in progress can finish
//! without replacing the project or retaining the loaded session.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use serde_json::{Value, json};
use texturecraft_engine::copy_claim::CopyClaim;

use crate::{
    TextureCraftApp,
    i18n::{tr, trf},
    state::Mode,
};

mod after_load;
mod load_job;

pub(crate) use after_load::AfterLoad;
pub(crate) use load_job::LoadJob;

/// How often a running load is looked at while nothing else repaints the window
const LOAD_POLL_INTERVAL: Duration = Duration::from_millis(80);

impl TextureCraftApp {
    /// Validate the request, then read it on a worker. The current session remains in the window.
    pub(crate) fn start_load(&mut self, params: Value, after: AfterLoad, remaining_paths: VecDeque<PathBuf>) -> bool {
        self.start_load_with_claim(params, after, remaining_paths, None)
    }

    pub(crate) fn start_recovery_load(&mut self, path: &str, claim: CopyClaim) -> bool {
        let after = AfterLoad::Open { path: path.into() };
        self.start_load_with_claim(json!({"path": path}), after, VecDeque::new(), Some(claim))
    }

    fn start_load_with_claim(&mut self, params: Value, after: AfterLoad, remaining_paths: VecDeque<PathBuf>, claim: Option<CopyClaim>) -> bool {
        if self.loading() {
            self.toast(tr("A project is already loading"), true);
            return false;
        }

        self.poll_stopping_load();
        if self.stopping_load.is_some() {
            self.toast(tr("The canceled load is still stopping"), true);
            return false;
        }

        self.ui.prefs.apply_resource_limits();
        let command = match after {
            AfterLoad::Open { .. } => "file.open",
            AfterLoad::Create(_) => "file.new",
        };
        let task = match self.session.load_task(command, &params) {
            Ok(task) => task,
            Err(error) => {
                self.toast(error.to_string(), true);
                return false;
            }
        };

        let file_name = task.file_name();
        let project_id = self.session.project_id;
        let saved_data_revision = self.session.saved_data_revision();
        let (sender, output) = mpsc::sync_channel(1);

        // A canceled worker drops its result before signaling completion; a worker that never started drops both
        let (done, finished) = mpsc::channel();
        let spawned = std::thread::Builder::new().name("texturecraft-load".into()).spawn(move || {
            let result = task.run();

            // The copy must remain claimed until the worker finishes reading it
            drop(claim);
            let _ = sender.send(result);
            let _ = done.send(());
        });
        if let Err(error) = spawned {
            log::warn!("could not start the project loader: {error}");
        }

        self.load_job = Some(LoadJob { file_name, output, finished, after, project_id, saved_data_revision, remaining_paths, cancel_focus_requested: false });
        true
    }

    /// Cancel adoption immediately and let the current read finish on its worker.
    pub(crate) fn cancel_load(&mut self) {
        let Some(job) = self.load_job.take() else { return };

        drop(job.output);
        self.stopping_load = Some(job.finished);
        self.restore_load_form(job.after, job.project_id);
        self.toast(trf("Canceled loading {name}", &[("name", &job.file_name)]), false);
    }

    fn restore_load_form(&mut self, after: AfterLoad, project_id: u64) {
        if let AfterLoad::Create(form) = after
            && self.session.project_id == project_id
        {
            crate::new_project_advanced::reopen(self, *form);
        }
    }

    fn poll_stopping_load(&mut self) {
        if self.stopping_load.as_ref().is_some_and(|finished| !matches!(finished.try_recv(), Err(mpsc::TryRecvError::Empty))) {
            self.stopping_load = None;
        }
    }

    pub(crate) fn poll_load(&mut self, ctx: &egui::Context) {
        self.poll_stopping_load();
        let Some(job) = &self.load_job else { return };

        let result = match job.output.try_recv() {
            Ok(result) => result.map_err(|error| error.to_string()),
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(LOAD_POLL_INTERVAL);
                return;
            }
            Err(mpsc::TryRecvError::Disconnected) => Err(tr("The project loader stopped").into()),
        };

        let Some(job) = self.load_job.take() else { return };
        ctx.request_repaint();

        // A load may only replace the document state it started from
        let result = match result {
            Ok(_) if job.project_id != self.session.project_id || job.saved_data_revision != self.session.saved_data_revision() => {
                Err(tr("The open project changed while loading, so the loaded project was not opened").into())
            }
            other => other,
        };

        match result {
            Ok(next) => {
                // Only synchronous command callers need a full JSON inspection of the loaded project
                self.session.switch_to(next);
                self.project_replaced();
                if matches!(job.after, AfterLoad::Open { .. }) {
                    self.detach_autosave_copy();
                }
                self.release_changed_autosave_claim();

                let message = if matches!(job.after, AfterLoad::Create(_)) { "Created {name}" } else { "Opened {name}" };
                self.toast(trf(message, &[("name", &job.file_name)]), false);

                match job.after {
                    AfterLoad::Open { path } => {
                        crate::windows::remember(self, &path);
                        self.ui.mode = Mode::Painting;
                        self.offer_newer_copies();
                    }
                    AfterLoad::Create(form) => crate::new_project_advanced::complete_create(self, *form),
                }

                crate::web_files::continue_drop(self, job.remaining_paths);
            }
            Err(error) => {
                self.session.log.warn("Project", error.clone());
                self.toast(error, true);

                if let AfterLoad::Open { path } = &job.after {
                    self.recovery_failed(path);
                }
                self.restore_load_form(job.after, job.project_id);
            }
        }
    }

    /// Whether a project is loading and the current project is unavailable for editing.
    pub fn loading(&self) -> bool {
        self.load_job.is_some()
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT as _, Queryable as _};
    use serde_json::json;
    use texturecraft_engine::Session;

    use super::*;
    use crate::new_project_advanced::NewProjectDialog;
    use crate::state::NewProject;

    const QUAD: &str = "v -1 -1 0\nv 1 -1 0\nv 1 1 0\nv -1 1 0\nvt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\nf 1/1 2/2 3/3 4/4\n";

    fn harness() -> Harness<'static, TextureCraftApp> {
        let mut session = texturecraft_engine::sample_session(256, 64).unwrap();
        session.modified = true;

        // Keep camera glides active over several worker polls
        let mut h = Harness::builder()
            .with_size(egui::vec2(1600.0, 960.0))
            .with_step_dt(0.01)
            .with_context_setup(crate::framework::install_headless)
            .build_eframe(|cc| TextureCraftApp::new(cc, session));

        // Match English labels independently of the system locale
        h.state_mut().ui.prefs.language = "en".into();
        h.run_steps(2);
        h
    }

    /// A load the test finishes by hand: the worker's answer is whatever the test sends.
    fn start_held_load(h: &mut Harness<'_, TextureCraftApp>, after: AfterLoad) -> mpsc::Sender<texturecraft_engine::Result<Session>> {
        let (sender, output) = mpsc::channel();
        let (_, finished) = mpsc::channel();
        let app = h.state_mut();
        app.load_job = Some(LoadJob {
            file_name: "wall.obj".into(),
            output,
            finished,
            after,
            project_id: app.session.project_id,
            saved_data_revision: app.session.saved_data_revision(),
            remaining_paths: VecDeque::new(),
            cancel_focus_requested: false,
        });
        h.run_steps(3);
        sender
    }

    /// The values of the open New Project form, if one is open.
    fn form(h: &Harness<'_, TextureCraftApp>) -> Option<NewProject> {
        h.state().framework_dialogs.get::<NewProjectDialog>().map(|dialog| dialog.value().clone())
    }

    fn new_wall() -> Session {
        Session::from_mesh_bytes("quad.obj", QUAD.as_bytes(), 128, "Wall").unwrap()
    }

    fn open_after() -> AfterLoad {
        AfterLoad::Open { path: "wall.tcraft".into() }
    }

    #[test]
    fn the_window_keeps_drawing_and_offers_cancel_while_a_project_loads() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();
        let (name, revision) = (h.state().session.doc.project.name.clone(), h.state().session.revision);
        let _held = start_held_load(&mut h, open_after());

        h.run_steps(5);

        assert!(h.query_by_role_and_label(egui::accesskit::Role::ProgressIndicator, "Opening wall.obj").is_some(), "the status bar names the file");
        assert!(h.query_by_label("Cancel").is_some());
        assert_eq!((h.state().session.doc.project.name.as_str(), h.state().session.revision), (name.as_str(), revision));
    }

    #[test]
    fn canceling_keeps_the_project_exactly_as_it_was() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();
        let (name, revision) = (h.state().session.doc.project.name.clone(), h.state().session.revision);
        let sender = start_held_load(&mut h, open_after());

        h.get_by_label("Cancel").click();
        h.run_steps(3);

        assert!(h.state().load_job.is_none());

        // The worker's answer arrives later and is never adopted
        let _ = sender.send(Ok(new_wall()));
        h.run_steps(3);

        let session = &h.state().session;
        assert_eq!((session.doc.project.name.as_str(), session.revision, session.modified), (name.as_str(), revision, true));
    }

    #[test]
    fn a_file_that_fails_to_load_says_so_and_changes_nothing() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();
        let (name, revision) = (h.state().session.doc.project.name.clone(), h.state().session.revision);
        let sender = start_held_load(&mut h, open_after());

        sender.send(Err(texturecraft_engine::EngineError::BadParams { cmd: "file.open".into(), msg: "cannot read wall.tcraft: gone".into() })).unwrap();
        h.run_steps(3);

        let app = h.state();
        assert!(app.load_job.is_none());
        assert!(app.notices.shown().last().is_some_and(|toast| toast.error && toast.text.contains("cannot read wall.tcraft")));
        assert_eq!((app.session.doc.project.name.as_str(), app.session.revision, app.session.modified), (name.as_str(), revision, true));
    }

    #[test]
    fn a_finished_load_replaces_the_project() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();
        h.state_mut().ui.mode = Mode::Baking;
        let sender = start_held_load(&mut h, open_after());

        sender.send(Ok(new_wall())).unwrap();
        h.run_steps(3);

        let app = h.state();
        assert!(app.load_job.is_none());
        assert_eq!(app.session.doc.project.name, "Wall");
        assert_eq!(app.ui.mode, Mode::Painting);
    }

    #[test]
    fn a_matching_camera_does_not_inherit_the_previous_projects_glide() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();
        h.state_mut().run("camera.set", json!({"yaw": 70, "pitch": 30})).unwrap();
        h.state_mut().run("camera.view.front", json!({})).unwrap();
        let worker = start_held_load(&mut h, open_after());
        assert!(h.state().camera_glide.is_some());
        let camera = h.state().session.camera;
        let mut next = new_wall();
        next.camera = camera;
        let ctx = h.ctx.clone();

        worker.send(Ok(next)).unwrap();
        h.state_mut().poll_load(&ctx);
        h.run_steps(3);

        assert_eq!(h.state().session.doc.project.name, "Wall");
        assert_eq!(h.state().session.camera, camera);
    }

    #[test]
    fn quitting_during_a_load_keeps_the_original_projects_undo_history() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();
        let initial_name = h.state().session.doc.project.name.clone();
        h.state_mut().run("project.rename", json!({"name": "Unsaved edit"})).unwrap();
        let worker = start_held_load(&mut h, open_after());

        assert!(crate::windows::close_requested(h.state_mut()));
        drop(worker.send(Ok(new_wall())));
        h.run_steps(3);

        assert_eq!(h.state().ui.windows.unsaved, Some(crate::state::Unsaved::Quit));
        assert_eq!(h.state().session.doc.project.name, "Unsaved edit");
        assert!(h.state().session.modified);

        h.state_mut().session.undo().unwrap();
        assert_eq!(h.state().session.doc.project.name, initial_name);
    }

    #[test]
    fn a_window_close_keeps_unsaved_edits_when_a_load_is_ready() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();
        let original_name = h.state().session.doc.project.name.clone();
        let original_id = h.state().session.project_id;
        let edited_name = "Unsaved edit";
        h.state_mut().run("project.rename", json!({ "name": edited_name })).unwrap();
        let worker = start_held_load(&mut h, open_after());
        let loaded = new_wall();
        let loaded_mesh = std::sync::Arc::downgrade(&loaded.mesh);

        h.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close);
        worker.send(Ok(loaded)).unwrap();
        h.step();
        h.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default().events.clear();

        assert_eq!(h.state().session.project_id, original_id, "the close must keep the project with unsaved edits");
        assert_eq!(h.state().session.doc.project.name, edited_name);
        assert!(h.state().session.modified);
        assert_eq!(h.state().ui.windows.unsaved, Some(crate::state::Unsaved::Quit));
        assert!(h.output().viewport_output[&egui::ViewportId::ROOT].commands.contains(&egui::ViewportCommand::CancelClose));
        assert!(loaded_mesh.upgrade().is_none(), "the ready result must release its mesh");

        h.state_mut().session.undo().unwrap();
        assert_eq!(h.state().session.doc.project.name, original_name);
    }

    #[test]
    fn commands_and_a_second_load_wait_while_a_project_loads() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();
        let revision = h.state().session.revision;
        let _held = start_held_load(&mut h, open_after());

        assert!(h.state_mut().run("layer.add.paint", json!({})).is_none(), "the old project cannot be edited");
        assert!(!h.state_mut().start_load(json!({"path": "other.tcraft"}), open_after(), VecDeque::new()));
        assert_eq!(h.state().session.revision, revision);
        assert!(h.state().load_job.as_ref().is_some_and(|job| job.file_name == "wall.obj"), "the first load goes on");
    }

    #[test]
    fn a_failed_create_keeps_the_unsaved_mark() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();
        let sender = start_held_load(&mut h, AfterLoad::Create(Box::default()));

        sender.send(Err(bad_mesh())).unwrap();
        h.run_steps(3);

        assert!(h.state().session.modified);
    }

    fn bad_mesh() -> texturecraft_engine::EngineError {
        texturecraft_engine::EngineError::BadParams { cmd: "file.new".into(), msg: "cannot read wall.obj".into() }
    }

    #[test]
    fn creating_hides_the_form_and_a_failure_brings_it_back() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();
        let sender = start_held_load(&mut h, AfterLoad::Create(Box::default()));
        assert!(form(&h).is_none());

        sender.send(Err(bad_mesh())).unwrap();
        h.run_steps(3);

        assert!(form(&h).is_some(), "the form is back with what was chosen");
    }

    #[test]
    fn canceling_a_creation_brings_the_form_back_and_keeps_the_unsaved_mark() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();
        let _held = start_held_load(&mut h, AfterLoad::Create(Box::default()));

        h.get_by_label("Cancel").click();
        h.run_steps(3);

        assert!(form(&h).is_some());
        assert!(h.state().session.modified, "\"Don't save\" does not stand once the new project is not made");
    }

    #[test]
    fn a_canceled_load_that_is_still_running_blocks_another_one() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();
        let (sender, output) = mpsc::channel();
        h.state_mut().stopping_load = Some(output);

        assert!(!h.state_mut().start_load(json!({"path": "other.tcraft"}), open_after(), VecDeque::new()), "the canceled worker still holds its memory");
        assert!(h.state().load_job.is_none());

        drop(sender);
        let missing = std::env::temp_dir().join("tc-no-such-project.tcraft").display().to_string();
        assert!(h.state_mut().start_load(json!({"path": missing}), open_after(), VecDeque::new()), "once the worker is gone a load can start");
    }

    #[test]
    fn a_project_replaced_while_loading_is_not_replaced_again() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();
        let sender = start_held_load(&mut h, open_after());
        let replaced = new_wall();
        let replacement_id = replaced.project_id;
        h.state_mut().session.switch_to(replaced);

        sender.send(Ok(Session::from_mesh_bytes("quad.obj", QUAD.as_bytes(), 128, "Late").unwrap())).unwrap();
        h.run_steps(3);

        let app = h.state();
        assert_eq!(app.session.doc.project.name, "Wall", "the project that replaced it stays");
        assert_eq!(app.session.project_id, replacement_id);
        assert!(app.notices.shown().last().is_some_and(|toast| toast.error));
    }

    #[test]
    fn canceled_results_release_each_mesh_without_another_open() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();

        for name in ["One", "Two", "Three"] {
            let worker = start_held_load(&mut h, open_after());
            let loaded = Session::from_mesh_bytes("quad.obj", QUAD.as_bytes(), 128, name).unwrap();
            let mesh = std::sync::Arc::downgrade(&loaded.mesh);
            let original_id = h.state().session.project_id;

            h.state_mut().cancel_load();
            drop(worker.send(Ok(loaded)));
            drop(worker);
            h.run_steps(3);

            assert!(mesh.upgrade().is_none(), "{name}'s canceled result still owns its mesh");
            assert_eq!(h.state().session.project_id, original_id);
        }
    }

    #[test]
    fn a_failed_creation_restores_the_submitted_form_after_reset() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();
        let form = NewProject { file: Some("wall.obj".into()), baked_maps: vec!["Wall_normal.png".into()], ..NewProject::default() };
        let worker = start_held_load(&mut h, AfterLoad::Create(Box::new(form.clone())));
        let ctx = h.ctx.clone();

        assert_eq!(crate::control::handle(h.state_mut(), &ctx, "ui.reset", &Value::Null)["ok"], true);
        worker.send(Err(bad_mesh())).unwrap();
        h.run_steps(3);

        assert_eq!(self::form(&h), Some(form));
    }

    #[test]
    fn a_separate_drop_does_not_join_the_pending_open() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();
        h.state_mut().session.modified = false;
        let worker = start_held_load(&mut h, open_after());

        crate::web_files::dropped_paths(h.state_mut(), ["other.tcraft".into(), "other.png".into()]);
        worker.send(Ok(new_wall())).unwrap();
        h.run_steps(3);

        assert_eq!(h.state().session.doc.project.name, "Wall");
        assert!(h.state().ui.windows.import_resources.is_none());
    }

    #[test]
    fn a_rejected_load_does_not_replay_its_drop_into_a_replacement() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();
        let worker = start_held_load(&mut h, open_after());
        h.state_mut().load_job.as_mut().unwrap().remaining_paths.push_back("wrong-project.png".into());

        h.state_mut().session.switch_to(new_wall());
        worker.send(Ok(new_wall())).unwrap();
        h.run_steps(3);

        assert!(h.state().ui.windows.import_resources.is_none());
    }

    #[test]
    fn an_edit_committed_while_loading_is_not_discarded() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();
        let worker = start_held_load(&mut h, open_after());
        let original_id = h.state().session.project_id;

        texturecraft_engine::execute(&mut h.state_mut().session, "project.rename", &json!({"name": "Edit committed during load"})).unwrap();
        worker.send(Ok(new_wall())).unwrap();
        h.run_steps(3);

        assert_eq!(h.state().session.project_id, original_id);
        assert_eq!(h.state().session.doc.project.name, "Edit committed during load");
        assert!(h.state().session.modified);
    }

    #[test]
    fn escape_cancels_a_load_with_hidden_chrome() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();
        // A modal dialog open when the load starts waits with the windows
        let ctx = h.ctx.clone();
        crate::windows::open_about(h.state_mut(), &ctx);
        h.run_steps(2);
        let _worker = start_held_load(&mut h, open_after());
        h.run_steps(2);

        let indicator = h.get_by_role_and_label(egui::accesskit::Role::ProgressIndicator, "Opening wall.obj");
        assert_eq!(indicator.accesskit_node().role(), egui::accesskit::Role::ProgressIndicator);
        assert!(indicator.accesskit_node().numeric_value().is_none());
        let cancel = h.get_by_label("Cancel");
        assert!(!cancel.accesskit_node().is_disabled());
        assert!(cancel.is_focused());

        h.key_press(egui::Key::Escape);
        h.run_steps(3);

        assert!(!h.state().loading());
        assert!(h.state().notices.shown().iter().any(|toast| toast.text.contains("Canceled loading")));
    }

    #[test]
    fn control_commands_reply_after_adoption() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();
        let worker = start_held_load(&mut h, open_after());
        let (control, requests) = mpsc::channel();
        h.state_mut().control = Some(craft::automation::ControlChannel::new(requests));
        let (rename, renamed) = craft::automation::ControlRequest::new("command.run", json!({"id": "project.rename", "params": {"name": "After open"}}));
        let (inspect, inspected) = craft::automation::ControlRequest::new("session.inspect", Value::Null);

        control.send(rename).unwrap();
        control.send(inspect).unwrap();
        h.run_steps(3);

        assert!(matches!(renamed.try_recv(), Err(mpsc::TryRecvError::Empty)));
        assert!(matches!(inspected.try_recv(), Err(mpsc::TryRecvError::Empty)));

        worker.send(Ok(new_wall())).unwrap();
        h.run_steps(4);

        assert_eq!(renamed.try_recv().unwrap()["ok"], true);
        assert_eq!(inspected.try_recv().unwrap()["result"]["project"], "After open");
        assert_eq!(h.state().session.doc.project.name, "After open");
    }

    #[test]
    fn the_live_agent_file_tools_cannot_replace_or_edit_during_a_load() {
        use texturecraft_automation::workspace::AuthorizedWorkspace;

        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();
        h.state_mut().session.switch_to(new_wall());
        h.state_mut().session.modified = false;
        let _worker = start_held_load(&mut h, open_after());
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("new.obj"), QUAD).unwrap();
        let scope = crate::agents::AgentScope { workspace: AuthorizedWorkspace::new(Some(folder.path()), Some(folder.path())).unwrap() };
        let ctx = h.ctx.clone();
        let original_id = h.state().session.project_id;

        for method in ["mesh.import", "mesh.reimport"] {
            let reply = crate::control::handle_agent(h.state_mut(), &ctx, method, &json!({"path": "new.obj"}), &scope);

            assert_eq!(reply["ok"], false, "{method}");
            assert!(reply["error"].as_str().unwrap().contains("A project is loading"), "{reply}");
            assert_eq!(h.state().session.project_id, original_id);
            assert!(!h.state().session.modified);
        }
    }
}
