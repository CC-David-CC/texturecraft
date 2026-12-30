//! The compare mask in Properties: channel, the two sources with the operator between them, the constant, tolerance and hardness rows

use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable};
use serde_json::json;
use texturecraft_engine::core::{Channel, CompareOp, CompareSource, EffectKind, LayerId};
use texturecraft_engine::execute;
use texturecraft_ui_egui::TextureCraftApp;

use crate::{BAKE_RESOLUTION, FRAME_SECONDS, PROPERTIES_WINDOW, REDRAW_FRAMES, SETTLE_FRAMES, STARTUP_FRAMES, TEXTURE_RESOLUTION};

/// A fill over a fill, a compare mask on the top one, selected: (harness, compare effect)
fn compare_harness() -> (Harness<'static, TextureCraftApp>, LayerId) {
    let mut session = texturecraft_engine::sample_session(TEXTURE_RESOLUTION, BAKE_RESOLUTION).unwrap();
    execute(&mut session, "layer.add.fill", &json!({"roughness": 0.2})).unwrap();
    let layer = execute(&mut session, "layer.add.fill", &json!({"roughness": 0.6})).unwrap()["layer"].clone();
    let effect = LayerId(execute(&mut session, "effect.add.compare", &json!({"layer": layer})).unwrap()["effect"].as_u64().unwrap());
    execute(&mut session, "layer.select", &json!({"layer": layer, "target": effect.0})).unwrap();
    let mut harness = Harness::builder()
        .with_size(PROPERTIES_WINDOW)
        .with_step_dt(FRAME_SECONDS)
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    harness.state_mut().ui.prefs.language = "en".into();
    harness.run_steps(STARTUP_FRAMES);
    (harness, effect)
}

/// (left, op, right, channel, constant, tolerance, hardness) of compare mask `effect`
fn compare(harness: &Harness<'_, TextureCraftApp>, effect: LayerId) -> (CompareSource, CompareOp, CompareSource, Channel, f32, f32, f32) {
    match harness.state().session.doc.project.effect(effect).unwrap().1.kind {
        EffectKind::Compare { left, op, right, channel, value, tolerance, hardness } => (left, op, right, channel, value, tolerance, hardness),
        ref other => panic!("a compare mask, found {other:?}"),
    }
}

fn undo_steps(harness: &Harness<'_, TextureCraftApp>) -> usize {
    harness.state().session.history_labels().len()
}

fn has_slider(harness: &Harness<'_, TextureCraftApp>, label: &str) -> bool {
    harness.query_by_role_and_label(Role::Slider, label).is_some()
}

/// Whether `node` sits in the Layers panel's toolbar, whose displayed-channel list is also named Channel
fn in_layer_toolbar(node: &egui_kittest::Node<'_>) -> bool {
    std::iter::successors(node.parent(), |node| node.parent()).any(|node| node.accesskit_node().label().as_deref() == Some("Layer toolbar"))
}

/// Opens the list named `name` in Properties and picks `option`
fn pick_source(harness: &mut Harness<'_, TextureCraftApp>, name: &str, option: &str) {
    {
        let mut lists = harness.query_all_by_role_and_label(Role::ComboBox, name).filter(|node| !in_layer_toolbar(node));
        let list = lists.next().unwrap_or_else(|| panic!("Properties shows the {name} list"));
        assert!(lists.next().is_none(), "one {name} list outside the Layer toolbar");
        list.click();
    }
    harness.run_steps(SETTLE_FRAMES);
    harness.get_by_role_and_label(Role::ListBoxOption, option).click();
    harness.run_steps(REDRAW_FRAMES);
}

/// Picks the operator segment showing `word`
fn pick_operator(harness: &mut Harness<'_, TextureCraftApp>, word: &str) {
    harness.get_by(|node| node.role() == Role::RadioButton && node.label().as_deref() == Some(word)).click();
    harness.run_steps(REDRAW_FRAMES);
}

#[test]
fn the_rows_show_and_edit_the_comparison_one_undo_step_each() {
    let (mut harness, effect) = compare_harness();
    assert_eq!(compare(&harness, effect).0, CompareSource::ThisLayer);
    assert_eq!(compare(&harness, effect).2, CompareSource::LayersBelow);
    assert!(has_slider(&harness, "Hardness") && !has_slider(&harness, "Constant") && !has_slider(&harness, "Tolerance"));

    let steps = undo_steps(&harness);
    pick_source(&mut harness, "Right source", "Constant");

    assert_eq!(compare(&harness, effect).2, CompareSource::Constant, "the right list writes the right source");
    assert!(undo_steps(&harness) > steps, "the pick is an undo step");
    assert!(has_slider(&harness, "Constant"), "a constant side shows its value");

    pick_source(&mut harness, "Left source", "This mask");

    assert_eq!(compare(&harness, effect).0, CompareSource::ThisMask, "the left list writes the left source");
    assert_eq!(compare(&harness, effect).2, CompareSource::Constant, "the right source stays");

    pick_operator(&mut harness, "≈");

    assert_eq!(compare(&harness, effect).1, CompareOp::WithinTolerance);
    assert!(has_slider(&harness, "Tolerance"), "within tolerance shows its tolerance");

    pick_operator(&mut harness, "<");

    assert_eq!(compare(&harness, effect).1, CompareOp::LesserThan);
    assert!(!has_slider(&harness, "Tolerance"), "a strict comparison has no tolerance");

    pick_source(&mut harness, "Channel", "Roughness");

    assert_eq!(compare(&harness, effect).3, Channel::Roughness);
}
