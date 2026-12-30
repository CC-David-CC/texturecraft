//! The Layers panel's top row: Add effect greys what can't go where the selection is, Add mask adds a mask with its effect, and
//! Bitmap adds nothing until a texture is picked, and never to a layer other than the one that opened it

use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::{Value, json};
use texturecraft_engine::core::{EffectKind, LayerId, Source};
use texturecraft_engine::paint::alphas;
use texturecraft_engine::{StackTarget, execute};
use texturecraft_ui_egui::TextureCraftApp;

use crate::{BAKE_RESOLUTION, SETTLE_FRAMES, STARTUP_FRAMES, TEXTURE_RESOLUTION, click_at, click_widget};

/// Tall enough for the toolbar, the layer rows and their menus at once
const WINDOW_SIZE: egui::Vec2 = egui::vec2(1600.0, 1200.0);

/// The app with a selected fill layer, its content the target
fn app() -> (Harness<'static, TextureCraftApp>, LayerId) {
    let mut session = texturecraft_engine::sample_session(TEXTURE_RESOLUTION, BAKE_RESOLUTION).unwrap();
    let layer = LayerId(execute(&mut session, "layer.add.fill", &Value::Null).unwrap()["layer"].as_u64().unwrap());
    execute(&mut session, "layer.select", &json!({"layer": layer.0})).unwrap();
    let mut harness = Harness::builder()
        .with_size(WINDOW_SIZE)
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    harness.state_mut().ui.prefs.language = "en".into();
    harness.run_steps(STARTUP_FRAMES);
    (harness, layer)
}

/// Opens the toolbar's menu button `menu` and clicks its entry `item`
fn pick(harness: &mut Harness<'_, TextureCraftApp>, menu: &str, item: &str) {
    click_widget(harness, Role::Button, menu);
    click_widget(harness, Role::MenuItem, item);
}

fn mask_kinds(harness: &Harness<'_, TextureCraftApp>, layer: LayerId) -> Vec<EffectKind> {
    let project = &harness.state().session.doc.project;
    project.layer(layer).unwrap().mask.as_ref().map(|mask| mask.effects.iter().map(|effect| effect.kind.clone()).collect()).unwrap_or_default()
}

/// Whether the bitmap picker's popover shows: its alpha tiles exist only inside it
fn bitmap_picker_open(harness: &Harness<'_, TextureCraftApp>, alpha: &str) -> bool {
    harness.query_by_label(alpha).is_some()
}

#[test]
fn add_effect_greys_mask_only_effects_on_the_content_and_adds_them_in_the_mask() {
    let (mut harness, layer) = app();
    let steps = harness.state().session.history_labels().len();
    for item in ["Compare mask", "Color selection", "Generator"] {
        click_widget(&mut harness, Role::Button, "Add effect");
        click_widget(&mut harness, Role::MenuItem, item);

        assert_eq!(harness.state().session.history_labels().len(), steps, "{item} is greyed on the layer content, not sent to the mask");

        harness.key_press(egui::Key::Escape);
        harness.run_steps(SETTLE_FRAMES);
    }

    assert!(harness.state().session.doc.project.layer(layer).unwrap().mask.is_none());

    harness.state_mut().run("mask.add.white", json!({"layer": layer.0}));
    harness.run_steps(SETTLE_FRAMES);
    pick(&mut harness, "Add effect", "Color selection");
    let kinds = mask_kinds(&harness, layer);
    assert!(matches!(kinds.as_slice(), [EffectKind::ColorSelection(_)]), "{kinds:?}");

    let mask = harness.state().session.doc.project.layer(layer).unwrap().mask.as_ref().unwrap();
    let added = mask.effects.iter().find(|effect| matches!(effect.kind, EffectKind::ColorSelection(_))).unwrap().id;

    assert_eq!(harness.state().session.target, StackTarget::Effect(added), "the new colour selection is selected");
}

#[test]
fn add_mask_adds_a_height_combination_and_greys_once_the_layer_has_a_mask() {
    let (mut harness, layer) = app();
    pick(&mut harness, "Add mask", "Height combination");
    let kinds = mask_kinds(&harness, layer);
    assert!(matches!(kinds.as_slice(), [EffectKind::Compare { .. }]), "{kinds:?}");

    let steps = harness.state().session.history_labels().len();
    pick(&mut harness, "Add mask", "White");

    assert_eq!(harness.state().session.history_labels().len(), steps, "a layer with a mask adds to it through Add effect");
}

#[test]
fn bitmap_opens_the_texture_picker_and_adds_the_mask_only_once_one_is_picked() {
    let (mut harness, layer) = app();
    let alpha = alphas::find("round_soft").unwrap();
    pick(&mut harness, "Add mask", "Bitmap");

    assert!(bitmap_picker_open(&harness, &alpha.label), "Bitmap opens the texture picker");
    assert!(harness.state().session.doc.project.layer(layer).unwrap().mask.is_none(), "no mask until a texture is picked");

    harness.key_press(egui::Key::Escape);
    harness.run_steps(SETTLE_FRAMES);

    assert!(!bitmap_picker_open(&harness, &alpha.label), "Escape closes the picker");
    assert!(harness.state().session.doc.project.layer(layer).unwrap().mask.is_none(), "Escape adds nothing");

    pick(&mut harness, "Add mask", "Bitmap");
    // The grid builds only the tiles in view: the search, which has the focus as the picker opens, brings the tile up
    harness.event(egui::Event::Text(alpha.label.to_string()));
    harness.run_steps(SETTLE_FRAMES);
    let tile = harness.get_by_label(&alpha.label).rect();
    click_at(&mut harness, tile.center());
    let kinds = mask_kinds(&harness, layer);
    let name = texturecraft_engine::fill_alpha::resource_name(alpha);
    assert!(matches!(kinds.as_slice(), [EffectKind::Fill { source: Source::Image { name: read, .. }, .. }] if *read == name), "{kinds:?}");
}

/// The Bitmap picker belongs to the layer that opened it: when an agent selects another layer it closes, and a click where its tile was masks neither
#[test]
fn the_bitmap_picker_closes_when_the_selection_moves_and_masks_no_other_layer() {
    let (mut harness, opener) = app();
    let other = LayerId(harness.state_mut().run("layer.add.fill", Value::Null).unwrap()["layer"].as_u64().unwrap());
    harness.state_mut().run("layer.select", json!({"layer": opener.0}));
    harness.run_steps(SETTLE_FRAMES);
    pick(&mut harness, "Add mask", "Bitmap");
    let alpha = alphas::find("round_soft").unwrap();
    let tile = harness.get_by_label(&alpha.label).rect();

    harness.state_mut().run("layer.select", json!({"layer": other.0}));
    harness.run_steps(SETTLE_FRAMES);
    let still_open = bitmap_picker_open(&harness, &alpha.label);
    click_at(&mut harness, tile.center());

    assert!(!still_open, "the picker closes with its layer's selection");
    assert!(mask_kinds(&harness, other).is_empty(), "the pick never masks the newly selected layer");
    assert!(mask_kinds(&harness, opener).is_empty(), "nor the layer that opened it");
}
