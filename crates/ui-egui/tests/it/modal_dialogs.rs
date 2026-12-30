//! An open dialog holds the input: the menus, panels and shortcuts behind it wait for its answer (#1018). The framework's
//! own modal behaviour (focus return, Tab containment, keys to the top dialog only) is the framework's to test; these
//! trials check that the app's pieces stay behind a dialog the app opened.

/// The window drop of a file by path, shared with the other trials that drop files
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod dropped_path;

use egui::{Key, Modifiers, Role, ViewportCommand, ViewportEvent, ViewportId};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use texturecraft_ui_egui::TextureCraftApp;

fn harness() -> Harness<'static, TextureCraftApp> {
    let session = texturecraft_engine::sample_session(256, 64).unwrap();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1600.0, 960.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));

    // A first run would speak the system's language
    h.state_mut().ui.prefs.language = "en".into();
    h.run_steps(4);
    h
}

fn project_name(h: &Harness<'_, TextureCraftApp>) -> String {
    h.state().session.doc.project.name.clone()
}

/// An undo step that the test can watch: the project's name
fn rename(h: &mut Harness<'_, TextureCraftApp>) -> String {
    let before = project_name(h);
    assert!(h.state_mut().run("project.rename", json!({"name": format!("{before} renamed")})).is_some());
    h.run_steps(2);
    before
}

fn invoke(h: &mut Harness<'_, TextureCraftApp>, id: &str) {
    let ctx = h.ctx.clone();
    texturecraft_ui_egui::menus::invoke(h.state_mut(), &ctx, id);
}

/// Opens the About dialog from its menu command and lets it show.
fn open_about(h: &mut Harness<'_, TextureCraftApp>) {
    invoke(h, "ui.about");
    h.run_steps(3);
    assert!(!h.state().framework_dialogs.is_empty(), "About is open");
}

/// Closes the top dialog with its Escape.
fn close_dialog(h: &mut Harness<'_, TextureCraftApp>) {
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(h.state().framework_dialogs.is_empty(), "the dialog closed");
}

fn file_menu_opens(h: &mut Harness<'_, TextureCraftApp>) -> bool {
    // A menu behind a modal may not be offered at all
    if h.query_by_role_and_label(Role::MenuItem, "File").map(|file| file.click()).is_none() {
        return false;
    }
    h.run_steps(3);
    let open = h.query_by_label("Recent Projects").is_some();
    if open {
        h.key_press(Key::Escape);
        h.run_steps(2);
    }
    open
}

fn accessibility_click(h: &mut Harness<'_, TextureCraftApp>, (target_node, target_tree): (egui::accesskit::NodeId, egui::accesskit::TreeId)) {
    h.input_mut().events.push(egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
        action: egui::accesskit::Action::Click,
        target_node,
        target_tree,
        data: None,
    }));
    h.run_steps(2);
}

/// The window's close button, for one frame: whether the close was held.
fn close_is_held(h: &mut Harness<'_, TextureCraftApp>) -> bool {
    h.input_mut().viewports.entry(ViewportId::ROOT).or_default().events.push(ViewportEvent::Close);
    h.step();
    h.input_mut().viewports.entry(ViewportId::ROOT).or_default().events.clear();
    h.output().viewport_output[&ViewportId::ROOT].commands.contains(&ViewportCommand::CancelClose)
}

#[test]
fn a_dialog_keeps_clicks_and_shortcuts_from_the_interface_behind_it() {
    let mut h = harness();
    let before = rename(&mut h);
    let renamed = project_name(&h);

    open_about(&mut h);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(2);
    assert_eq!(project_name(&h), renamed, "Undo waits behind the dialog");
    assert!(!file_menu_opens(&mut h), "the menu bar behind the dialog takes no click");

    close_dialog(&mut h);
    assert!(file_menu_opens(&mut h), "the menu bar answers again once the dialog closed");
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(2);
    assert_eq!(project_name(&h), before, "and so does Undo");
}

#[test]
fn the_brush_size_keys_wait_behind_a_dialog() {
    let mut h = harness();
    h.state_mut().ui.mode = texturecraft_ui_egui::state::Mode::Painting;
    let size = h.state().session.tool.brush.size;

    open_about(&mut h);
    h.key_press(Key::CloseBracket);
    h.run_steps(2);
    assert_eq!(h.state().session.tool.brush.size, size, "] waits behind the dialog");

    close_dialog(&mut h);
    h.key_press(Key::CloseBracket);
    h.run_steps(2);
    assert!(h.state().session.tool.brush.size > size, "] grows the brush once the dialog closed");
}

#[test]
fn escape_closes_export_before_cancelling_the_symmetry_point_pick() {
    let mut h = harness();
    h.state_mut().run("tool.brush", json!({"symmetryX": true})).unwrap();
    h.state_mut().picking_symmetry_plane = true;
    h.run_steps(2);

    invoke(&mut h, "ui.export");
    h.run_steps(3);
    assert!(h.state().ui.windows.export);
    assert!(h.state().picking_symmetry_plane);

    h.key_press(Key::Escape);
    h.run_steps(3);

    assert!(!h.state().ui.windows.export, "Escape closes the top Export dialog");
    assert!(h.state().picking_symmetry_plane, "the pick waits behind Export");

    h.key_press(Key::Escape);
    h.run_steps(3);

    assert!(!h.state().picking_symmetry_plane, "Escape cancels the pick with no dialog open");
}

#[test]
fn an_accessibility_action_cannot_add_a_layer_behind_a_dialog_from_its_opening_pass() {
    let mut h = harness();
    // The add-layer group is the first part to leave a short Layers toolbar, so the window is wide enough to keep it
    h.set_size(egui::vec2(3200.0, 960.0));
    h.run_steps(3);
    let layers = |h: &Harness<'_, TextureCraftApp>| h.state().session.doc.project.layers.len();
    let before = layers(&h);
    let add = h.get_by_label("Add paint layer").accesskit_node().locate();

    // The click arrives in the pass that opens About: the menu command is queued for that pass, as a menu click is,
    // and the click is pushed before it runs (opening outside a pass would hold the pass before it)
    let ctx = h.ctx.clone();
    assert!(craft::ui::runtime::commands::fire(
        &ctx,
        craft::ui::runtime::commands::CommandRef::new("ui.about"),
        craft::ui::runtime::commands::FireSource::Menu
    ));
    accessibility_click(&mut h, add);

    assert_eq!(layers(&h), before, "About holds input from its opening pass");
    assert!(h.get_by_label("Add paint layer").accesskit_node().is_disabled());
    accessibility_click(&mut h, add);
    assert_eq!(layers(&h), before, "and while it stays open");

    close_dialog(&mut h);
    accessibility_click(&mut h, add);
    assert!(layers(&h) > before, "the action works again once the dialog closed");
}

#[test]
fn a_shortcut_cannot_run_behind_a_dialog_from_its_opening_pass() {
    let mut h = harness();
    rename(&mut h);
    let renamed = project_name(&h);

    invoke(&mut h, "ui.about");
    h.input_mut().events.extend([
        egui::Event::ModifiersChanged(Modifiers::COMMAND),
        egui::Event::Key { key: Key::Z, physical_key: Some(Key::Z), pressed: true, repeat: false, modifiers: Modifiers::COMMAND },
    ]);
    h.step();

    assert_eq!(project_name(&h), renamed, "Undo waits from About's opening pass");
}

#[test]
fn the_system_close_request_waits_while_a_dialog_is_open() {
    let mut h = harness();
    open_about(&mut h);
    assert!(close_is_held(&mut h), "a native close cannot skip an open dialog even with a clean project");

    close_dialog(&mut h);
    if !cfg!(target_os = "macos") {
        assert!(!close_is_held(&mut h), "the clean project can close after the dialog is answered");
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_file_drop_cannot_replace_a_project_while_configuration_holds_its_draft() {
    let mut h = harness();
    let dir = super::temp_dir::TempDir::new("modal-project-drop");
    let path = dir.join("replacement.tcraft");
    let mut replacement = texturecraft_engine::sample_session(256, 64).unwrap();
    replacement.doc.project.name = "Replacement".into();
    std::fs::write(&path, replacement.to_project_bytes().unwrap()).unwrap();
    let dropped = std::sync::Arc::new(dropped_path::DroppedPath(path));

    invoke(&mut h, "ui.projectConfig");
    h.run_steps(3);
    h.get_by_role_and_label(Role::TextInput, "Project name").focus();
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.get_by_role_and_label(Role::TextInput, "Project name").type_text("Keep this draft");
    h.run_steps(2);
    assert!(!h.state().session.modified, "the dialog has a draft on a clean project");
    assert_eq!(h.get_by_role_and_label(Role::TextInput, "Project name").accesskit_node().value().as_deref(), Some("Keep this draft"));
    let original = h.state().session.project_id;

    h.input_mut().dropped_files.push(dropped.clone());
    h.run_steps(2);

    assert_eq!(h.state().session.project_id, original, "the drop cannot replace the project behind the dialog");
    assert_eq!(h.get_by_role_and_label(Role::TextInput, "Project name").accesskit_node().value().as_deref(), Some("Keep this draft"));

    h.get_by_role_and_label(Role::Button, "Cancel").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "Resources Updater").click();
    h.run_steps(3);
    assert!(h.state().ui.windows.resources_updater.is_some());
    assert_eq!(h.state().session.project_id, original, "the blocked drop is not replayed");

    h.input_mut().dropped_files.push(dropped);
    h.run_steps(2);
    super::project_loading::settle(&mut h);

    assert_eq!(project_name(&h), "Replacement", "the modeless updater leaves file drops available");
}
