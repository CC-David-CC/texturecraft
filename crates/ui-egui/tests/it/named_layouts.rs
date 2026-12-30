//! Saved named-layout commands remain available to shortcuts and automation after their menu is removed.

use egui::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::docking::Panel;
use texturecraft_ui_egui::state::Mode;

fn app() -> Harness<'static, TextureCraftApp> {
    let session = texturecraft_engine::sample_session(256, 64).unwrap();
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 960.0))
        .with_accessibility_check(false)
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    harness.run_steps(4);
    harness
}

/// Exercise the existing dialog through a bound shortcut; named layouts are no longer in the menu.
fn layouts_menu(harness: &mut Harness<'_, TextureCraftApp>, entry: &str) {
    let id = match entry {
        "Save current layout as..." => "ui.layout.saveAs",
        "Manage layouts..." => "ui.layout.manage",
        name => {
            let reply = invoke(harness, serde_json::json!({"id": "ui.layout.apply", "name": name}));
            assert_eq!(reply["ok"], true);
            harness.run_steps(3);
            return;
        }
    };
    harness.state_mut().ui.keymap.insert(id.into(), "F12".into());
    harness.run_steps(2);
    harness.key_press(egui::Key::F12);
    harness.run_steps(3);
    harness.state_mut().ui.keymap.remove(id);
}

/// The dialog's text field: the one nearest the window center, where dialogs open (the shelf search is another)
fn dialog_input<'a>(harness: &'a Harness<'_, TextureCraftApp>) -> egui_kittest::Node<'a> {
    let center = harness.ctx.content_rect().center();
    harness
        .get_all_by_role(Role::TextInput)
        .min_by(|a, b| a.rect().center().distance(center).total_cmp(&b.rect().center().distance(center)))
        .expect("the dialog's field")
}

fn save_as(harness: &mut Harness<'_, TextureCraftApp>, name: &str) {
    layouts_menu(harness, "Save current layout as...");
    dialog_input(&*harness).type_text(name);
    harness.run_steps(2);
    harness.get_by_role_and_label(Role::Button, "Save").click();
    harness.run_steps(3);
}

/// Presses the button labelled `label` that a dialog opened over another added: the one whose node is not among
/// `before`, the nodes of that label shown before the dialog opened.
fn click_new_button(harness: &mut Harness<'_, TextureCraftApp>, label: &str, before: &[egui::accesskit::NodeId]) {
    let added: Vec<_> = harness.get_all_by_role_and_label(Role::Button, label).filter(|node| !before.contains(&node.accesskit_node().locate().0)).collect();
    assert_eq!(added.len(), 1, "the question added one {label} button");
    added[0].click();
}

fn button_ids(harness: &Harness<'_, TextureCraftApp>, label: &str) -> Vec<egui::accesskit::NodeId> {
    harness.get_all_by_role_and_label(Role::Button, label).map(|node| node.accesskit_node().locate().0).collect()
}

#[test]
fn a_layout_saved_from_a_shortcut_comes_back_through_automation() {
    let mut harness = app();
    harness.state_mut().ui.dock.close(Panel::Assets);
    save_as(&mut harness, "No shelf");
    assert!(harness.state().ui.has_named_layout("No shelf"));

    harness.state_mut().ui.dock.focus(Panel::Assets);
    harness.state_mut().ui.uv_view.zoom = 4.0;
    harness.state_mut().ui.mesh_wireframe = true;
    harness.state_mut().ui.mode = Mode::Rendering;
    harness.run_steps(2);

    layouts_menu(&mut harness, "No shelf");

    let ui = &harness.state().ui;
    assert!(!ui.dock.is_open(Panel::Assets), "the saved panels are back");
    assert_eq!((ui.uv_view.zoom, ui.mesh_wireframe, ui.mode), (4.0, true, Mode::Rendering), "zoom, wireframe and mode stay");
}

#[test]
fn saving_under_a_taken_name_asks_before_replacing() {
    let mut harness = app();
    harness.state_mut().ui.dock.close(Panel::Assets);
    save_as(&mut harness, "Mine");
    harness.state_mut().ui.dock.close(Panel::Layers);

    save_as(&mut harness, "Mine");
    assert!(harness.state().ui.named_layouts[0].painting.is_open(Panel::Layers), "nothing is replaced before the answer");
    harness.get_by_role_and_label(Role::Button, "Replace").click();
    harness.run_steps(3);

    assert_eq!(harness.state().ui.named_layouts.len(), 1);
    assert!(!harness.state().ui.named_layouts[0].painting.is_open(Panel::Layers), "Replace saved the current panels");
    assert!(harness.state().ui.layout_dialog.is_none(), "the answer closes the dialogs");
}

#[test]
fn a_layout_is_renamed_and_deleted_from_the_manage_dialog() {
    let mut harness = app();
    save_as(&mut harness, "First");
    harness.state_mut().ui.save_named_layout("Other");
    layouts_menu(&mut harness, "Manage layouts...");

    // F2 on the picked row renames it in place; Enter commits the new name
    harness.get_all_by_label("First").next().expect("the First row").click();
    harness.run_steps(2);
    harness.key_press(egui::Key::F2);
    harness.run_steps(2);
    harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    harness.get_all_by_role(Role::TextInput).find(|node| node.is_focused()).expect("F2 focuses the row's name field").type_text("Second");
    harness.run_steps(2);
    harness.key_press(egui::Key::Enter);
    harness.run_steps(3);
    let ui = &harness.state().ui;
    assert!(ui.has_named_layout("Second") && !ui.has_named_layout("First"), "the rename reached the store");
    assert_eq!(ui.named_layouts.len(), 2);

    // Delete asks first; the question's own Delete removes the layout
    let list_delete = button_ids(&harness, "Delete");
    harness.get_by_role_and_label(Role::Button, "Delete").click();
    harness.run_steps(3);
    assert_eq!(harness.state().ui.named_layouts.len(), 2, "delete asks first");
    click_new_button(&mut harness, "Delete", &list_delete);
    harness.run_steps(3);

    let ui = &harness.state().ui;
    assert!(!ui.has_named_layout("Second") && ui.has_named_layout("Other"), "only the picked layout is deleted");
    assert_eq!(ui.layout_dialog, Some(texturecraft_ui_egui::named_layouts::LayoutDialog::Manage), "the list stays open");
}

#[test]
fn a_reset_closes_the_manage_list_and_reopening_shows_one() {
    let mut harness = app();
    harness.state_mut().ui.save_named_layout("Only");
    layouts_menu(&mut harness, "Manage layouts...");
    assert_eq!(harness.get_all_by_role_and_label(Role::Button, "Delete").count(), 1, "the list is open");

    harness.state_mut().ui.adopt_layout(texturecraft_ui_egui::state::UiState::default());
    harness.run_steps(3);
    assert_eq!(harness.query_all_by_role_and_label(Role::Button, "Delete").count(), 0, "the reset closed the list");

    layouts_menu(&mut harness, "Manage layouts...");
    assert_eq!(harness.get_all_by_role_and_label(Role::Button, "Delete").count(), 1, "one list after reopening");
}

fn invoke(harness: &mut Harness<'_, TextureCraftApp>, params: serde_json::Value) -> serde_json::Value {
    let context = harness.ctx.clone();
    texturecraft_ui_egui::control::handle(harness.state_mut(), &context, "ui.menu.invoke", &params)
}

#[test]
fn the_control_channel_switches_to_a_layout_by_name_and_rejects_unknown_names() {
    let mut harness = app();
    harness.state_mut().ui.dock.close(Panel::Assets);
    harness.state_mut().ui.save_named_layout("No shelf");
    harness.state_mut().ui.dock.focus(Panel::Assets);
    harness.state_mut().ui.uv_view.zoom = 2.0;

    let reply = invoke(&mut harness, serde_json::json!({"id": "ui.layout.apply", "name": "No shelf"}));
    assert_eq!(reply["ok"], true, "{reply}");
    assert!(!harness.state().ui.dock.is_open(Panel::Assets));
    assert_eq!(harness.state().ui.uv_view.zoom, 2.0);

    harness.state_mut().ui.dock.focus(Panel::Assets);
    for params in [serde_json::json!({"id": "ui.layout.apply", "name": "Nope"}), serde_json::json!({"id": "ui.layout.apply"})] {
        let reply = invoke(&mut harness, params);
        assert_eq!(reply["ok"], false, "{reply}");
    }
    assert!(harness.state().ui.dock.is_open(Panel::Assets), "an unknown name changes nothing");
}
