//! A mask fill effect's Properties: the Fill section's projection moves on the model and resets, and its Grayscale slot offers only the anchor points its owner can read

use egui::{Event, Modifiers, PointerButton, Pos2, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use texturecraft_engine::core::{EffectKind, LayerId, ProceduralKind, Projection, Source};
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::move_on_model::MoveOnModel;

use crate::{BAKE_RESOLUTION, DRAG_STEP_FRAMES, SETTLE_FRAMES, STARTUP_FRAMES, TEXTURE_RESOLUTION};

/// Tall enough that Properties shows every section of a mask fill without scrolling
const WINDOW_SIZE: egui::Vec2 = egui::vec2(1600.0, 1600.0);

/// Moves of a mouse drag, one per frame
const DRAG_MOVES: usize = 40;

/// How far left a drag moves the projection on the model
const MOVE_DRAG: egui::Vec2 = egui::vec2(-60.0, 0.0);

/// The app with a paint layer whose mask holds one fill effect, that effect selected; the layer's and the effect's ids
fn app_with_mask_fill(projection: &str) -> (Harness<'static, TextureCraftApp>, LayerId, LayerId) {
    let mut session = texturecraft_engine::sample_session(TEXTURE_RESOLUTION, BAKE_RESOLUTION).unwrap();
    let layer = LayerId(texturecraft_engine::execute(&mut session, "layer.add.paint", &json!({})).unwrap()["layer"].as_u64().unwrap());
    let added = texturecraft_engine::execute(&mut session, "effect.add.fill", &json!({"layer": layer.0, "target": "mask", "projection": projection})).unwrap();
    let effect = LayerId(added["effect"].as_u64().unwrap());
    texturecraft_engine::execute(&mut session, "layer.select", &json!({"layer": layer.0, "target": effect.0})).unwrap();
    let mut harness = Harness::builder()
        .with_size(WINDOW_SIZE)
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));

    // The labels below are English; a first run would speak the system's language
    harness.state_mut().ui.prefs.language = "en".into();
    harness.run_steps(STARTUP_FRAMES);
    (harness, layer, effect)
}

fn mask_fill(harness: &Harness<'_, TextureCraftApp>, effect: LayerId) -> (Source, Projection) {
    match &harness.state().session.doc.project.effect(effect).unwrap().1.kind {
        EffectKind::Fill { source, projection, .. } => (source.clone(), projection.clone()),
        other => panic!("not a mask fill: {other:?}"),
    }
}

fn click(harness: &mut Harness<'_, TextureCraftApp>, role: Role, label: &str) {
    harness.get_by_role_and_label(role, label).click();
    harness.run_steps(SETTLE_FRAMES);
}

/// A drag as a mouse sends it: press, hold still a frame, then small moves one per frame until released; `watch` looks at the app after each move.
/// The test window has no system pointer, and the put-back a running Move on model hold asks for (`CursorPosition`) reaches no window here, so the drag acts as a desktop's pointer: while the hold runs it is back at the press point after each frame and reports that as a move in the next frame (X11), the hand's next move read from there (Windows folds the put-back into it); the raw motion goes with every move (a locked pointer reports only that)
fn mouse_drag_watching(harness: &mut Harness<'_, TextureCraftApp>, from: Pos2, to: Pos2, mut watch: impl FnMut(&Harness<'_, TextureCraftApp>)) {
    let button = |pos: Pos2, pressed: bool| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    harness.event(Event::PointerMoved(from));
    harness.run_steps(1);
    harness.event(button(from, true));
    harness.run_steps(DRAG_STEP_FRAMES);
    let (mut pointer, mut hand, mut put_back) = (from, from, false);
    for step in 1..=DRAG_MOVES {
        let next = from.lerp(to, step as f32 / DRAG_MOVES as f32);
        let moved = next - hand;
        hand = next;
        if put_back {
            harness.event(Event::PointerMoved(from));
        }
        pointer += moved;
        harness.event(Event::MouseMoved(moved));
        harness.event(Event::PointerMoved(pointer));
        harness.run_steps(1);
        watch(harness);
        put_back = harness.state().moving_on_model.is_some();
        if put_back {
            pointer = from;
        }
    }
    harness.event(button(pointer, false));
    harness.run_steps(DRAG_STEP_FRAMES);
}

#[test]
fn a_mask_fills_projection_moves_on_the_model_and_resets_with_its_section() {
    let (mut harness, layer, effect) = app_with_mask_fill("uv");

    // A real drag that starts on the held button slides the mask fill's image
    let button = harness.get_by_role_and_label(Role::Button, "Move on model").rect().center();
    let mut held = None;
    mouse_drag_watching(&mut harness, button, button + MOVE_DRAG, |harness| held = held.or(harness.state().moving_on_model.map(|hold| hold.target)));

    assert_eq!(held, Some(MoveOnModel { layer, effect: Some(effect) }));
    assert_eq!(harness.state().moving_on_model, None, "letting go ends it");
    let Projection::Uv { offset, .. } = mask_fill(&harness, effect).1 else { panic!("still UV") };
    assert!(offset[0] != 0.0 && offset[1] == 0.0, "a drag across slides the image across: {offset:?}");

    click(&mut harness, Role::Button, "Reset Fill");

    assert_eq!(mask_fill(&harness, effect).1, Projection::default(), "the Fill section's reset reaches the mask fill");
}

/// A gray pattern picked into a mask fill spans black to white, and the slot's × puts the mask fill back to white
#[test]
fn a_gray_pattern_spans_black_to_white_and_clear_returns_the_mask_fill_to_white() {
    let (mut harness, _, effect) = app_with_mask_fill("uv");

    click(&mut harness, Role::ComboBox, "Grayscale");
    // The picker opens scrolled to the current choice and builds only the tiles in view; its search, which has the
    // focus, brings Clouds up
    harness.event(Event::Text("Clouds".into()));
    harness.run_steps(SETTLE_FRAMES);
    click(&mut harness, Role::ListItem, "Clouds");

    let (Source::Procedural { pattern, low, high, .. }, _) = mask_fill(&harness, effect) else { panic!("a procedural") };
    assert_eq!((pattern.kind, low, high), (ProceduralKind::Clouds, [0.0; 3], [1.0; 3]), "a gray pattern spans black to white");

    click(&mut harness, Role::Button, "Clear");

    assert_eq!(mask_fill(&harness, effect).0, Source::Uniform([1.0; 3]));
}

/// An instance showing its source's mask fill lists only the anchor points below both: one between the source and the instance is refused by the source's mask
#[test]
fn an_inherited_mask_fill_lists_only_anchors_below_its_owner() {
    const BETWEEN: &str = "Edge wear between";
    let mut session = texturecraft_engine::sample_session(TEXTURE_RESOLUTION, BAKE_RESOLUTION).unwrap();
    const BELOW: &str = "Edge wear below";
    let low = texturecraft_engine::execute(&mut session, "layer.add.fill", &json!({})).unwrap()["layer"].clone();
    texturecraft_engine::execute(&mut session, "effect.add.anchor", &json!({"layer": low, "target": "content", "name": BELOW})).unwrap();
    let source = texturecraft_engine::execute(&mut session, "layer.add.paint", &json!({})).unwrap()["layer"].clone();
    let added = texturecraft_engine::execute(&mut session, "effect.add.fill", &json!({"layer": source, "target": "mask"})).unwrap();
    let effect = LayerId(added["effect"].as_u64().unwrap());
    let between = texturecraft_engine::execute(&mut session, "layer.add.fill", &json!({})).unwrap()["layer"].clone();
    let anchor = texturecraft_engine::execute(&mut session, "effect.add.anchor", &json!({"layer": between, "target": "content"})).unwrap()["effect"].clone();
    texturecraft_engine::execute(&mut session, "effect.set", &json!({"effect": anchor, "name": BETWEEN})).unwrap();
    let instance = texturecraft_engine::execute(&mut session, "layer.instance", &json!({"layer": source})).unwrap()["layer"].clone();
    texturecraft_engine::execute(&mut session, "layer.select", &json!({"layer": instance})).unwrap();
    session.target = texturecraft_engine::StackTarget::Effect(effect);
    let mut harness = Harness::builder()
        .with_size(WINDOW_SIZE)
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    harness.state_mut().ui.prefs.language = "en".into();
    harness.run_steps(STARTUP_FRAMES);

    click(&mut harness, Role::ComboBox, "Grayscale");
    click(&mut harness, Role::Tab, "Anchor points");

    let offered: Vec<_> = harness.get_all_by_role(Role::ListItem).filter_map(|row| row.accesskit_node().label()).collect();
    assert!(offered.iter().any(|label| label.contains(BELOW)), "the anchor below the source is offered");
    assert!(!offered.iter().any(|label| label.contains(BETWEEN)), "the anchor above the source is excluded");
}
