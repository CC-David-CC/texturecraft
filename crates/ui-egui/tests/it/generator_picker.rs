//! The generator slot in Properties swaps a generator's kind through its picker

use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::{Value, json};
use texturecraft_engine::core::{EffectKind, GeneratorKind, LayerId};
use texturecraft_engine::{StackTarget, execute};
use texturecraft_ui_egui::TextureCraftApp;

/// The app with a Dirt generator in a fill layer's black mask, selected so Properties shows its slot
fn app_with_dirt() -> (Harness<'static, TextureCraftApp>, LayerId) {
    let mut session = texturecraft_engine::sample_session(256, 64).unwrap();
    let layer = execute(&mut session, "layer.add.fill", &Value::Null).unwrap();
    execute(&mut session, "mask.add.black", &Value::Null).unwrap();
    let effect = execute(&mut session, "effect.add.generator", &json!({"generator": "Dirt"})).unwrap();
    let effect = LayerId(effect["effect"].as_u64().unwrap());
    execute(&mut session, "layer.select", &json!({"layer": layer["layer"]})).unwrap();
    session.target = StackTarget::Effect(effect);

    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 1400.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    harness.run_steps(4);
    (harness, effect)
}

/// The kind of generator effect `effect` now
fn kind(harness: &Harness<'_, TextureCraftApp>, effect: LayerId) -> Option<GeneratorKind> {
    match &harness.state().session.doc.project.effect(effect).unwrap().1.kind {
        EffectKind::Generator(generator) => Some(generator.kind),
        _ => None,
    }
}

/// Clicks the Dirt slot card, which opens its picker
fn open_picker(harness: &mut Harness<'_, TextureCraftApp>) {
    let options = |harness: &Harness<'_, TextureCraftApp>| harness.query_all_by_role(Role::ListItem).count();
    let closed = options(harness);
    harness.get_by_role_and_label(Role::ComboBox, "Dirt").click();
    harness.run_steps(3);
    assert!(options(harness) > closed, "clicking the slot card opens the picker's tiles");
}

#[test]
fn a_former_generator_name_finds_the_reworded_picker_option() {
    let (mut harness, effect) = app_with_dirt();
    open_picker(&mut harness);
    harness.event(egui::Event::Text("fiber glass edge wear".into()));
    harness.run_steps(3);

    crate::shelf_tile(&harness, "Exposed Glass Fibers").click();
    harness.run_steps(3);

    assert_eq!(kind(&harness, effect), Some(GeneratorKind::FiberGlassEdgeWear));
    assert!(harness.query_all_by_role_and_label(Role::ComboBox, "Exposed Glass Fibers").next().is_some());
}

#[test]
fn the_picker_leaves_thin_areas_out() {
    let (mut harness, _) = app_with_dirt();
    open_picker(&mut harness);

    // Search each kind because the grid exposes only visible tiles
    for kind in GeneratorKind::ALL {
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        harness.event(egui::Event::Text(kind.label().into()));
        harness.run_steps(3);
        let offered = crate::query_shelf_tile(&harness, kind.label()).is_some();
        assert_eq!(offered, kind.in_picker(), "{kind:?}");
    }
}

/// The accessible name can be complete even when the painted second line ends in an ellipsis.
#[test]
fn long_generator_names_fit_their_tiles() {
    fn reads(shape: &egui::Shape, name: &str) -> bool {
        match shape {
            egui::Shape::Text(run) => run.galley.text() == name && !run.galley.elided,
            egui::Shape::Vec(children) => children.iter().any(|child| reads(child, name)),
            egui::Shape::PaintChunk(children) => children.iter().any(|child| reads(&child.shape, name)),
            _ => false,
        }
    }

    let (mut harness, _) = app_with_dirt();
    open_picker(&mut harness);

    for name in ["Grayscale Conversion", "UV Border Distance", "Exposed Glass Fibers"] {
        let tile = crate::shelf_tile(&harness, name);
        assert!(harness.output().shapes.iter().any(|shape| reads(&shape.shape, name)), "{name} should be readable in {:?}", tile.rect());
    }

    // Search also brings the long name in the lower rows into view
    let name = "World Space Normals";
    harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    harness.event(egui::Event::Text(name.into()));
    harness.run_steps(3);

    let tile = crate::shelf_tile(&harness, name);
    assert!(harness.output().shapes.iter().any(|shape| reads(&shape.shape, name)), "{name} should be readable in {:?}", tile.rect());
}
