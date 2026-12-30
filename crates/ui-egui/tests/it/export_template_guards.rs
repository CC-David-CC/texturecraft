//! Export dialog > Output templates: deleting a template asks first, and switching away from a
//! template whose last edit does not validate (so is not saved) asks before dropping that edit.

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use texturecraft_ui_egui::TextureCraftApp;

mod library;

use library::Library;

/// The Output templates tab with two user templates, "Alpha tpl" (selected) and "Beta tpl", saved in `library`.
fn harness(library: &Library) -> Harness<'static, TextureCraftApp> {
    let session = texturecraft_engine::sample_session(256, 64).unwrap();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1600.0, 960.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    h.run_steps(4);
    h.state_mut().session.load_export_presets(library.0.clone());
    let base = texturecraft_engine::formats::builtin_presets().remove(0);
    for name in ["Alpha tpl", "Beta tpl"] {
        let preset = texturecraft_engine::formats::ExportPreset { name: name.into(), ..base.clone() };
        h.state_mut().run("export.preset.save", json!({ "preset": preset })).unwrap();
    }
    let ui = &mut h.state_mut().ui;
    ui.windows.export = true;
    ui.export.tab = 1;
    ui.export.preset = "Alpha tpl".into();
    h.run_steps(4);
    h
}

/// Type an invalid file name into the first output of the selected template, as the editor would.
fn break_draft(h: &mut Harness<'_, TextureCraftApp>) {
    let draft = h.state_mut().ui.export.draft.as_mut().unwrap();
    draft.maps[0].file = r"a\b".into();
    assert!(draft.validate().is_err());
    h.run_steps(3);
}

fn selected(h: &Harness<'_, TextureCraftApp>) -> String {
    h.state().ui.export.preset.clone()
}

/// Delete the selected template from the Presets row
fn remove(h: &mut Harness<'_, TextureCraftApp>) {
    h.get_by_role_and_label(egui::Role::Button, "Delete the selected template").click();
    h.run_steps(3);
}

/// Start a new template while the selected one's edit does not validate
fn new_with_broken_draft(h: &mut Harness<'_, TextureCraftApp>) {
    break_draft(h);
    h.get_by_role_and_label(egui::Role::Button, "New template").click();
    h.run_steps(3);
}

/// Pick `name` in the Settings tab's template select, which shows "Alpha tpl"
fn settings_select(h: &mut Harness<'_, TextureCraftApp>, name: &str) {
    h.get_by_role_and_label(egui::Role::Tab, "Settings").click();
    h.run_steps(3);

    h.get_all_by_role(egui::Role::ComboBox)
        .find(|select| select.value().as_deref() == Some("Alpha tpl"))
        .unwrap_or_else(|| panic!("no template select showing Alpha tpl"))
        .click();
    h.run_steps(3);
    h.get_all_by_label(name).last().unwrap_or_else(|| panic!("no {name} entry")).click();
    h.run_steps(3);
}

/// Pick "Beta tpl" in the Settings tab's select while the selected template's edit does not validate
fn settings_select_with_broken_draft(h: &mut Harness<'_, TextureCraftApp>) {
    break_draft(h);
    settings_select(h, "Beta tpl");
}

/// A guard case: its name, the action, the question's button that keeps everything
type GuardCase = (&'static str, fn(&mut Harness<'_, TextureCraftApp>), &'static str);

#[test]
fn actions_that_leave_or_delete_ask_first_and_cancel_keeps_everything() {
    // (case, the action, the question's button that keeps everything)
    let cases: [GuardCase; 3] = [
        ("remove", remove, "Cancel"),
        ("new-broken", new_with_broken_draft, "Keep editing"),
        ("select-broken", settings_select_with_broken_draft, "Keep editing"),
    ];
    for (case, act, keep) in cases {
        let library = Library::new(&format!("ask-{case}"));
        let mut h = harness(&library);
        assert_eq!(library.files(), 2);
        act(&mut h);

        assert!(h.state().ui.export.ask.is_some(), "{case}: asks first");
        assert_eq!(library.files(), 2, "{case}: nothing changes before the answer");
        assert_eq!(selected(&h), "Alpha tpl", "{case}: the selection waits for the answer");

        // The export dialog has a Cancel too; the question's comes last
        h.get_all_by_label(keep).last().unwrap().click();
        h.run_steps(3);

        assert!(h.state().ui.windows.export, "{case}: the export dialog stays open");
        assert!(h.state().ui.export.ask.is_none(), "{case}: the question closed");
        assert_eq!(library.files(), 2, "{case}: Cancel keeps the files");
        let names: Vec<&str> = h.state().session.export_presets.list.iter().map(|p| p.name.as_str()).collect();
        assert!(names.contains(&"Alpha tpl") && names.contains(&"Beta tpl") && names.len() == 2, "{case}: the list is kept: {names:?}");
        assert_eq!(selected(&h), "Alpha tpl", "{case}: the selection is kept");
    }

    // A valid edit leaves through the select without a question
    let library = Library::new("ask-select-valid");
    let mut h = harness(&library);
    let first = h.state().ui.export.draft.as_ref().unwrap().maps[0].file.clone();
    h.get_all_by_role(egui::Role::TextInput)
        .find(|field| field.value().as_deref() == Some(first.as_str()))
        .unwrap_or_else(|| panic!("no file name field holding {first}"))
        .set_text_value_accesskit("$mesh_ok");
    h.run_steps(4);
    assert_eq!(h.state().session.export_preset("Alpha tpl").unwrap().maps[0].file, "$mesh_ok", "the valid edit is saved");
    settings_select(&mut h, "Beta tpl");
    assert!(h.state().ui.export.ask.is_none(), "nothing to ask: the edit is saved");
    assert_eq!(selected(&h), "Beta tpl");
}

#[test]
fn delete_ok_removes_the_template_and_its_file() {
    let library = Library::new("delete-ok");
    let mut h = harness(&library);
    h.get_by_role_and_label(egui::Role::Button, "Delete the selected template").click();
    h.run_steps(3);
    h.get_by_label("Delete").click();
    h.run_steps(3);
    assert_eq!(library.files(), 1, "the file is gone");
    assert!(!h.state().session.export_presets.list.iter().any(|p| p.name == "Alpha tpl"));
    assert!(h.state().ui.export.ask.is_none());
}

#[test]
fn unfinished_edit_asks_before_selecting_another_template_and_keep_editing_stays() {
    let library = Library::new("keep-editing");
    let mut h = harness(&library);
    break_draft(&mut h);
    h.get_by_label_contains("Beta tpl").scroll_to_me();
    h.run_steps(12);
    h.get_by_label_contains("Beta tpl").click();
    h.run_steps(3);
    assert_eq!(selected(&h), "Alpha tpl", "the selection waits for the answer");
    h.get_by_label("Keep editing").click();
    h.run_steps(3);
    assert_eq!(selected(&h), "Alpha tpl");
    assert_eq!(h.state().ui.export.draft.as_ref().unwrap().maps[0].file, r"a\b", "the edit is intact");
    assert!(h.state().ui.export.ask.is_none());
}

#[test]
fn unfinished_edit_discard_switches_to_the_other_template() {
    let library = Library::new("discard");
    let mut h = harness(&library);
    break_draft(&mut h);
    h.get_by_label_contains("Beta tpl").scroll_to_me();
    h.run_steps(12);
    h.get_by_label_contains("Beta tpl").click();
    h.run_steps(3);
    h.get_by_label("Discard changes").click();
    h.run_steps(3);
    assert_eq!(selected(&h), "Beta tpl");
    let draft = h.state().ui.export.draft.as_ref().unwrap();
    assert_eq!(draft.name, "Beta tpl");
    assert!(draft.validate().is_ok(), "the dropped edit did not follow");
    let alpha = h.state().session.export_preset("Alpha tpl").unwrap();
    assert_ne!(alpha.maps[0].file, r"a\b", "the invalid edit was never saved");
}

#[test]
fn a_saved_edit_switches_without_asking() {
    let library = Library::new("saved");
    let mut h = harness(&library);
    let mut draft = h.state().ui.export.draft.clone().unwrap();
    draft.maps[0].file = "$mesh_Edited".into();
    assert!(draft.validate().is_ok());
    h.state_mut().run("export.preset.save", json!({ "preset": draft })).unwrap();
    h.run_steps(3);
    h.get_by_label_contains("Beta tpl").scroll_to_me();
    h.run_steps(12);
    h.get_by_label_contains("Beta tpl").click();
    h.run_steps(3);
    assert!(h.state().ui.export.ask.is_none(), "nothing to ask: the edit is saved");
    assert_eq!(selected(&h), "Beta tpl");
    assert_eq!(h.state().session.export_preset("Alpha tpl").unwrap().maps[0].file, "$mesh_Edited");
}

#[test]
fn output_templates_keeps_export_and_save_until_an_edit_does_not_validate() {
    let library = Library::new("footer-on-templates");
    let mut h = harness(&library);

    // The window's footer is drawn after the app's own menus, which have an Export too
    let disabled = |h: &Harness<'_, TextureCraftApp>, label: &str| h.get_all_by_label(label).last().unwrap().accesskit_node().is_disabled();

    assert!(!disabled(&h, "Export"), "Export works from the templates tab");
    assert!(!disabled(&h, "Save settings"), "Save settings works from the templates tab");

    break_draft(&mut h);

    assert!(disabled(&h, "Export"), "an invalid edit holds Export");
    assert!(disabled(&h, "Save settings"), "an invalid edit holds Save settings");
}
