//! The Filter effect card in Properties: the channel pills and the card's restore of the filter's defaults

use crate::filter_support::{WINDOW_HEIGHT, app_with, click_at, filter_card_rect, filter_of};
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use texturecraft_engine::core::{Channel, LayerId};
use texturecraft_ui_egui::TextureCraftApp;

/// The channels effect `effect` leaves alone
fn off_channels(harness: &Harness<'_, TextureCraftApp>, effect: LayerId) -> Vec<Channel> {
    harness.state().session.doc.project.effect(effect).unwrap().1.off_channels.iter().copied().collect()
}

/// A real pointer click at `pos` with Alt held, as a solo click arrives
fn alt_click_at(harness: &mut Harness<'_, TextureCraftApp>, pos: egui::Pos2) {
    let alt = egui::Modifiers::ALT;
    harness.event(egui::Event::ModifiersChanged(alt));
    harness.event(egui::Event::PointerMoved(pos));
    harness.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, modifiers: alt });
    harness.run_steps(1);
    harness.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, modifiers: alt });
    harness.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    harness.run_steps(3);
}

#[test]
fn a_pill_click_switches_its_channel_and_alt_keeps_only_it() {
    let (mut harness, effect) = app_with("warp", "content", WINDOW_HEIGHT);
    assert!(off_channels(&harness, effect).is_empty(), "a new filter works on every channel");

    let rough = harness.get_by_role_and_label(Role::Button, "Rough").rect();
    click_at(&mut harness, rough.center());

    assert_eq!(off_channels(&harness, effect), vec![Channel::Roughness], "a click switches only its own channel off");

    let rough = harness.get_by_role_and_label(Role::Button, "Rough").rect();
    alt_click_at(&mut harness, rough.center());

    let channels = harness.state().session.doc.project.texture_set(harness.state().session.ts()).unwrap().channel_list();
    let off = off_channels(&harness, effect);
    assert!(!off.contains(&Channel::Roughness), "Alt switches the clicked channel on: {off:?}");
    assert!(channels.iter().filter(|channel| **channel != Channel::Roughness).all(|channel| off.contains(channel)), "and every other off: {off:?}");
}

/// The rect of the card part named `name` on the filter card
fn card_part(harness: &Harness<'_, TextureCraftApp>, name: &str) -> egui::Rect {
    let card = filter_card_rect(harness).expect("Properties shows the filter card");
    harness.get_all_by_role_and_label(Role::Button, name).map(|node| node.rect()).find(|part| card.contains(part.center())).unwrap()
}

/// Whether the card part named `name` takes a press
fn part_enabled(harness: &Harness<'_, TextureCraftApp>, name: &str) -> bool {
    let at = card_part(harness, name).center();
    harness.get_all_by_role_and_label(Role::Button, name).find(|node| node.rect().contains(at)).is_some_and(|node| !node.accesskit_node().is_disabled())
}

#[test]
fn restore_defaults_is_live_only_while_the_filter_differs_from_its_defaults() {
    let (mut harness, effect) = app_with("blur", "content", WINDOW_HEIGHT);
    let defaults = filter_of(&harness, effect);
    assert!(!part_enabled(&harness, "Reset"), "inert at the defaults");

    harness.state_mut().run("effect.set", json!({"effect": effect.0, "radius": 40.0}));
    harness.run_steps(3);

    assert_ne!(filter_of(&harness, effect), defaults);
    assert!(part_enabled(&harness, "Reset"), "live once the filter differs");

    let reset = card_part(&harness, "Reset").center();
    click_at(&mut harness, reset);

    assert_eq!(filter_of(&harness, effect), defaults, "the click gives the defaults back");
    assert!(!part_enabled(&harness, "Reset"), "inert again at the defaults");
}
