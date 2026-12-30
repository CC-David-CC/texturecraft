//! The PBR import dialog: choices reach the import, a failure keeps them, a replaced project closes it, drops open it.

use std::path::Path;

use egui::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::json;
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::i18n::trf;

use super::modal_dialogs::dropped_path;
use super::temp_dir::TempDir;

fn harness() -> Harness<'static, TextureCraftApp> {
    let session = texturecraft_engine::sample_session(128, 64).unwrap();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1280.0, 900.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    h.state_mut().ui.prefs.language = "en".into();
    h.run_steps(2);
    h
}

fn write_files(dir: &Path, files: &[&str]) {
    let bytes = texturecraft_engine::formats::gray16_png(2, 2, [0.5; 4].into_iter()).unwrap();
    for file in files {
        std::fs::write(dir.join(file), &bytes).unwrap();
    }
}

fn folder(name: &str, files: &[&str]) -> TempDir {
    let dir = TempDir::new(name);
    write_files(&dir, files);
    dir
}

fn control(h: &mut Harness<'_, TextureCraftApp>, method: &str, params: serde_json::Value) -> serde_json::Value {
    let ctx = h.ctx.clone();
    let reply = texturecraft_ui_egui::control::handle(h.state_mut(), &ctx, method, &params);
    h.run_steps(3);
    reply
}

fn open_on(h: &mut Harness<'_, TextureCraftApp>, dir: &Path) {
    control(h, "ui.pbr.open", json!({ "path": dir.display().to_string() }));
}

/// Runs engine command `id` as a script does, through `command.run`
fn command(h: &mut Harness<'_, TextureCraftApp>, id: &str, params: serde_json::Value) -> serde_json::Value {
    control(h, "command.run", json!({ "id": id, "params": params }))
}

/// Whether the import dialog is open, read from the automation inspection: its fields carry the per-map `choose`.
fn dialog_open(h: &mut Harness<'_, TextureCraftApp>) -> bool {
    let reply = control(h, "ui.inspect", json!({}));
    reply["result"]
        .get("dialogs")
        .and_then(|dialogs| dialogs.as_array())
        .is_some_and(|dialogs| dialogs.iter().any(|dialog| dialog.get("fields").is_some_and(|fields| fields.get("choose").is_some())))
}

fn has_combo(h: &Harness<'_, TextureCraftApp>, value: &str) -> bool {
    h.get_all_by_role(Role::ComboBox).any(|node| node.value().as_deref() == Some(value))
}

/// Picks the second normal file and the explicit DirectX format.
fn choose_normal_dx(h: &mut Harness<'_, TextureCraftApp>) {
    h.get_all_by_role(Role::ComboBox).find(|node| node.value().as_deref() == Some("tile_normal_gl.png")).unwrap().click();
    h.run_steps(2);
    h.get_by_label("tile_normal_dx.png").click();
    h.run_steps(2);
    h.get_all_by_role(Role::ComboBox).find(|node| node.value().as_deref() == Some("Automatic (DirectX)")).unwrap().click();
    h.run_steps(2);
    h.get_by_label("DirectX").click();
    h.run_steps(2);
}

const SET: [&str; 3] = ["tile_albedo_4k.png", "tile_normal_gl.png", "tile_normal_dx.png"];

#[test]
fn the_import_runs_with_the_shown_choice_per_map_and_the_normal_format() {
    let dir = folder("pbr-pin", &SET);
    let mut h = harness();
    open_on(&mut h, &dir);
    choose_normal_dx(&mut h);
    write_files(&dir, &["tile_albedo_8k.png"]);

    h.get_by_role_and_label(Role::Button, "Import").click();
    h.run_steps(4);

    let resources = &h.state().session.doc.resources;
    assert!(resources.keys().any(|name| name.contains("tile_albedo_4k")), "{resources:?}");
    assert!(!resources.keys().any(|name| name.contains("tile_albedo_8k")), "{resources:?}");
    assert!(resources.keys().any(|name| name.contains("tile_normal_dx")), "{resources:?}");
    let inspected = command(&mut h, "project.inspect", json!({})).to_string();
    assert!(inspected.contains("\"normalFormat\":\"directX\""), "{inspected}");
    assert!(!dialog_open(&mut h));
}

#[test]
fn a_failed_import_keeps_the_dialog_and_its_choices() {
    let dir = folder("pbr-fail", &SET);
    let mut h = harness();
    open_on(&mut h, &dir);
    choose_normal_dx(&mut h);
    std::fs::remove_dir_all(&*dir).unwrap();

    h.get_by_role_and_label(Role::Button, "Import").click();
    h.run_steps(4);

    assert!(dialog_open(&mut h));
    assert!(has_combo(&h, "tile_normal_dx.png"));
    assert!(has_combo(&h, "DirectX"));
}

#[test]
fn replacing_the_project_closes_the_dialog_but_a_refused_replacement_keeps_it() {
    let dir = folder("pbr-replace", &["m_albedo.png"]);
    let mut h = harness();
    open_on(&mut h, &dir);
    assert!(dialog_open(&mut h));

    command(&mut h, "project.new", json!({ "mesh": "not-a-mesh" }));
    assert!(dialog_open(&mut h));

    command(&mut h, "project.new", json!({ "resolution": 128 }));
    assert!(!dialog_open(&mut h));
}

#[test]
fn two_recognised_files_dropped_together_open_the_dialog_and_one_does_not() {
    let dir = folder("pbr-drop", &["m_albedo_1k.png", "m_albedo_4k.png", "reference.png", "n_albedo.png", "n_roughness.png"]);
    let path = |name: &str| dir.join(name);
    let mut h = harness();
    let ignored = |n: usize| trf("{n} files ignored", &[("n", &n)]);

    let first = [path("m_albedo_1k.png"), path("m_albedo_4k.png"), path("reference.png")];
    let consumed = texturecraft_ui_egui::pbr_import::dropped(h.state_mut(), &first);
    h.run_steps(3);
    assert_eq!(consumed, vec![0, 1]);
    assert!(dialog_open(&mut h));
    assert!(h.query_by_label(&ignored(1)).is_some());
    assert!(has_combo(&h, "m_albedo_4k.png"));

    // A drop on the open dialog replaces its scan.
    let second = [path("n_albedo.png"), path("n_roughness.png")];
    texturecraft_ui_egui::pbr_import::dropped(h.state_mut(), &second);
    h.run_steps(3);
    assert!(h.query_by_label(&ignored(1)).is_none());
    assert!(!has_combo(&h, "m_albedo_4k.png"));
    // A map with one file shows it as its field's value
    assert!(h.query_all_by_value("n_roughness.png").next().is_some(), "the new scan's roughness file is listed");

    command(&mut h, "project.new", json!({ "resolution": 128 }));
    assert!(texturecraft_ui_egui::pbr_import::dropped(h.state_mut(), &[path("m_albedo_4k.png")]).is_empty());
    h.run_steps(2);
    assert!(!dialog_open(&mut h));
}

#[test]
fn a_loose_image_dropped_with_pbr_maps_waits_in_import_resources_and_goes_with_a_replaced_project() {
    let dir = folder("pbr-drop-loose", &["m_albedo_1k.png", "m_albedo_4k.png", "reference.png"]);
    let files: Vec<_> = ["m_albedo_1k.png", "m_albedo_4k.png", "reference.png"].iter().map(|name| dir.join(name)).collect();
    let mut h = harness();

    h.input_mut().dropped_files = files.iter().cloned().map(dropped_path::handle).collect();
    h.run_steps(3);

    assert!(dialog_open(&mut h), "the recognised maps open the PBR dialog");
    let queued = h.state().ui.windows.import_resources.as_ref().expect("the loose image is queued for Import Resources");
    assert_eq!(queued.rows.len(), 1);
    assert_eq!(queued.rows[0].path, files[2]);
    assert!(
        h.state().session.doc.resources.keys().all(|name| !name.contains("reference.png") && !name.contains("m_albedo")),
        "a drop queues, it imports nothing"
    );

    command(&mut h, "project.new", json!({ "resolution": 128 }));

    assert!(!dialog_open(&mut h));
    assert!(h.state().ui.windows.import_resources.is_none(), "the replaced project's queue is gone");
}
