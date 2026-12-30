//! The Resources Updater window, driven from the keyboard: the shelf button opens it, outdated
//! resources come first, Update reads a changed file again as one undo step and Select new resource
//! follows another file. File pickers are answered through `ui.pick`, never shown.

use std::path::{Path, PathBuf};

use egui::{Key, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use texturecraft_engine::{ResourceStatus, Session};
use texturecraft_ui_egui::TextureCraftApp;

use super::temp_dir::TempDir;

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

/// Write a `size` × `size` PNG (each size is a different file size, so a change is seen at once)
fn png(dir: &Path, name: &str, size: u32) -> PathBuf {
    let file = dir.join(name);
    image::RgbaImage::from_pixel(size, size, image::Rgba([10, 200, 30, 255])).save(&file).unwrap();

    file
}

fn import(h: &mut Harness<'_, TextureCraftApp>, file: &Path) {
    h.state_mut().run("resource.import", json!({ "path": file.to_str().unwrap() })).unwrap();
    h.run_steps(2);
}

fn press(h: &mut Harness<'_, TextureCraftApp>, key: Key) {
    h.key_press(key);
    h.run_steps(3);
}

/// Move the keyboard focus to button `label` and press Enter
fn activate(h: &mut Harness<'_, TextureCraftApp>, label: &str) {
    h.get_by_role_and_label(Role::Button, label).focus();
    h.run_steps(2);
    press(h, Key::Enter);
}

/// The row button named `name`: each row's buttons carry the resource's name after their own, as in "Update a.png"
fn row_button<'h>(h: &'h Harness<'_, TextureCraftApp>, name: &'h str) -> egui_kittest::Node<'h> {
    h.get_by_role_and_label(Role::Button, name)
}

fn width_of(h: &Harness<'_, TextureCraftApp>, name: &str) -> u32 {
    h.state().session.images[name].width
}

fn outdated(h: &Harness<'_, TextureCraftApp>) -> usize {
    let window = h.state().ui.windows.resources_updater.as_ref().expect("the window is open");
    window.rows.iter().filter(|row| row.status == ResourceStatus::Outdated).count()
}

#[test]
fn the_window_opens_from_the_keyboard_and_updates_an_outdated_resource_as_one_undo_step() {
    let dir = TempDir::new("resources-updater-update");
    let (kept, changed) = (png(&dir, "aa_kept.png", 4), png(&dir, "zz_changed.png", 4));
    let mut h = app();
    import(&mut h, &kept);
    import(&mut h, &changed);
    png(&dir, "zz_changed.png", 8);

    activate(&mut h, "Resources Updater");

    let rows = &h.state().ui.windows.resources_updater.as_ref().expect("the window is open").rows;
    assert_eq!(rows[0].name, "zz_changed.png", "outdated resources come first, before names that sort earlier");
    assert_eq!(outdated(&h), 1);
    assert!(row_button(&h, "Update aa_kept.png").accesskit_node().is_disabled(), "only outdated resources update");

    let steps = h.state().session.history_labels().len();
    activate(&mut h, "Update zz_changed.png");

    assert_eq!(width_of(&h, "zz_changed.png"), 8, "the new file's pixels are in the project");
    assert_eq!(h.state().session.history_labels().len(), steps + 1, "one undo step");
    assert_eq!(outdated(&h), 0, "the outdated count went down");

    // Undo brings the old pixels back, so Refresh shows the file as changed again
    h.state_mut().run("edit.undo", json!({})).unwrap();
    activate(&mut h, "Refresh resources");

    assert_eq!(width_of(&h, "zz_changed.png"), 4);
    assert_eq!(outdated(&h), 1);

    activate(&mut h, "Update All");
    assert_eq!(width_of(&h, "zz_changed.png"), 8);
}

#[test]
fn select_new_resource_follows_the_chosen_file_and_the_name_filter_narrows_the_list() {
    let dir = TempDir::new("resources-updater-relink");
    let (first, second) = (png(&dir, "first.png", 4), png(&dir, "second.png", 4));
    let other = png(&dir, "other.png", 16);
    let mut h = app();
    import(&mut h, &first);
    import(&mut h, &second);
    activate(&mut h, "Resources Updater");

    h.focus_row_button("Select new resource", "first.png");
    press(&mut h, Key::Enter);
    let ctx = h.ctx.clone();
    let answer = texturecraft_ui_egui::control::handle(h.state_mut(), &ctx, "ui.pick", &json!({ "files": [other.to_str().unwrap()] }));
    assert!(answer.get("error").is_none(), "the pending picker takes the answer: {answer}");
    h.run_steps(3);

    assert_eq!(width_of(&h, "first.png"), 16, "the resource keeps its name and takes the chosen file's pixels");
    let source = &h.state().session.doc.project.resource_sources["first.png"].path;
    assert!(source.ends_with("other.png"));

    h.get_by_role_and_label(Role::TextInput, "Name filter:").focus();
    h.run_steps(2);
    h.get_by_role_and_label(Role::TextInput, "Name filter:").type_text("SEC");
    h.run_steps(3);

    assert!(h.query_by_role_and_label(Role::Button, "Update first.png").is_none(), "the filter hides other names");
    assert!(h.query_by_role_and_label(Role::Button, "Update second.png").is_some(), "names match ignoring case");
}

#[test]
fn a_file_changed_while_the_window_stays_open_shows_without_refresh() {
    /// Steps of the harness's quarter second: over the window's half-second check
    const FRAMES: usize = 4;

    let dir = TempDir::new("resources-updater-idle");
    let file = png(&dir, "bricks.png", 4);
    let mut h = app();
    import(&mut h, &file);
    activate(&mut h, "Resources Updater");
    assert_eq!(outdated(&h), 0);

    png(&dir, "bricks.png", 8);
    h.run_steps(FRAMES);

    assert_eq!(outdated(&h), 1, "the changed file shows without Refresh");
}

/// Focus helper on the harness: the row button `label` of `resource`.
trait FocusRowButton {
    fn focus_row_button(&mut self, label: &str, resource: &str);
}

impl FocusRowButton for Harness<'_, TextureCraftApp> {
    fn focus_row_button(&mut self, label: &str, resource: &str) {
        let name = format!("{label} {resource}");
        row_button(self, &name).focus();
        self.run_steps(2);
    }
}
