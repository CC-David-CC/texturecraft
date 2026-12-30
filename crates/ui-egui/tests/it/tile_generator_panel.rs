//! The pattern panel: a mask fill's Tile Generator settings edit it

use egui::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable, by};
use serde_json::json;
use texturecraft_engine::core::{EffectKind, LayerId, Procedural, Source, TileGenerator};
use texturecraft_engine::{ViewMode, execute};
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::docking::Panel;

/// The sample session with an anchor point on a fill layer, and above it a fill layer whose black mask holds a uniform mask fill, selected
fn harness(render: bool) -> (Harness<'static, TextureCraftApp>, LayerId) {
    let mut session = texturecraft_engine::sample_session(512, 256).unwrap();
    session.active_set = 1;
    session.camera.pitch = 0.5;
    execute(&mut session, "layer.add.fill", &json!({"height": 0.6})).unwrap();
    execute(&mut session, "effect.add.anchor", &json!({"name": "Height"})).unwrap();
    let layer = execute(&mut session, "layer.add.fill", &json!({"color": [0.8, 0.3, 0.1]})).unwrap()["layer"].as_u64().unwrap();
    execute(&mut session, "mask.add.black", &json!({})).unwrap();
    let effect = execute(&mut session, "effect.add.fill", &json!({"value": 1.0})).unwrap()["effect"].as_u64().unwrap();
    session.view = ViewMode::Mask(LayerId(layer));
    session.update();
    let builder = Harness::builder().with_size(egui::vec2(1600.0, 2400.0));
    let builder = if render { builder.wgpu() } else { builder };
    let mut harness =
        builder.with_context_setup(texturecraft_ui_egui::framework::install_headless).build_eframe(|context| TextureCraftApp::new(context, session));
    harness.state_mut().ui.prefs.language = "en".into();
    harness.state_mut().ui.dock.close(Panel::Layers);
    harness.state_mut().ui.dock.close(Panel::TextureSetSettings);
    harness.state_mut().ui.dock.focus(Panel::Properties);
    harness.run_steps(6);
    (harness, LayerId(effect))
}

fn source(harness: &Harness<'_, TextureCraftApp>, effect: LayerId) -> Source {
    match &harness.state().session.doc.project.effect(effect).unwrap().1.kind {
        EffectKind::Fill { source, .. } => source.clone(),
        _ => panic!("expected a mask fill"),
    }
}

fn pattern(harness: &Harness<'_, TextureCraftApp>, effect: LayerId) -> Procedural {
    match source(harness, effect) {
        Source::Procedural { pattern, .. } => pattern,
        other => panic!("expected a pattern, the fill reads {other:?}"),
    }
}

/// Frames for a scroll to bring a control into view (it animates)
const SCROLL_FRAMES: usize = 25;

/// The lowest control labelled `label`: the slot's rows show a pattern's Scale, Contrast and ⟲ above the Tile Generator's own
fn lowest<'h>(harness: &'h Harness<'_, TextureCraftApp>, label: &'h str) -> egui_kittest::Node<'h> {
    harness.get_all_by_label(label).max_by(|a, b| a.rect().top().total_cmp(&b.rect().top())).unwrap()
}

/// Where a slider's track is grabbed, from its left end, and how far it is dragged (points)
const TRACK_GRAB_INSET: f32 = 20.0;
const DRAG_DISTANCE: f32 = 120.0;

/// Drags the slider named `label` to the right
fn drag_slider(harness: &mut Harness<'_, TextureCraftApp>, label: &str) {
    harness.get_by_role_and_label(Role::Slider, label).scroll_to_me();
    harness.run_steps(3);

    let rect = harness.get_by_role_and_label(Role::Slider, label).rect();
    let start = egui::pos2(rect.left() + TRACK_GRAB_INSET, rect.center().y);
    let end = start + egui::vec2(DRAG_DISTANCE, 0.0);
    harness.drag_at(start);
    harness.run_steps(2);
    harness.hover_at(end);
    harness.run_steps(2);
    harness.drop_at(end);
    harness.run_steps(3);
}

/// An anchor in a mask records the mask's gray whatever the channel, so the slot names the anchor and no channel
#[test]
fn the_slot_names_the_anchor_in_a_mask_it_reads() {
    let mut session = texturecraft_engine::sample_session(512, 256).unwrap();
    session.active_set = 1;
    let lower = execute(&mut session, "layer.add.fill", &json!({"name": "Lower"})).unwrap()["layer"].as_u64().unwrap();
    execute(&mut session, "mask.add.white", &json!({})).unwrap();
    let anchor = execute(&mut session, "effect.add.anchor", &json!({"layer": lower, "target": "mask", "name": "Wear"})).unwrap()["effect"].as_u64().unwrap();
    execute(&mut session, "layer.add.fill", &json!({})).unwrap();
    execute(&mut session, "mask.add.black", &json!({})).unwrap();
    execute(&mut session, "effect.add.fill", &json!({"anchor": anchor})).unwrap();
    session.update();
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 2400.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|context| TextureCraftApp::new(context, session));
    harness.state_mut().ui.prefs.language = "en".into();
    harness.state_mut().ui.dock.focus(Panel::Properties);
    harness.run_steps(6);

    // The slot card, not the field label that names it
    let slot = harness.get_by_role_and_label(Role::ComboBox, "Grayscale");
    let shown = slot.accesskit_node().value().or_else(|| slot.accesskit_node().label()).unwrap_or_default();

    assert!(shown.contains("Wear"), "the slot names the anchor: {shown}");
    assert!(!shown.contains("Roughness") && !shown.contains("Height"), "and no channel: {shown}");
}

#[test]
fn an_amount_drag_is_one_undo_step_and_restore_defaults_puts_the_tiles_back() {
    let (mut harness, effect) = harness(false);
    execute(&mut harness.state_mut().session, "effect.set", &json!({"effect": effect.0, "procedural": "Tile Generator"})).unwrap();
    harness.run_steps(3);
    let history = harness.state().session.history_labels().len();

    drag_slider(&mut harness, "X amount");
    let tile = pattern(&harness, effect).tile.unwrap();

    assert!(tile.amount[0] > TileGenerator::default().amount[0], "the drag adds columns: {:?}", tile.amount);
    assert_eq!(harness.state().session.history_labels().len(), history + 1, "one drag is one undo step");

    lowest(&harness, "Restore defaults").scroll_to_me();
    harness.run_steps(SCROLL_FRAMES);
    lowest(&harness, "Restore defaults").click();
    harness.run_steps(3);

    assert_eq!(*pattern(&harness, effect).tile.unwrap(), TileGenerator::default());
}

#[test]
fn typing_tile_contrast_then_clicking_invert_preserves_both_edits() {
    let (mut harness, effect) = harness(false);
    execute(&mut harness.state_mut().session, "effect.set", &json!({"effect": effect.0, "procedural": "Tile Generator"})).unwrap();
    harness.run_steps(3);
    lowest(&harness, "Contrast").scroll_to_me();
    harness.run_steps(12);
    let row = lowest(&harness, "Contrast").rect().center().y;
    let at = harness.get_all(by().role(Role::TextInput)).find(|node| (node.rect().center().y - row).abs() < 4.0).unwrap().rect().center();

    harness.drag_at(at);
    harness.drop_at(at);
    harness.run_steps(2);
    for key in [egui::Key::End, egui::Key::Backspace, egui::Key::Backspace, egui::Key::Backspace, egui::Key::Backspace] {
        harness.key_press(key);
        harness.run_steps(1);
    }
    for character in "0.5".chars() {
        harness.event(egui::Event::Text(character.to_string()));
        harness.run_steps(1);
    }
    harness.get_by_role_and_label(Role::Switch, "Invert").click();
    harness.run_steps(3);

    let edited = pattern(&harness, effect);
    assert_eq!(edited.tile.unwrap().contrast, 0.5);
    assert!(edited.invert);
}
