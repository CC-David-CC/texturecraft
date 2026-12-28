//! File picks answer on a later frame; the tests answer them through `ui.pick`, without a window.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui::{ViewportCommand, ViewportEvent, ViewportId};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::{Value, json};
use texturecraft_engine::Session;
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::state::Unsaved;

use super::temp_dir::TempDir;

fn harness(modified: bool) -> Harness<'static, TextureCraftApp> {
    let mut session = texturecraft_engine::sample_session(256, 64).unwrap();
    session.modified = modified;
    let mut h = Harness::builder()
        .with_size(egui::vec2(1600.0, 960.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    h.run_steps(4);
    h
}

fn control(h: &mut Harness<'_, TextureCraftApp>, method: &str, params: &Value) -> Value {
    let ctx = h.ctx.clone();
    texturecraft_ui_egui::control::handle(h.state_mut(), &ctx, method, params)
}

/// The pick waiting for an answer, as `ui.inspect` reports it; `null` when none waits.
fn pending_pick(h: &mut Harness<'_, TextureCraftApp>) -> Value {
    control(h, "ui.inspect", &Value::Null)["result"]["pick"].clone()
}

/// Steps until a file pick waits, then answers it with `answer` (`ui.pick`).
fn answer(h: &mut Harness<'_, TextureCraftApp>, answer: Value) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while pending_pick(h).is_null() {
        assert!(Instant::now() < deadline, "no file pick was asked for");
        h.step();
    }
    let reply = control(h, "ui.pick", &answer);
    assert_eq!(reply["ok"], true, "ui.pick: {reply}");
}

fn files(path: &Path) -> Value {
    json!({ "files": [path.display().to_string()] })
}

fn save(path: &Path) -> Value {
    json!({ "save": path.display().to_string() })
}

fn cancel() -> Value {
    json!({ "cancel": true })
}

fn invoke(h: &mut Harness<'_, TextureCraftApp>, id: &str) {
    let ctx = h.ctx.clone();
    texturecraft_ui_egui::menus::invoke(h.state_mut(), &ctx, id);
}

/// The file pick behind a menu item; Export Mesh's comes after its options prompt, whose Export asks for it this way
fn ask_file_of(h: &mut Harness<'_, TextureCraftApp>, id: &str) {
    if id == "file.exportMesh" {
        let ctx = h.ctx.clone();
        assert!(texturecraft_ui_egui::windows::file_action(h.state_mut(), &ctx, id));
    } else {
        invoke(h, id);
    }
}

/// A path in a new temporary folder.
fn temp_file(test: &str, name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("texturecraft-file-dialogs-{test}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

fn project_named(name: &str, file: &PathBuf) {
    let session = Session::new_project(name, texturecraft_engine::geom::primitives::cube(1.0).unwrap(), "builtin:cube", None, 128).unwrap();
    std::fs::write(file, session.to_project_bytes().unwrap()).unwrap();
}

#[test]
fn open_returns_at_once_and_the_answer_opens_the_project_later() {
    let file = temp_file("open", "picked.tcraft");
    project_named("Picked", &file);
    let mut h = harness(false);
    invoke(&mut h, "file.open");
    assert_ne!(h.state().session.doc.project.name, "Picked", "the menu click does not wait for the picker");
    answer(&mut h, files(&file));
    h.run_steps(3);
    crate::project_loading::settle(&mut h);

    assert_eq!(h.state().session.doc.project.name, "Picked");
    assert_eq!(h.state().ui.recent.first().map(String::as_str), Some(file.display().to_string().as_str()));
}

#[test]
fn a_canceled_dialog_changes_nothing() {
    let mut h = harness(false);
    let name = h.state().session.doc.project.name.clone();
    invoke(&mut h, "file.open");
    answer(&mut h, cancel());
    h.run_steps(3);
    assert_eq!(h.state().session.doc.project.name, name);
    assert!(super::notices(&h).is_empty(), "no notice is shown");
    assert!(pending_pick(&mut h).is_null(), "nothing is left waiting");
}

#[test]
fn canceling_the_open_picker_keeps_the_unsaved_project_dirty() {
    let mut h = harness(true);

    invoke(&mut h, "file.open");
    assert!(h.state().ui.windows.unsaved.is_none(), "Open asks to save only once a file is picked");
    answer(&mut h, cancel());
    h.run_steps(3);

    assert!(h.state().ui.windows.unsaved.is_none());
    assert!(h.state().session.modified);
}

#[test]
fn the_sample_picker_asks_to_save_only_after_a_path_is_chosen() {
    let samples = super::temp_dir::TempDir::new("sample-picker");
    let mut h = harness(true);
    let samples_folder = samples.join("Samples");
    std::fs::create_dir(&samples_folder).unwrap();
    std::fs::write(samples_folder.join("Material Ball.tcraft"), b"stand-in").unwrap();
    h.state_mut().samples_folder = samples_folder;
    invoke(&mut h, "project.sample");
    assert!(h.state().ui.windows.unsaved.is_none(), "no question before the answer");
    answer(&mut h, cancel());
    h.run_steps(3);
    assert!(h.state().ui.windows.unsaved.is_none());
    assert!(h.state().session.modified);

    let path = PathBuf::from("chosen.tcraft");
    invoke(&mut h, "project.sample");
    answer(&mut h, files(&path));
    h.run_steps(3);
    assert_eq!(h.state().ui.windows.unsaved, Some(Unsaved::Open(path.display().to_string())));
    assert!(h.state().session.modified);
}

const PROJECT_CHANGED: &str = "The project changed while the dialog was open";

#[test]
fn a_save_answer_for_a_replaced_project_saves_nothing() {
    let file = temp_file("replaced", "kept.tcraft");
    let mut h = harness(true);
    invoke(&mut h, "file.saveAs");
    answer(&mut h, save(&file));
    h.state_mut().session.project_id += 1;
    h.run_steps(3);
    assert!(!file.exists(), "the answer belonged to the project that was open when it was asked");
    assert!(h.query_by_label_contains(PROJECT_CHANGED).is_some(), "the dropped answer is reported");
    assert!(h.state().session.modified);
}

/// A project-bound pick asked by `ask`, answered after another project was opened.
fn answered_after_the_project_changed(ask: impl FnOnce(&mut Harness<'_, TextureCraftApp>), file: &Path) -> Harness<'static, TextureCraftApp> {
    let mut h = harness(false);
    h.state_mut().session.doc.project.mesh_path.clear();
    ask(&mut h);
    answer(&mut h, files(file));
    h.state_mut().session.project_id += 1;
    h.run_steps(3);
    h
}

#[test]
fn every_project_dialog_does_nothing_for_a_replaced_project() {
    let file = temp_file("replaced-actions", "chosen.obj");
    for id in ["material.load", "file.importMaterialX", "file.exportMesh", "file.reimportMesh"] {
        let h = answered_after_the_project_changed(|h| ask_file_of(h, id), &file);
        assert!(h.query_by_label_contains(PROJECT_CHANGED).is_some(), "{id}");
        assert!(!file.exists(), "{id} wrote nothing");
    }
    let bake = answered_after_the_project_changed(
        |h| {
            let ctx = h.ctx.clone();
            texturecraft_ui_egui::web_files::import_bake_mesh(h.state_mut(), &ctx, false);
        },
        &file,
    );
    assert!(bake.query_by_label_contains(PROJECT_CHANGED).is_some(), "bake meshes");
    let hdr = answered_after_the_project_changed(
        |h| {
            let ctx = h.ctx.clone();
            texturecraft_ui_egui::web_files::import_environment(h.state_mut(), &ctx);
        },
        &file,
    );
    assert!(hdr.query_by_label_contains(PROJECT_CHANGED).is_some(), "Import HDR");
}

#[test]
fn reimport_reads_the_remembered_file_without_asking() {
    let file = temp_file("reimport", "mesh.obj");
    std::fs::write(&file, "").unwrap();
    let mut h = harness(false);
    h.state_mut().session.doc.project.mesh_path = file.display().to_string();
    invoke(&mut h, "file.reimportMesh");
    h.run_steps(3);
    assert!(pending_pick(&mut h).is_null(), "the file is still there, so no file was asked for");
}

#[test]
fn a_mesh_change_keeps_the_answer_for_the_same_project() {
    let file = temp_file("mesh-change", "kept.tcraft");
    let mut h = harness(true);
    invoke(&mut h, "file.saveAs");
    answer(&mut h, save(&file));
    h.state_mut().session.mesh_id += 1;
    wait_for(&mut h, |h| h.state().session.path.as_deref() == file.to_str());
    assert!(file.exists(), "a reimport or a UV layout change is still the same project");
}

fn request_close(h: &mut Harness<'_, TextureCraftApp>) {
    h.input_mut().viewports.entry(ViewportId::ROOT).or_default().events.push(ViewportEvent::Close);
    h.step();
    h.input_mut().viewports.entry(ViewportId::ROOT).or_default().events.clear();
    h.run_steps(2);
}

/// A root viewport command sent during `frames` steps.
fn sends(h: &mut Harness<'_, TextureCraftApp>, frames: usize, cmd: &ViewportCommand) -> bool {
    (0..frames).any(|_| {
        h.step();
        h.output().viewport_output.get(&ViewportId::ROOT).is_some_and(|v| v.commands.contains(cmd))
    })
}

fn wait_for(h: &mut Harness<'_, TextureCraftApp>, ready: impl Fn(&Harness<'_, TextureCraftApp>) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready(h) {
        assert!(Instant::now() < deadline, "save did not finish");
        h.step();
        std::thread::yield_now();
    }
}

fn untitled_with_prompt(h: &mut Harness<'_, TextureCraftApp>) {
    h.state_mut().session.path = None;
    request_close(h);
    assert_eq!(h.state().ui.windows.unsaved, Some(Unsaved::Quit), "the dialog is open");
}

#[test]
fn closing_during_a_stroke_finishes_it_and_asks() {
    let mut h = harness(false);
    h.state_mut().session.begin_stroke_uv(texturecraft_engine::geom::glam::Vec2::splat(0.5), 1.0).unwrap();
    assert!(!h.state().session.modified, "the stroke is not finished yet");
    request_close(&mut h);
    assert!(!h.state().session.stroke_active());
    assert!(h.state().session.modified);
    assert_eq!(h.state().ui.windows.unsaved, Some(Unsaved::Quit));
}

#[test]
fn save_in_the_prompt_goes_on_once_the_dialog_has_saved() {
    let temp = TempDir::new("prompt-save");
    for untitled in [true, false] {
        let file = temp.join(if untitled { "new.tcraft" } else { "existing.tcraft" });
        let mut h = harness(true);
        h.state_mut().session.path = (!untitled).then(|| file.display().to_string());

        request_close(&mut h);
        h.get_by_label("Save").click();
        for _ in 0..if untitled { 3 } else { 0 } {
            h.step();
        }
        // A project with a file saves there; only an untitled one asks where
        if untitled {
            answer(&mut h, save(&file));
        }
        wait_for(&mut h, |h| h.output().viewport_output.get(&ViewportId::ROOT).is_some_and(|v| v.commands.contains(&ViewportCommand::Close)));

        assert!(file.exists());
        assert!(!h.state().session.modified);
        assert!(h.state().ui.windows.unsaved.is_none());
    }
}

#[test]
fn a_background_save_preserves_edits_made_while_the_file_is_written() {
    let temp = TempDir::new("save-edits");
    let file = temp.join("project.tcraft");
    let mut h = harness(true);
    h.state_mut().session.path = Some(file.display().to_string());
    let original = h.state().session.doc.project.texture_sets[0].name.clone();

    invoke(&mut h, "file.save");
    assert!(!texturecraft_ui_egui::menus::enabled(h.state(), "file.save"), "the save returns with a worker still to collect");
    let rename = h.state_mut().run("textureSet.rename", serde_json::json!({"ts": 0, "name": "Edited while saving"}));
    assert!(rename.is_some(), "editing remains available");

    wait_for(&mut h, |h| texturecraft_ui_egui::menus::enabled(h.state(), "file.save"));

    let saved = texturecraft_engine::formats::load_project(&file).unwrap();
    assert_eq!(saved.project.texture_sets[0].name, original, "the first save writes the snapshot it started with");
    assert_eq!(h.state().session.doc.project.texture_sets[0].name, "Edited while saving");
    assert!(h.state().session.modified, "the later edit still needs to be saved");

    invoke(&mut h, "file.save");
    h.state_mut().run("camera.view.front", serde_json::Value::Null);
    wait_for(&mut h, |h| texturecraft_ui_egui::menus::enabled(h.state(), "file.save"));

    let saved = texturecraft_engine::formats::load_project(&file).unwrap();
    assert_eq!(saved.project.texture_sets[0].name, "Edited while saving");
    assert!(!h.state().session.modified, "moving the camera alone does not create an unsaved edit");
}

#[test]
fn a_failed_background_save_keeps_the_project_and_its_path() {
    let temp = TempDir::new("save-failure");
    let file = temp.join("current.tcraft");
    let missing_parent = temp.join("missing").join("as.tcraft");
    let mut h = harness(true);
    h.state_mut().session.path = Some(file.display().to_string());

    invoke(&mut h, "file.saveAs");
    answer(&mut h, save(&missing_parent));
    // The notice and its announcement can carry the message in one frame
    wait_for(&mut h, |h| h.query_all_by_label_contains("Could not save project").next().is_some());

    assert!(h.state().session.modified);
    assert_eq!(h.state().session.path.as_deref(), file.to_str());
    assert!(texturecraft_ui_egui::menus::enabled(h.state(), "file.saveAs"));
}

#[test]
fn canceling_the_save_dialog_keeps_the_prompt_and_its_buttons() {
    let mut h = harness(true);
    untitled_with_prompt(&mut h);
    h.get_by_label("Save").click();
    for _ in 0..3 {
        h.step();
    }
    answer(&mut h, cancel());
    assert!(!sends(&mut h, 5, &ViewportCommand::Close));
    assert_eq!(h.state().ui.windows.unsaved, Some(Unsaved::Quit), "the question is still open");
    assert!(h.state().session.modified);
    h.get_by_label("Cancel").click();
    h.run_steps(2);
    assert!(h.state().ui.windows.unsaved.is_none(), "Cancel answers again after the Save picker closed");
}

#[test]
fn a_save_elsewhere_does_not_answer_the_prompt() {
    let file = temp_file("prompt-other", "other.tcraft");
    let mut h = harness(true);
    untitled_with_prompt(&mut h);
    let path = file.display().to_string();
    h.state_mut().run("file.saveAs", serde_json::json!({ "path": path }));
    assert!(!h.state().session.modified);
    assert!(!sends(&mut h, 3, &ViewportCommand::Close), "only the prompt's own Save goes on");
    assert_eq!(h.state().ui.windows.unsaved, Some(Unsaved::Quit));
}
