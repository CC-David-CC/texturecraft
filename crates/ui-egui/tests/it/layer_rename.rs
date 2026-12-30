//! Renaming a layer in the stack: a double click on its name opens the editor, Enter commits one
//! undoable rename, and the shortcuts (Undo) work again afterwards.

use egui::accesskit::Role;
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use texturecraft_ui_egui::TextureCraftApp;

fn harness() -> (Harness<'static, TextureCraftApp>, u64) {
    let session = texturecraft_engine::sample_session(256, 64).unwrap();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1600.0, 960.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    h.run_steps(4);
    let layer = h.state().session.selected_layer().unwrap().0;
    (h, layer)
}

fn name(h: &Harness<'_, TextureCraftApp>, layer: u64) -> String {
    h.state().session.doc.project.layers.values().find(|l| l.id.0 == layer).unwrap().name.clone()
}

/// Whether the rename editor shows `text`: a shown text input holding it.
fn editor_open(h: &Harness<'_, TextureCraftApp>, text: &str) -> bool {
    h.query_all_by(|n| is_editor(n, text)).next().is_some()
}

/// The editor the user meets: its field also carries a hidden inner text node with the same value.
fn is_editor(n: &egui_kittest::kittest::AccessKitNode<'_>, text: &str) -> bool {
    n.role() == Role::TextInput && !n.is_hidden() && n.value().as_deref() == Some(text)
}

/// Open the editor on `layer` by a double click on its name, select its text and type `text`.
fn start(h: &mut Harness<'_, TextureCraftApp>, layer: u64, text: &str) {
    let current = name(h, layer);
    // A double click on the name starts the list's in-place rename; the row's centre can fall on a thumbnail, whose
    // double click opens what it shows instead
    let row = super::layer_row(h, &current).rect();
    let at = h
        .query_all_by(|n| n.role() == Role::Cell && n.label().as_deref() == Some(current.as_str()))
        .map(|n| n.rect())
        .filter(|cell| row.contains(cell.center()))
        // The thumbnail's cell carries the row's name too; the name column is the wider
        .max_by(|a, b| a.width().total_cmp(&b.width()))
        .expect("the row shows its name in the name column")
        .center();
    super::double_click_at(h, at);
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.event(egui::Event::Text(text.into()));
    h.run_steps(3);
}

#[test]
fn cut_removes_label_text_and_keeps_the_layer() {
    let (mut h, layer) = harness();
    let original = name(&h, layer);
    h.ctx.set_os(egui::os::OperatingSystem::Mac);
    start(&mut h, layer, "New label");
    h.key_press_modifiers(Modifiers::MAC_CMD | Modifiers::COMMAND, Key::A);
    h.run_steps(2);

    h.event(egui::Event::Cut);
    h.run_steps(3);

    assert_eq!(name(&h, layer), original);
    let row = super::layer_row(&h, &original).rect();
    let mut emptied = h.query_all_by(|n| n.role() == Role::TextInput && !n.is_hidden() && n.value().is_none_or(|text| text.is_empty()));
    assert!(emptied.any(|n| row.contains(n.rect().center())), "the editor stays open on the row with its text cut");
    assert!(!editor_open(&h, "New label"));
}

#[test]
fn enter_renames_and_undo_works_afterwards() {
    let (mut h, layer) = harness();
    let before = name(&h, layer);
    start(&mut h, layer, "Rust streaks");
    assert!(editor_open(&h, "Rust streaks"), "the row menu opened the editor");
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert!(!editor_open(&h, "Rust streaks"), "Enter closes the editor");
    assert_eq!(name(&h, layer), "Rust streaks");
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(3);
    assert_eq!(name(&h, layer), before, "Ctrl+Z undoes the rename");
}

#[test]
fn a_bound_viewport_click_finishes_renaming_without_dispatching_typed_keys() {
    let (mut h, layer) = harness();
    h.state_mut().ui.keymap.insert("window.toggle_panels".into(), "F7\nShift+LMB".into());
    start(&mut h, layer, "Click");
    let pos = h.state().viewport_rect.center();
    h.hover_at(pos);
    h.run_steps(2);
    assert!(editor_open(&h, "Click"));

    let key = |key, pressed| egui::Event::Key { key, physical_key: None, pressed, modifiers: Modifiers::NONE, repeat: false };
    h.input_mut().events.extend([key(Key::F7, true), key(Key::F7, false), key(Key::S, true), egui::Event::Text("s".into()), key(Key::S, false)]);
    h.run_steps(3);
    let panels_hidden = |h: &Harness<'_, TextureCraftApp>| craft::ui::shell::chrome_state(&h.ctx, egui::ViewportId::ROOT).chrome_hidden;
    assert!(!panels_hidden(&h), "a typed bound key does not toggle the panels");
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::SHIFT });
        h.run_steps(2);
    }
    let hidden = craft::ui::shell::chrome_state(&h.ctx, egui::ViewportId::ROOT).chrome_hidden;
    assert!(hidden, "only the click toggles the panels");
    assert!(!editor_open(&h, "Clicks"), "the click ends the rename");
    assert_eq!(name(&h, layer), "Clicks", "text before the click is part of the committed name");
}

/// Escape closes the editor and keeps the layer's name, with no undo step
#[test]
fn escape_cancels() {
    let (mut h, layer) = harness();
    let before = name(&h, layer);
    let modified = h.state().session.modified;
    start(&mut h, layer, "Never applied");
    assert!(editor_open(&h, "Never applied"), "the double click opened the editor");
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(!editor_open(&h, "Never applied"), "Escape closes the editor");
    assert_eq!(name(&h, layer), before, "and keeps the name");
    assert_eq!(h.state().session.modified, modified, "the cancelled rename is no edit");
}

/// A click elsewhere in the layer stack ends the editor and keeps the typed name
#[test]
fn a_click_elsewhere_renames() {
    let (mut h, layer) = harness();
    start(&mut h, layer, "Clicked away");
    assert!(editor_open(&h, "Clicked away"), "the double click opened the editor");
    let edit = h.get_by(|n| is_editor(n, "Clicked away")).rect();
    // Below the editor's row, in the layer stack
    let away = egui::pos2(edit.center().x, edit.bottom() + 120.0);
    h.drag_at(away);
    h.drop_at(away);
    h.run_steps(3);
    assert!(!editor_open(&h, "Clicked away"), "a click elsewhere closes the editor");
    assert_eq!(name(&h, layer), "Clicked away", "and renames the layer");
}
