//! The filter card in Properties swaps a filter through its picker, and Add filter adds one with its picker open

use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::{Value, json};
use texturecraft_engine::StackTarget;
use texturecraft_engine::core::{Filter, LayerId};
use texturecraft_ui_egui::TextureCraftApp;

use crate::filter_support::{WINDOW_HEIGHT, app_with, click_at, filter_card_rect, filter_of};

/// The app with an Invert filter on a fill layer's content, selected so Properties shows its card
fn app_with_invert() -> (Harness<'static, TextureCraftApp>, LayerId) {
    app_with("invert", "content", WINDOW_HEIGHT)
}

/// The filter effect whose picker is open, if any
fn open_picker_of(harness: &Harness<'_, TextureCraftApp>) -> Option<u64> {
    harness.state().ui.filter_picker()
}

/// Clicks the filter card of effect `effect`, which opens its picker
fn open_picker(harness: &mut Harness<'_, TextureCraftApp>, effect: LayerId) {
    let at = filter_card_rect(harness).expect("Properties shows the filter card").center();
    click_at(harness, at);
    assert_eq!(open_picker_of(harness), Some(effect.0), "clicking the card opens the picker");
}

#[test]
fn picking_from_the_slot_swaps_the_filter() {
    let (mut harness, effect) = app_with_invert();
    assert!(harness.query_by_label("Sharpen Intensity").is_none(), "Invert has no Sharpen rows");
    open_picker(&mut harness, effect);

    // The picker's search field has the focus as it opens. The grid opens at the current filter and builds only the
    // tiles in view, so another filter is looked for through the search
    harness.event(egui::Event::Text("blur".into()));
    harness.run_steps(3);
    assert!(harness.query_all_by_label("Blur").count() > 0, "the picker lists the library's filters");

    search(&mut harness, "sharp");

    assert_eq!(harness.query_all_by_label("Blur").count(), 0, "the search hides filters that don't match");

    let at = harness.get_by_label("Sharpen").rect().center();
    click_at(&mut harness, at);

    assert!(matches!(filter_of(&harness, effect), Filter::Sharpen { .. }), "{:?}", filter_of(&harness, effect));
    assert_eq!(open_picker_of(&harness), None, "a pick closes the picker");
    // The row is a group named after its caption around its slider of the same name
    assert!(harness.query_by_role_and_label(Role::Slider, "Sharpen Intensity").is_some(), "the sheet shows the new filter's rows");
}

/// Opens the wand's Add effect menu and clicks Filter
fn add_filter_from_the_wand(harness: &mut Harness<'_, TextureCraftApp>) {
    let at = harness.get_by_role_and_label(Role::Button, "Add effect").rect().center();
    click_at(harness, at);

    // PLAN: assumes layers-w6's Add effect menu exposes its rows as `Role::MenuItem` named by their text (ly.A10)
    let at = harness.get_by_role_and_label(Role::MenuItem, "Filter").rect().center();
    click_at(harness, at);
}

/// The selected filter effect
fn selected_effect(harness: &Harness<'_, TextureCraftApp>) -> LayerId {
    let StackTarget::Effect(added) = harness.state().session.target else { panic!("a filter effect is selected") };
    added
}

#[test]
fn add_filter_adds_a_filter_selects_it_and_opens_its_picker() {
    let (mut harness, _) = app_with_invert();
    add_filter_from_the_wand(&mut harness);

    let added = selected_effect(&harness);
    assert!(matches!(filter_of(&harness, added), Filter::Empty), "{:?}", filter_of(&harness, added));
    assert!(filter_card_rect(&harness).is_some(), "Properties shows the new filter's card");
    assert_eq!(open_picker_of(&harness), Some(added.0), "the new filter's picker is open to choose the real filter");
    assert!(harness.query_by_label("Blur").is_some(), "the picker shows its filters");

    // The search field has the focus, and a search brings Sharpen into view
    search(&mut harness, "sharp");
    let at = harness.get_by_label("Sharpen").rect().center();
    click_at(&mut harness, at);

    assert!(matches!(filter_of(&harness, added), Filter::Sharpen { .. }), "{:?}", filter_of(&harness, added));
}

#[test]
fn escape_after_add_filter_keeps_the_empty_filter() {
    let (mut harness, _) = app_with_invert();
    add_filter_from_the_wand(&mut harness);

    assert!(harness.query_by_label("Blur").is_some(), "Add filter opened the picker");

    harness.key_press(egui::Key::Escape);
    harness.run_steps(3);

    let added = selected_effect(&harness);
    assert_eq!(open_picker_of(&harness), None, "Escape closes the picker");
    assert!(harness.query_by_label("Blur").is_none());
    assert!(matches!(filter_of(&harness, added), Filter::Empty), "{:?}", filter_of(&harness, added));

    harness.state_mut().run("edit.undo", Value::Null);

    assert!(harness.state().session.doc.project.effect(added).is_none(), "one undo removes the empty filter");
}

#[test]
fn add_filter_on_a_mask_adds_it_to_the_mask() {
    let (mut harness, _) = app_with_invert();
    let layer = harness.state().session.selected_layer().unwrap();

    // A new mask becomes the selected target, so the wand adds to it
    harness.state_mut().run("mask.add.white", json!({"layer": layer.0}));
    harness.run_steps(3);

    add_filter_from_the_wand(&mut harness);

    let added = selected_effect(&harness);
    let mask = harness.state().session.doc.project.layer(layer).unwrap().mask.clone().unwrap();

    assert!(mask.effects.iter().any(|effect| effect.id == added), "the filter went on the mask");
    assert!(matches!(filter_of(&harness, added), Filter::Empty), "{:?}", filter_of(&harness, added));
    assert_eq!(open_picker_of(&harness), Some(added.0), "the mask filter's picker is open");
    // The grid builds only the tiles in view, so each filter is looked for through the search
    search(&mut harness, "sharp");
    assert!(harness.query_by_label("Sharpen").is_some(), "mask filters are listed");
    search(&mut harness, "normal invert");
    assert!(harness.query_by_label("Normal Invert").is_none(), "the picker leaves out content-only filters");
    search(&mut harness, "grayscale");
    assert!(harness.query_by_label("Grayscale Conversion").is_some(), "masks take Grayscale Conversion");
}

/// Replaces the text of the open picker's search field, which holds the focus, with `text`
fn search(harness: &mut Harness<'_, TextureCraftApp>, text: &str) {
    harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    harness.event(egui::Event::Text(text.into()));
    harness.run_steps(3);
}

#[test]
fn add_filter_reopens_closed_properties_to_show_its_picker() {
    let (mut harness, _) = app_with_invert();
    harness.state_mut().ui.dock.close(texturecraft_ui_egui::docking::Panel::Properties);
    harness.run_steps(3);

    assert!(filter_card_rect(&harness).is_none(), "Properties is closed");

    add_filter_from_the_wand(&mut harness);

    let added = selected_effect(&harness);
    assert!(filter_card_rect(&harness).is_some(), "Add filter reveals Properties");
    assert_eq!(open_picker_of(&harness), Some(added.0), "the request held until Properties showed");
    assert!(harness.query_by_label("Blur").is_some(), "the picker opens immediately");
}
