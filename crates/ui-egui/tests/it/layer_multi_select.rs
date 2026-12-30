//! Shift+click and Ctrl/Cmd+click on Layers panel rows select several layers, as in the
//! reference app, and the selected rows are highlighted.

use egui::{Event, Modifiers, PointerButton, Pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use texturecraft_engine::core::LayerId;
use texturecraft_engine::execute;
use texturecraft_ui_egui::TextureCraftApp;

/// Paint layers "Row A" (bottom) to "Row D" (top) in the active texture set, "Row D" selected.
fn harness() -> (Harness<'static, TextureCraftApp>, [LayerId; 4]) {
    let mut session = texturecraft_engine::sample_session(256, 64).unwrap();
    let rows = ["Row A", "Row B", "Row C", "Row D"]
        .map(|name| LayerId(execute(&mut session, "layer.add.paint", &json!({ "name": name })).unwrap()["layer"].as_u64().unwrap()));
    let mut h = Harness::builder()
        .with_size(egui::vec2(1600.0, 1200.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    h.run_steps(4);
    (h, rows)
}

/// Frames for a scroll to bring a row into view (it animates)
const SCROLL_FRAMES: usize = 25;

/// Scrolls the row `name` into view: six rows overflow the Layers panel
fn show_row(harness: &mut Harness<'_, TextureCraftApp>, name: &str) {
    super::layer_row(harness, name).scroll_to_me();
    harness.run_steps(SCROLL_FRAMES);
}

/// Click the row `name` while `modifiers` are held (pressed before and released after the click).
fn click(harness: &mut Harness<'_, TextureCraftApp>, name: &str, modifiers: Modifiers) {
    show_row(harness, name);
    let at: Pos2 = super::layer_row(harness, name).rect().center();

    harness.event(Event::PointerMoved(at));
    harness.event(Event::ModifiersChanged(modifiers));
    harness.run_steps(1);
    harness.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers });
    harness.run_steps(1);
    harness.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: false, modifiers });
    harness.run_steps(2);
    harness.event(Event::ModifiersChanged(Modifiers::NONE));
    harness.run_steps(2);
}

fn highlighted(h: &Harness<'_, TextureCraftApp>, name: &str) -> bool {
    // The list reports a selected row as selected
    super::layer_row(h, name).accesskit_node().is_selected() == Some(true)
}

#[test]
fn shift_click_selects_a_range_and_highlights_its_rows() {
    let (mut h, [a, b, c, d]) = harness();
    click(&mut h, "Row B", Modifiers::NONE);
    click(&mut h, "Row D", Modifiers::SHIFT);
    assert_eq!(h.state().session.selected_layers(), [d, c, b]);
    assert_eq!(h.state().session.selected_layer(), Some(d), "the clicked row is the active layer");
    for name in ["Row B", "Row C", "Row D"] {
        assert!(highlighted(&h, name), "{name} is highlighted");
    }
    assert!(!highlighted(&h, "Row A"));

    // A second Shift+click ranges from B again, and Delete removes both layers
    click(&mut h, "Row A", Modifiers::SHIFT);
    assert_eq!(h.state().session.selected_layers(), [b, a], "the range starts at the last plain click");
    h.key_press(egui::Key::Delete);
    h.run_steps(3);
    let project = &h.state().session.doc.project;
    assert!(project.layer(a).is_err() && project.layer(b).is_err());
    assert!(project.layer(c).is_ok() && project.layer(d).is_ok());
}

/// Right-click the row `name` and choose the menu item whose label starts with `item`.
fn row_menu(harness: &mut Harness<'_, TextureCraftApp>, name: &str, item: &str) {
    show_row(harness, name);

    super::layer_row(harness, name).click_secondary();
    harness.run_steps(3);
    harness.get_by(|node| node.label().is_some_and(|label| label.starts_with(item))).click();
    harness.run_steps(3);
}

#[test]
fn the_row_menu_of_a_selected_row_acts_on_the_whole_selection() {
    let (mut h, [a, b, c, _]) = harness();
    click(&mut h, "Row A", Modifiers::NONE);
    click(&mut h, "Row C", Modifiers::COMMAND);
    row_menu(&mut h, "Row C", "Duplicate layer(s)");
    let names: Vec<String> = h.state().session.selected_layers().iter().map(|id| h.state().session.doc.project.layer(*id).unwrap().name.clone()).collect();
    assert_eq!(names, ["Row C copy", "Row A copy"], "both selected layers are duplicated");

    click(&mut h, "Row A", Modifiers::NONE);
    click(&mut h, "Row C", Modifiers::COMMAND);
    row_menu(&mut h, "Row A", "Group layer(s)");
    let folder = h.state().session.selected_layer().unwrap();
    assert_eq!(h.state().session.doc.project.layer(folder).unwrap().children(), [a, c], "both go into the folder");

    // On a row outside the selection, only that row
    row_menu(&mut h, "Row B", "Remove layer(s)");
    let project = &h.state().session.doc.project;
    assert!(project.layer(b).is_err());
    assert!(project.layer(a).is_ok() && project.layer(c).is_ok());
}

#[test]
fn the_row_menu_of_an_unselected_row_acts_on_that_row_only() {
    let (mut h, [a, b, c, _]) = harness();
    click(&mut h, "Row A", Modifiers::NONE);
    click(&mut h, "Row C", Modifiers::COMMAND);
    row_menu(&mut h, "Row B", "Duplicate layer(s)");
    let project = &h.state().session.doc.project;
    assert_eq!(project.layers.values().filter(|layer| layer.name.ends_with(" copy")).count(), 1);
    assert!(project.layers.values().any(|layer| layer.name == "Row B copy"));
    assert!(project.layer(a).is_ok() && project.layer(b).is_ok() && project.layer(c).is_ok());
}

/// Click the eye of the row `name`: its visibility cell, named "Visibility" and the row's name.
fn click_eye(h: &mut Harness<'_, TextureCraftApp>, name: &str) {
    show_row(h, name);
    let eye = h.get_by_label(&format!("Visibility {name}")).rect().center();
    h.drag_at(eye);
    h.drop_at(eye);
    h.run_steps(3);
}

fn visible(h: &Harness<'_, TextureCraftApp>, layer: LayerId) -> bool {
    h.state().session.doc.project.layer(layer).unwrap().visible
}

#[test]
fn the_eye_of_a_selected_row_shows_or_hides_that_layer_only() {
    let (mut h, [a, _, c, _]) = harness();
    click(&mut h, "Row A", Modifiers::NONE);
    click(&mut h, "Row C", Modifiers::COMMAND);
    let selection = h.state().session.selected_layers();
    assert!(selection.contains(&a) && selection.contains(&c), "A and C are selected: {selection:?}");
    click_eye(&mut h, "Row C");
    assert!(!visible(&h, c), "C is hidden");
    assert!(visible(&h, a), "A, also selected, stays shown");
    assert_eq!(h.state().session.selected_layers(), selection, "the selection stays");
    click_eye(&mut h, "Row C");
    assert!(visible(&h, c), "a second click shows C again");
}

#[test]
fn the_eye_of_an_unselected_row_acts_on_its_own_layer_and_keeps_the_selection() {
    let (mut h, [a, b, c, _]) = harness();
    click(&mut h, "Row A", Modifiers::NONE);
    click(&mut h, "Row C", Modifiers::COMMAND);
    let selection = h.state().session.selected_layers();
    click_eye(&mut h, "Row B");
    assert!(!visible(&h, b), "B is hidden");
    assert!(visible(&h, a) && visible(&h, c), "the selected layers stay shown");
    assert_eq!(h.state().session.selected_layers(), selection, "the selection stays");
}
