//! File > Import resources...: the dialog that collects files and imports them together. File
//! pickers are answered through `ui.pick`, never shown.

use std::path::{Path, PathBuf};

use egui::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use texturecraft_engine::Session;
use texturecraft_ui_egui::TextureCraftApp;

use super::modal_dialogs::dropped_path;
use super::temp_dir::TempDir;

const TITLE: &str = "Import Resources";
const PROJECT_CONFIG_TITLE: &str = "Project Configuration";
/// A row's prefix field, named by its visible label.
const PREFIX_FIELD: &str = "Prefix";

fn app() -> Harness<'static, TextureCraftApp> {
    let session = Session::new_project("Test", texturecraft_engine::geom::primitives::cube(1.0).unwrap(), "builtin:cube", None, 128).unwrap();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1600.0, 960.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    h.state_mut().ui.prefs.language = "en".into();
    h.run_steps(4);

    h
}

fn png(dir: &Path, name: &str) -> PathBuf {
    let file = dir.join(name);
    image::RgbaImage::from_pixel(4, 4, image::Rgba([10, 200, 30, 255])).save(&file).unwrap();

    file
}

fn invoke(h: &mut Harness<'_, TextureCraftApp>) {
    let ctx = h.ctx.clone();
    texturecraft_ui_egui::menus::invoke(h.state_mut(), &ctx, "resource.import");
    h.run_steps(3);
}

fn is_open(h: &Harness<'_, TextureCraftApp>) -> bool {
    h.query_all_by_role_and_label(Role::Dialog, TITLE).next().is_some()
}

fn click(h: &mut Harness<'_, TextureCraftApp>, label: &str) {
    h.get_by_role_and_label(Role::Button, label).click();
    h.run_steps(3);
}

/// The row named `name` (its name cell carries the same label).
fn row<'h>(h: &'h Harness<'_, TextureCraftApp>, name: &'h str) -> Option<egui_kittest::Node<'h>> {
    h.query_all_by_role_and_label(Role::ListItem, name).next()
}

/// The name cell of the row named `name`: a press there reaches the row, where the row's centre may lie on a field.
fn name_cell<'h>(h: &'h Harness<'_, TextureCraftApp>, name: &'h str) -> egui_kittest::Node<'h> {
    h.query_all_by_role_and_label(Role::Cell, name).next().expect("the row's name cell")
}

/// Plain click on the row named `name`.
fn select_row(h: &mut Harness<'_, TextureCraftApp>, name: &str) {
    name_cell(h, name).click();
    h.run_steps(3);
}

/// Add resources, answered with `files`.
fn add(h: &mut Harness<'_, TextureCraftApp>, files: &[PathBuf]) {
    click(h, "Add resources");
    let ctx = h.ctx.clone();
    let files: Vec<String> = files.iter().map(|file| file.display().to_string()).collect();
    let reply = texturecraft_ui_egui::control::handle(h.state_mut(), &ctx, "ui.pick", &json!({ "files": files }));
    assert!(reply.get("error").is_none(), "{reply}");
    h.run_steps(3);
}

/// What the live regions said, frame by frame. A posted notice is announced once, through the window's status node,
/// which keeps the text only a moment; a lookup after the last frame finds nothing.
struct Heard(Vec<Vec<(String, egui::accesskit::Live)>>);

impl Heard {
    /// How often a live region holding `text` started to say it.
    fn times(&self, text: &str) -> usize {
        let present = |frame: &Vec<(String, egui::accesskit::Live)>| frame.iter().any(|(said, _)| said.contains(text));
        (0..self.0.len()).filter(|&at| present(&self.0[at]) && (at == 0 || !present(&self.0[at - 1]))).count()
    }

    /// The politeness of the live region that said `text`.
    fn live(&self, text: &str) -> Option<egui::accesskit::Live> {
        self.0.iter().flatten().find(|(said, _)| said.contains(text)).map(|(_, live)| *live)
    }
}

/// Runs the frames after a drop, one by one, writing down what the live regions say in each. The frames run past the
/// time the status node keeps a text, so a text said twice would show twice; a dropped project is read on a worker, so
/// they run on until it is open.
fn listen(h: &mut Harness<'_, TextureCraftApp>) -> Heard {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let mut frames = Vec::new();
    let mut since_load = 0;
    while since_load < 6 {
        assert!(std::time::Instant::now() < deadline, "the dropped project did not finish loading");
        h.step();
        if h.state().loading() {
            since_load = 0;
            std::thread::sleep(std::time::Duration::from_millis(10));
        } else {
            since_load += 1;
        }
        let said = h
            .root()
            .children_recursive()
            .filter_map(|node| {
                let live = node.accesskit_node().live();
                (live != egui::accesskit::Live::Off).then(|| node.accesskit_node().label().map(|label| (label.replace('\u{200b}', ""), live))).flatten()
            })
            .collect();
        frames.push(said);
    }

    Heard(frames)
}

/// The dropdowns showing `value` (they have no label, only a value).
fn combos<'h>(h: &'h Harness<'_, TextureCraftApp>, value: &'h str) -> impl Iterator<Item = egui_kittest::Node<'h>> {
    h.get_all_by_role(Role::ComboBox).filter(move |node| node.value().as_deref() == Some(value))
}

fn resources(h: &Harness<'_, TextureCraftApp>) -> Vec<String> {
    h.state().session.doc.resources.keys().cloned().collect()
}

/// The Project Configuration window opened from the menu, with `name` typed in its name field.
fn configure_project_name(h: &mut Harness<'_, TextureCraftApp>, name: &str) {
    let ctx = h.ctx.clone();
    texturecraft_ui_egui::menus::invoke(h.state_mut(), &ctx, "ui.projectConfig");
    h.run_steps(3);
    assert!(project_config_is_open(h));
    h.get_by_role_and_label(Role::TextInput, "Project name").focus();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_role_and_label(Role::TextInput, "Project name").type_text(name);
    h.run_steps(2);
}

fn project_config_is_open(h: &Harness<'_, TextureCraftApp>) -> bool {
    h.query_all_by_role_and_label(Role::Dialog, PROJECT_CONFIG_TITLE).next().is_some()
}

/// Pick `usage` in the dropdown of the `n`th row (the dropdowns show "undefined" until changed).
fn choose_usage(h: &mut Harness<'_, TextureCraftApp>, n: usize, usage: &str) {
    let combo = combos(h, "undefined").nth(n).expect("a usage dropdown");
    combo.click();
    h.run_steps(3);
    h.get_by_label(usage).click();
    h.run_steps(3);
}

#[test]
fn added_files_are_listed_and_import_keeps_their_names() {
    let dir = TempDir::new("import-resources-add");
    let (a, b) = (png(&dir, "bluenoise.png"), png(&dir, "scratch.png"));
    let mut h = app();
    invoke(&mut h);
    let ctx = h.ctx.clone();
    h.get_by_role_and_label(Role::Button, "Add resources").click();
    h.run_steps(3);
    let inspect = texturecraft_ui_egui::control::handle(h.state_mut(), &ctx, "ui.inspect", &serde_json::Value::Null);
    if !inspect["result"]["pick"].is_null() {
        let _ = texturecraft_ui_egui::control::handle(h.state_mut(), &ctx, "ui.pick", &json!({ "cancel": true }));
        h.run_steps(3);
    }
    add(&mut h, &[a.clone(), b]);

    assert!(combos(&h, "All files (2)").next().is_some());
    assert!(row(&h, "bluenoise.png").is_some() && row(&h, "scratch.png").is_some());
    assert!(resources(&h).is_empty(), "adding only lists");

    // The same file twice is one row
    add(&mut h, &[a]);
    assert!(combos(&h, "All files (2)").next().is_some());

    click(&mut h, "Import");
    assert!(!is_open(&h));
    assert_eq!(resources(&h), ["bluenoise.png", "scratch.png"]);
}

#[test]
fn dropped_images_wait_for_a_usage_and_merge_into_the_open_dialog() {
    let dir = TempDir::new("import-resources-drop");
    let alpha = png(&dir, "brush.PNG");
    let texture = png(&dir, "reference.png");
    let mut h = app();

    h.input_mut().dropped_files = vec![dropped_path::handle(alpha.clone())];
    h.run_steps(3);

    assert!(is_open(&h));
    assert!(row(&h, "brush.PNG").is_some());
    assert!(resources(&h).is_empty());

    combos(&h, "texture").next().expect("dropped images default to texture").click();
    h.run_steps(3);
    h.get_by_label("alpha").click();
    h.run_steps(3);

    h.input_mut().dropped_files = [alpha, texture.clone(), texture].map(dropped_path::handle).into();
    h.run_steps(3);

    assert!(row(&h, "reference.png").is_some());
    assert!(combos(&h, "All files (2)").next().is_some(), "the second drop adds only the new file");
    assert!(resources(&h).is_empty());

    click(&mut h, "Import");

    assert_eq!(resources(&h), ["brush.PNG", "reference.png"]);
    assert_eq!(h.state().session.tool.brush.alpha_image.as_deref(), Some("brush.PNG"));
}

#[test]
fn a_drop_announces_new_rows_once_without_moving_prefix_focus() {
    let dir = TempDir::new("import-resources-drop-announcement");
    let existing = png(&dir, "existing.png");
    let first = png(&dir, "first.png");
    let second = png(&dir, "second.png");
    let mut h = app();
    invoke(&mut h);
    add(&mut h, std::slice::from_ref(&existing));
    h.get_by_role_and_label(Role::TextInput, PREFIX_FIELD).click();
    h.run_steps(2);

    let prefix_focus = h.ctx.memory(|memory| memory.focused());
    assert!(h.get_by_role_and_label(Role::TextInput, PREFIX_FIELD).is_focused());

    let files = [first.clone(), existing, dir.join("missing.tcmat"), second.clone(), first.clone()];
    h.input_mut().dropped_files = files.map(dropped_path::handle).into();
    let heard = listen(&mut h);

    assert!(combos(&h, "All files (3)").next().is_some());
    // Every queued row has its own prefix field: the one that was focused stays so
    assert_eq!(h.ctx.memory(|memory| memory.focused()), prefix_focus, "the drop leaves the same prefix field focused");
    assert!(h.query_all_by_role_and_label(Role::TextInput, PREFIX_FIELD).any(|field| field.is_focused()), "and it is a prefix field");
    // Framework rule: an announcement that carries a failure is Assertive, and a frame's announcements share one status node; this drop's missing file fails in the same frame
    assert_eq!(heard.live("Queued 2 files for import"), Some(egui::accesskit::Live::Assertive), "a queue status for the whole drop");
    assert_eq!(heard.times("Queued 2 files for import"), 1);
    assert_eq!(heard.times("Queued 1 file for import"), 0);

    h.input_mut().dropped_files = [first, second].map(dropped_path::handle).into();
    let again = listen(&mut h);

    assert_eq!(again.times("Queued"), 0, "dropping only duplicates adds no status");
}

#[test]
fn typing_edits_the_same_prefix_after_a_drop_clears_the_filter() {
    let dir = TempDir::new("import-resources-drop-filter-focus");
    let first = png(&dir, "first.png");
    let second = png(&dir, "second.png");
    let new_image = png(&dir, "new.png");
    let mut h = app();
    invoke(&mut h);
    add(&mut h, &[first, second]);
    choose_usage(&mut h, 1, "alpha");
    combos(&h, "All files (2)").next().expect("the usage filter").click();
    h.run_steps(3);
    h.get_by_label("alpha (1)").click();
    h.run_steps(3);
    assert!(row(&h, "first.png").is_none());
    assert!(row(&h, "second.png").is_some());
    h.get_by_role_and_label(Role::TextInput, PREFIX_FIELD).click();
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::TextInput, PREFIX_FIELD).is_focused());

    h.input_mut().dropped_files = vec![dropped_path::handle(new_image)];
    h.run_steps(3);
    assert!(combos(&h, "All files (3)").next().is_some());
    h.event(egui::Event::Text("edited/".into()));
    h.run_steps(2);
    click(&mut h, "Import");

    assert_eq!(resources(&h), ["edited_second.png", "first.png", "new.png"]);
}

#[test]
fn a_mixed_drop_shows_pbr_first_and_queues_only_the_loose_image() {
    let dir = TempDir::new("import-resources-mixed-drop");
    let files = [png(&dir, "m_albedo.png"), png(&dir, "m_roughness.png"), png(&dir, "reference.png")];
    let mut h = app();

    h.input_mut().dropped_files = files.into_iter().map(dropped_path::handle).collect();
    h.run_steps(3);

    assert!(h.query_all_by_role_and_label(Role::Dialog, "Import PBR Textures").next().is_some());
    assert!(!is_open(&h));
    assert!(resources(&h).is_empty());

    click(&mut h, "Cancel");

    assert!(is_open(&h));
    assert!(row(&h, "reference.png").is_some());
    assert!(combos(&h, "All files (1)").next().is_some(), "recognized PBR maps belong to their own dialog");

    click(&mut h, "Cancel");
    assert!(resources(&h).is_empty());
}

#[test]
fn a_drop_preserves_pending_project_configuration() {
    let dir = TempDir::new("import-resources-project-config");
    let replacement_path = dir.join("replacement.tcraft");
    let replacement = texturecraft_engine::sample_session(256, 64).unwrap();
    std::fs::write(&replacement_path, replacement.to_project_bytes().unwrap()).unwrap();

    let mut h = app();
    let project_id = h.state().session.project_id;
    configure_project_name(&mut h, "Pending name");

    h.hover_at(egui::pos2(800.0, 480.0));
    h.run_steps(1);

    h.input_mut().dropped_files = [replacement_path, png(&dir, "reference.png")].map(dropped_path::handle).into();
    h.run_steps(3);

    assert_eq!(h.state().session.project_id, project_id, "a project file does not reach through Project Configuration");
    assert_eq!(h.get_by_role_and_label(Role::TextInput, "Project name").value().as_deref(), Some("Pending name"));
    assert!(!is_open(&h), "the queue waits behind Project Configuration");

    h.key_press(egui::Key::Escape);
    h.run_steps(3);

    assert!(!project_config_is_open(&h));
    assert!(is_open(&h));
    assert!(row(&h, "reference.png").is_some());
    assert!(resources(&h).is_empty());
}

#[test]
fn enter_applies_project_configuration_without_importing_queued_images() {
    let dir = TempDir::new("import-resources-config-enter");
    let mut h = app();
    let project_name = "Renamed project";
    configure_project_name(&mut h, project_name);
    h.input_mut().dropped_files = vec![dropped_path::handle(png(&dir, "reference.png"))];
    h.run_steps(3);

    h.key_press(egui::Key::Enter);
    h.run_steps(3);

    assert_eq!(h.state().session.doc.project.name, project_name);
    assert!(!project_config_is_open(&h));
    assert!(is_open(&h));
    assert!(row(&h, "reference.png").is_some());
    assert!(resources(&h).is_empty());
}

#[test]
fn a_mixed_drop_without_an_open_project_announces_rejection_once() {
    let dir = TempDir::new("import-resources-drop-no-project");
    let mut h = app();
    h.state_mut().run("file.close", serde_json::json!({})).unwrap();
    h.run_steps(3);

    let files = [png(&dir, "first-reference.png"), dir.join("missing.tcmat"), png(&dir, "second-reference.png")];
    h.input_mut().dropped_files = files.map(dropped_path::handle).into();
    let heard = listen(&mut h);

    assert!(!is_open(&h));
    assert!(resources(&h).is_empty());
    // Framework rule: an announcement that carries a failure is Assertive
    assert_eq!(heard.live("No project is open"), Some(egui::accesskit::Live::Assertive), "a rejection message for the drop");
    assert_eq!(heard.times("No project is open"), 1, "the batch is announced once");
}

#[test]
fn a_drop_can_queue_images_after_opening_a_project() {
    let dir = TempDir::new("import-resources-drop-open-project");
    let rejected = png(&dir, "rejected.png");
    let accepted = png(&dir, "accepted.png");
    let project_path = dir.join("opened.tcraft");
    let project = Session::new_project("Opened", texturecraft_engine::geom::primitives::cube(1.0).unwrap(), "builtin:cube", None, 128).unwrap();
    std::fs::write(&project_path, project.to_project_bytes().unwrap()).unwrap();
    let mut h = app();
    h.state_mut().run("file.close", serde_json::json!({})).unwrap();
    h.run_steps(3);

    h.input_mut().dropped_files = [rejected, project_path, accepted].map(dropped_path::handle).into();
    let heard = listen(&mut h);

    assert_eq!(h.state().session.doc.project.name, "Opened");
    assert!(row(&h, "rejected.png").is_none());
    assert!(row(&h, "accepted.png").is_some());
    assert_eq!(heard.times("No project is open"), 1);
    assert_eq!(heard.times("Queued 1 file for import"), 1);
}

#[test]
fn a_drop_of_two_projects_and_an_image_opens_both_in_order_and_queues_the_image_in_the_last() {
    let dir = TempDir::new("import-resources-drop-two-projects");
    let image = png(&dir, "last.png");
    let mut paths = Vec::new();
    for name in ["First", "Second"] {
        let path = dir.join(format!("{name}.tcraft"));
        let project = Session::new_project(name, texturecraft_engine::geom::primitives::cube(1.0).unwrap(), "builtin:cube", None, 128).unwrap();
        std::fs::write(&path, project.to_project_bytes().unwrap()).unwrap();
        paths.push(path);
    }
    let mut h = app();
    h.state_mut().session.modified = false;

    h.hover_at(egui::pos2(800.0, 480.0));
    h.run_steps(1);
    h.input_mut().dropped_files = [paths[0].clone(), paths[1].clone(), image].map(dropped_path::handle).into();
    h.run_steps(3);
    super::project_loading::settle(&mut h);

    assert_eq!(h.state().session.doc.project.name, "Second", "the second project opens after the first, as it did when opening was instant");
    assert!(row(&h, "last.png").is_some(), "the image waits for the project that opens last");
}

#[test]
fn a_drop_waiting_for_discard_confirmation_keeps_its_image_with_the_open_request() {
    let dir = TempDir::new("import-resources-drop-confirm");
    let image = png(&dir, "next.png");
    let path = dir.join("Next.tcraft");
    let project = Session::new_project("Next", texturecraft_engine::geom::primitives::cube(1.0).unwrap(), "builtin:cube", None, 128).unwrap();
    std::fs::write(&path, project.to_project_bytes().unwrap()).unwrap();
    let mut h = app();
    h.state_mut().session.modified = true;
    let original = h.state().session.project_id;

    h.input_mut().dropped_files = [path, image].map(dropped_path::handle).into();
    h.run_steps(5);

    assert_eq!(h.state().session.project_id, original);
    assert!(h.state().ui.windows.import_resources.is_none());

    h.get_by_label("Don't Save").click();
    h.run_steps(3);
    super::project_loading::settle(&mut h);

    assert_eq!(h.state().session.doc.project.name, "Next");
    assert!(row(&h, "next.png").is_some());
}

#[test]
fn a_project_dropped_with_an_image_waits_for_the_running_bake_decision() {
    let dir = TempDir::new("drop-project-during-bake");
    let image = png(&dir, "after-bake.png");
    let path = dir.join("Next.tcraft");
    let project = Session::new_project("Next", texturecraft_engine::geom::primitives::cube(1.0).unwrap(), "builtin:cube", None, 128).unwrap();
    std::fs::write(&path, project.to_project_bytes().unwrap()).unwrap();
    let mut h = app();
    h.state_mut().session.modified = false;
    let original = h.state().session.project_id;
    super::close_unsaved::start_a_long_bake(&mut h);

    h.input_mut().dropped_files = [path, image].map(dropped_path::handle).into();
    h.run_steps(5);

    assert!(!h.state().loading(), "the dropped project must wait for the bake decision");
    assert_eq!(h.state().session.project_id, original);
    assert!(h.state().bake.is_some());
    assert!(h.get_by_label("Keep Baking").is_focused());

    h.get_by_label("Stop Bake and Open").click();
    h.run_steps(3);
    super::project_loading::settle(&mut h);

    assert_eq!(h.state().session.doc.project.name, "Next");
    assert!(h.state().bake.is_none());
    assert!(row(&h, "after-bake.png").is_some(), "the rest of the drop waits for the new project");
}

/// Files held over the window show what a drop does, wherever the pointer is, and the drop goes to the import list
#[test]
fn files_held_over_the_window_show_the_veil_until_they_drop() {
    const VEIL: &str = "Drop files to open or import them";
    let dir = TempDir::new("import-resources-hover");
    let image = png(&dir, "held.png");
    let mut h = app();
    h.hover_at(egui::pos2(800.0, 480.0));
    h.run_steps(1);
    let before = h.query_all_by_label(VEIL).count();

    for _ in 0..4 {
        h.input_mut().hovered_files = vec![egui::HoveredFile { path: Some(image.clone()), ..Default::default() }];
        h.step();
    }
    assert!(h.query_all_by_label(VEIL).count() > before, "the veil's card names the drop");

    h.input_mut().hovered_files.clear();
    h.input_mut().dropped_files = vec![dropped_path::handle(image)];
    h.run_steps(3);
    assert!(row(&h, "held.png").is_some(), "the drop lists the image");
    assert_eq!(h.query_all_by_label(VEIL).count(), before, "the veil is gone");
}

#[test]
fn dropped_images_belong_to_the_project_open_at_their_position_in_the_drop() {
    let dir = TempDir::new("import-resources-drop-project-switch");
    let first = png(&dir, "previous.png");
    let second = png(&dir, "current.png");
    let replacement_path = dir.join("replacement.tcraft");
    let replacement = Session::new_project("Replacement", texturecraft_engine::geom::primitives::cube(1.0).unwrap(), "builtin:cube", None, 128).unwrap();
    std::fs::write(&replacement_path, replacement.to_project_bytes().unwrap()).unwrap();
    let mut h = app();
    h.state_mut().session.modified = false;

    let files = [first, replacement_path, second].map(dropped_path::handle);
    let handles = files.each_ref().map(std::sync::Arc::downgrade);
    h.hover_at(egui::pos2(800.0, 480.0));
    h.run_steps(1);
    h.input_mut().dropped_files = files.into();
    let heard = listen(&mut h);

    assert_eq!(h.state().session.doc.project.name, "Replacement");
    assert!(row(&h, "previous.png").is_none());
    assert!(row(&h, "current.png").is_some());
    assert!(resources(&h).is_empty());
    assert!(handles.iter().all(|handle| handle.upgrade().is_none()), "the OS file handles are released after the drop");
    assert_eq!(heard.live("Queued 1 file for import"), Some(egui::accesskit::Live::Polite), "a queue status for the replacement project's image");
    assert_eq!(heard.times("Queued 1 file for import"), 1);
    assert_eq!(heard.times("Queued 2 files for import"), 0);

    click(&mut h, "Import");

    assert_eq!(resources(&h), ["current.png"]);
}

#[test]
fn remove_selected_drops_only_the_selected_rows() {
    let dir = TempDir::new("import-resources-remove");
    let mut h = app();
    invoke(&mut h);
    add(&mut h, &[png(&dir, "one.png"), png(&dir, "two.png")]);

    select_row(&mut h, "one.png");
    click(&mut h, "Remove selected resources");

    assert!(row(&h, "one.png").is_none());
    assert!(row(&h, "two.png").is_some());
    assert!(combos(&h, "All files (1)").next().is_some());
    click(&mut h, "Import");
    assert_eq!(resources(&h), ["two.png"]);
}

#[test]
fn the_usage_defaults_to_undefined_and_the_choice_reaches_the_import() {
    let dir = TempDir::new("import-resources-usage");
    let mut h = app();
    invoke(&mut h);
    add(&mut h, &[png(&dir, "plain.png"), png(&dir, "brush.png"), png(&dir, "sky.png")]);
    assert_eq!(combos(&h, "undefined").count(), 3);

    select_row(&mut h, "brush.png");
    choose_usage(&mut h, 1, "alpha");

    name_cell(&h, "plain.png").click_modifiers(egui::Modifiers::SHIFT);
    h.run_steps(3);
    assert_eq!(h.state().ui.windows.import_resources.as_ref().unwrap().selection.items.len(), 2);

    choose_usage(&mut h, 1, "environment");

    assert_eq!(combos(&h, "undefined").count(), 1, "editing an unselected row keeps the selected images' usages");

    click(&mut h, "Import");

    assert_eq!(resources(&h), ["brush.png", "plain.png", "sky.png"]);
    let project = &h.state().session.doc.project;
    assert_eq!(project.display.environment_resource(), Some("sky.png"), "the environment usage lights the scene");
    assert_eq!(h.state().session.tool.brush.alpha_image.as_deref(), Some("brush.png"), "the alpha usage sets the brush alpha");
}

#[test]
fn choosing_a_usage_updates_the_selected_images() {
    let dir = TempDir::new("import-resources-multi-usage");
    let mut h = app();
    invoke(&mut h);
    add(&mut h, &[png(&dir, "one.png"), png(&dir, "two.png"), dir.join("material.TCMAT"), dir.join("coat.MTLX"), png(&dir, "three.png")]);
    choose_usage(&mut h, 1, "alpha");

    select_row(&mut h, "one.png");
    name_cell(&h, "coat.MTLX").click_modifiers(egui::Modifiers::SHIFT);
    h.run_steps(3);
    combos(&h, "All files (5)").next().expect("the filter dropdown").click();
    h.run_steps(3);
    h.get_by_label("undefined (4)").click();
    h.run_steps(3);

    assert_eq!(h.state().ui.windows.import_resources.as_ref().unwrap().selection.items.len(), 4);
    assert!(row(&h, "two.png").is_none(), "the selected image with a different usage is filtered out");

    choose_usage(&mut h, 0, "texture");

    let rows = &h.state().ui.windows.import_resources.as_ref().unwrap().rows;
    assert_eq!(rows.iter().map(|row| row.usage.name()).collect::<Vec<_>>(), ["texture", "texture", "undefined", "undefined", "undefined"]);
}

#[test]
fn the_engine_command_still_imports_a_path_with_an_optional_prefix() {
    let dir = TempDir::new("import-resources-command");
    let file = png(&dir, "tile.png");
    let mut session = Session::new_project("Test", texturecraft_engine::geom::primitives::cube(1.0).unwrap(), "builtin:cube", None, 128).unwrap();

    let plain = texturecraft_engine::execute(&mut session, "resource.import", &serde_json::json!({"path": file.display().to_string()})).unwrap();
    let prefixed =
        texturecraft_engine::execute(&mut session, "resource.import", &serde_json::json!({"path": file.display().to_string(), "prefix": "a/b/"})).unwrap();

    assert_eq!(plain["name"], "tile.png");
    assert_eq!(prefixed["name"], "a_b_tile.png");
}

#[test]
fn a_materialx_document_imports_as_a_layer() {
    let dir = TempDir::new("import-resources-materialx");
    let file = dir.join("paint.MTLX");
    std::fs::write(
        &file,
        r#"<?xml version="1.0"?>
<materialx version="1.39">
  <open_pbr_surface name="S" type="surfaceshader">
    <input name="base_color" type="color3" value="0.8, 0.2, 0.1" />
  </open_pbr_surface>
  <surfacematerial name="Paint" type="material"><input name="surfaceshader" type="surfaceshader" nodename="S" /></surfacematerial>
</materialx>"#,
    )
    .unwrap();
    let mut h = app();
    let layers = h.state().session.doc.project.layers.len();
    invoke(&mut h);
    add(&mut h, &[file]);

    click(&mut h, "Import");

    assert!(!is_open(&h), "the document was imported");
    assert!(h.state().session.doc.project.layers.len() > layers, "the material became a layer");
    assert!(resources(&h).is_empty(), "the document itself is not an image resource");
}

#[test]
fn only_failed_rows_remain_after_a_partial_import() {
    let dir = TempDir::new("import-resources-retry");
    let good = png(&dir, "good.png");
    let failed = dir.join("retry.png");
    let mut h = app();
    invoke(&mut h);
    add(&mut h, &[good, failed.clone()]);
    choose_usage(&mut h, 1, "alpha");
    {
        let rows = &mut h.state_mut().ui.windows.import_resources.as_mut().unwrap().rows;
        rows[1].prefix = "brush_".into();
    }
    h.run_steps(2);

    click(&mut h, "Import");

    let rows = &h.state().ui.windows.import_resources.as_ref().expect("failed row stays open").rows;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].path, failed);
    assert_eq!(rows[0].prefix, "brush_");
    assert_eq!(resources(&h), ["good.png"]);

    png(&dir, "retry.png");
    click(&mut h, "Import");

    assert!(!is_open(&h));
    assert_eq!(resources(&h), ["brush_retry.png", "good.png"]);
    assert_eq!(h.state().session.tool.brush.alpha_image.as_deref(), Some("brush_retry.png"));
}

#[test]
fn opening_import_resources_replaces_project_configuration() {
    let mut h = app();
    let ctx = h.ctx.clone();
    texturecraft_ui_egui::menus::invoke(h.state_mut(), &ctx, "ui.projectConfig");
    h.run_steps(3);
    assert!(h.query_all_by_role_and_label(egui::accesskit::Role::Dialog, "Project Configuration").next().is_some());

    invoke(&mut h);

    assert!(is_open(&h));
    assert!(h.query_all_by_role_and_label(egui::accesskit::Role::Dialog, "Project Configuration").next().is_none());
}
