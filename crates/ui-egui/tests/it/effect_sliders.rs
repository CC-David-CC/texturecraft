//! A selected generator's slider applies live while it is dragged, as one undo step

use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::json;
use texturecraft_engine::core::{EffectKind, LayerId, WearParameters};
use texturecraft_ui_egui::TextureCraftApp;

/// The sample session with its first generator other than a wear one selected, and that effect's id
fn selected_generator() -> (Harness<'static, TextureCraftApp>, LayerId) {
    let mut session = texturecraft_engine::sample_session(256, 64).unwrap();
    let (layer, effect) = session
        .doc
        .project
        .layers
        .values()
        .find_map(|layer| {
            let mask_effects = layer.mask.iter().flat_map(|mask| mask.effects.iter());
            layer
                .content_effects
                .iter()
                .chain(mask_effects)
                .find(|effect| matches!(&effect.kind, EffectKind::Generator(generator) if WearParameters::defaults(generator.kind).is_none()))
                .map(|effect| (layer.id, effect.id))
        })
        .unwrap();
    texturecraft_engine::execute(&mut session, "layer.select", &json!({"layer": layer.0, "target": effect.0})).unwrap();
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 1400.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|creation_context| TextureCraftApp::new(creation_context, session));
    harness.run_steps(4);
    (harness, effect)
}

/// The track of the slider labelled `label`
fn track(harness: &Harness<'_, TextureCraftApp>, label: &str) -> egui::Rect {
    harness.get_by_role_and_label(Role::Slider, label).rect()
}

/// The point `share` of the way along `track`
fn along(track: egui::Rect, share: f32) -> egui::Pos2 {
    egui::pos2(track.left() + track.width() * share, track.center().y)
}

/// A generator slider applies while it is dragged (the texture follows the pointer), and the whole drag is one undo step
#[test]
fn dragging_a_generator_slider_applies_live_as_one_undo_step() {
    let (mut harness, effect) = selected_generator();
    let level = |harness: &Harness<'_, TextureCraftApp>| match &harness.state().session.doc.project.effect(effect).unwrap().1.kind {
        EffectKind::Generator(generator) => generator.level,
        _ => panic!("a generator"),
    };
    let steps = harness.state().session.history_labels().len();
    let track_rect = track(&harness, "Level");
    let point_at = |share: f32| along(track_rect, share);
    harness.drag_at(point_at(0.05));
    harness.run_steps(2);
    let mut last = 0.0;
    for share in [0.3, 0.8] {
        harness.hover_at(point_at(share));
        harness.run_steps(2);

        assert!(level(&harness) > last && level(&harness) != 0.5, "the level follows the drag before it is released: {last} -> {}", level(&harness));

        last = level(&harness);
    }
    harness.drop_at(point_at(0.8));
    harness.run_steps(3);

    assert_eq!(level(&harness), last);
    assert_eq!(harness.state().session.history_labels().len(), steps + 1, "one undo step for the drag");
}
