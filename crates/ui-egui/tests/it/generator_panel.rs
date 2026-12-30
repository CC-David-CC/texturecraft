//! The generator panel: restore defaults, the rows each kind and switch shows, image inputs and the enlarged preview

use egui::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use texturecraft_engine::core::{BakedMap, EffectKind, Generator, GeneratorKind, LayerId, SectionParameters, Source, WearParameters};
use texturecraft_engine::{ViewMode, execute};
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::docking::Panel;

/// The sample session with a fill layer whose black mask holds a curvature generator, selected in the properties panel
fn harness() -> (Harness<'static, TextureCraftApp>, LayerId) {
    harness_with(json!({"generator": "curvature"}))
}

/// The sample session with a fill layer whose black mask holds the generator `added` describes, selected in the properties panel
fn harness_with(added: serde_json::Value) -> (Harness<'static, TextureCraftApp>, LayerId) {
    let mut session = texturecraft_engine::sample_session(512, 256).unwrap();
    session.active_set = 1;
    session.camera.pitch = 0.5;
    let layer = execute(&mut session, "layer.add.fill", &json!({"color": [0.8, 0.3, 0.1]})).unwrap()["layer"].as_u64().unwrap();
    execute(&mut session, "mask.add.black", &json!({})).unwrap();
    let effect = execute(&mut session, "effect.add.generator", &added).unwrap()["effect"].as_u64().unwrap();
    session.view = ViewMode::Mask(LayerId(layer));
    session.update();
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 2400.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|context| TextureCraftApp::new(context, session));
    harness.state_mut().ui.dock.close(Panel::Layers);
    harness.state_mut().ui.dock.close(Panel::TextureSetSettings);
    harness.state_mut().ui.dock.focus(Panel::Properties);
    harness.run_steps(6);
    (harness, LayerId(effect))
}

fn generator(harness: &Harness<'_, TextureCraftApp>, effect: LayerId) -> Generator {
    match &harness.state().session.doc.project.effect(effect).unwrap().1.kind {
        EffectKind::Generator(generator) => generator.clone(),
        _ => panic!("expected a generator"),
    }
}

/// Drags slider `label` from near its left end to the right
fn drag_slider(harness: &mut Harness<'_, TextureCraftApp>, label: &str) {
    harness.get_by_role_and_label(Role::Slider, label).scroll_to_me();
    harness.run_steps(3);
    let rect = harness.get_by_role_and_label(Role::Slider, label).rect();
    let start = egui::pos2(rect.left() + 12.0, rect.center().y);

    // End past the midpoint to distinguish the edit from the default
    let end = egui::pos2(rect.left() + rect.width() * 0.75, rect.center().y);
    harness.drag_at(start);
    harness.run_steps(2);
    harness.hover_at(end);
    harness.run_steps(2);
    harness.drop_at(end);
    harness.run_steps(3);
}

/// A press and release at `at`
fn click_at(harness: &mut Harness<'_, TextureCraftApp>, at: egui::Pos2) {
    harness.drag_at(at);
    harness.run_steps(1);
    harness.drop_at(at);
    harness.run_steps(3);
}

/// Clicks the one live control named `label` with `role`
fn click_live(harness: &mut Harness<'_, TextureCraftApp>, role: Role, label: &str) {
    let live = |harness: &Harness<'_, TextureCraftApp>| {
        harness.get_all_by_role_and_label(role, label).find(|node| !node.accesskit_node().is_disabled()).expect("a live control").rect()
    };
    let rect = live(harness);
    harness.hover_at(rect.center());
    harness.run_steps(2);
    let at = live(harness).center();
    click_at(harness, at);
}

/// Whether the panel's Restore defaults is disabled: nothing differs from the kind's defaults
fn nothing_to_restore(harness: &Harness<'_, TextureCraftApp>) -> bool {
    harness.get_by_role_and_label(Role::Button, "Restore defaults").accesskit_node().is_disabled()
}

/// Each kind family's Restore defaults puts the parameters back to its kind's, and leaves its resolution and its image inputs as set
#[test]
fn restore_defaults_puts_the_generator_back_to_its_kind_defaults() {
    const SET_FACTOR: i8 = -2;
    let kinds = [
        // The global block, the earlier ramp and the resolution, with an image input read as a uniform value
        (
            json!({"generator": "curvature"}),
            vec![
                json!({"level": 0.9, "blur": 0.5, "balance": 0.2, "resolutionFactor": SET_FACTOR, "seed": 99}),
                json!({"input": "curvature", "inputValue": 0.3}),
            ],
        ),
        // A light, with its own invert
        (json!({"generator": "direction"}), vec![json!({"lightHorizontal": 10.0, "highlightLevel": 0.7, "invert": true})]),
        // A kind with its own controls: colours, places and count
        (
            json!({"generator": "uvRandomColor", "colorSourceMode": "customGradient", "gradientColors": [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]], "gradientPositions": [0.0, 0.3, 1.0]}),
            vec![json!({"gradientQuantity": 2, "seed": 4})],
        ),
    ];
    for (added, edits) in kinds {
        let (mut harness, effect) = harness_with(added);
        let kind = generator(&harness, effect).kind;
        for edit in edits {
            let mut edit = edit;
            edit["effect"] = json!(effect.0);
            execute(&mut harness.state_mut().session, "effect.set", &edit).unwrap();
        }
        harness.run_steps(3);
        assert!(!nothing_to_restore(&harness), "{kind:?}: edited, it can restore");
        let set = generator(&harness, effect);

        click_live(&mut harness, Role::Button, "Restore defaults");

        let restored = generator(&harness, effect);
        assert_eq!(restored.resolution, set.resolution, "{kind:?}: Resolution has its own section and stays as set");
        assert_eq!(restored.inputs, set.inputs, "{kind:?}: the images stay in their slots");
        assert_eq!(Generator { resolution: set.resolution, inputs: set.inputs.clone(), ..Generator::new(kind) }, restored, "{kind:?}: back to its kind's");
        assert!(nothing_to_restore(&harness), "{kind:?}: nothing left to restore");
    }

    // The input's own reset part reads the mesh map again
    let (mut harness, effect) = harness();
    execute(&mut harness.state_mut().session, "effect.set", &json!({"effect": effect.0, "input": "curvature", "inputValue": 0.3})).unwrap();
    harness.run_steps(3);
    assert!(matches!(generator(&harness, effect).inputs.get(&BakedMap::Curvature), Some(Source::Uniform(_))));
    harness.get_by_role_and_label(Role::Button, "Image inputs").click();
    harness.run_steps(3);
    click_live(&mut harness, Role::Button, "Reset");
    assert!(generator(&harness, effect).inputs.is_empty(), "the slot's reset reads the mesh map again");
}

#[test]
fn a_wear_control_moves_an_earlier_wear_generator_onto_the_wear_controls() {
    let (mut harness, effect) = harness_with(json!({"generator": "edgeWear", "level": 0.4}));
    assert_eq!(generator(&harness, effect).wear, None, "level keeps it on the earlier model");

    drag_slider(&mut harness, "Wear Coverage");

    let wear = generator(&harness, effect).wear.expect("on the wear controls now");
    let defaults = WearParameters::defaults(GeneratorKind::EdgeWear).unwrap();
    assert_ne!(wear.level, defaults.level, "the drag set the level");
    assert_eq!(WearParameters { level: defaults.level, ..wear }, defaults, "the other controls start at their defaults");
}

#[test]
fn restore_defaults_keeps_a_wear_generator_on_its_wear_controls() {
    let (mut harness, effect) = harness_with(json!({"generator": "dirt", "grungeAmount": 0.9, "seed": 3}));
    click_live(&mut harness, Role::Button, "Restore defaults");
    assert_eq!(generator(&harness, effect), Generator::new(GeneratorKind::Dirt));
}

/// The slot card that shows `value`: an image input's card, by its value or its detail line
fn slot_reading<'a>(harness: &'a Harness<'_, TextureCraftApp>, value: &str) -> egui_kittest::Node<'a> {
    harness
        .get_all_by_role(Role::ComboBox)
        .find(|node| node.value().as_deref() == Some(value) || node.accesskit_node().description().as_deref() == Some(value))
        .expect("a slot reading it")
}

/// How many nodes carry `label`
fn count(harness: &Harness<'_, TextureCraftApp>, label: &str) -> usize {
    harness.query_all_by_label(label).count()
}

#[test]
fn each_kind_shows_its_section_rows_and_no_earlier_ones() {
    let rows = [
        ("curvature", &["Sharp", "Huge", "Brightness", "Global Contrast"][..], &["Balance", "Blending Mode", "Level"][..]),
        ("ambientOcclusion", &["Blur", "Balance", "Global Contrast"][..], &["Brightness", "Blending Mode", "Level"][..]),
        ("position", &["Balance", "Brightness", "Right to Left", "Front to Back"][..], &["Blur", "Level", "Sharp"][..]),
        ("worldSpaceNormals", &["Blur", "Balance", "Brightness", "Top To Bottom"][..], &["Level", "Softness"][..]),
        (
            "direction",
            &["Horizontal Angle", "Vertical Angle", "Highlight Glossiness", "Highlight Level", "Light Attenuation"][..],
            &["Global Blur", "Level"][..],
        ),
    ];
    for (kind, shown, hidden) in rows {
        let (harness, _) = harness_with(json!({"generator": kind}));
        for label in shown {
            assert!(count(&harness, label) > 0, "{kind} shows {label}");
        }
        for label in hidden {
            assert_eq!(count(&harness, label), 0, "{kind} hides {label}");
        }
    }

    let (harness, _) = harness_with(json!({"generator": "worldSpaceNormals"}));
    let adding = harness
        .get_all_by_role_and_label(Role::ComboBox, "Blending Mode")
        .filter(|select| select.accesskit_node().value().as_deref() == Some("Linear Dodge (Add)"))
        .count();
    assert_eq!(adding, 3, "a blending mode per axis");
    let (harness, _) = harness_with(json!({"generator": "position", "level": 0.4}));
    assert!(count(&harness, "Level") > 0 && count(&harness, "Balance") > 0, "the earlier model keeps its level beside the section at its defaults");
}

#[test]
fn a_section_control_moves_an_earlier_generator_onto_the_section_controls() {
    let (mut harness, effect) = harness_with(json!({"generator": "position", "level": 0.4}));
    assert_eq!(generator(&harness, effect).section, None);

    drag_slider(&mut harness, "Balance");

    let section = generator(&harness, effect).section.expect("on the section controls now");
    let defaults = SectionParameters::defaults(GeneratorKind::Position).unwrap();
    assert_ne!(section.balance, defaults.balance, "the drag set the balance");
    assert_eq!(SectionParameters { balance: defaults.balance, ..section }, defaults, "the other controls start at their defaults");
    assert_eq!(count(&harness, "Level"), 0, "the earlier rows are gone");
}

/// Turns the live toggle named `label`: the node that has an on or off state, not a caption of the same name
fn toggle(harness: &mut Harness<'_, TextureCraftApp>, label: &str) {
    let live = |harness: &Harness<'_, TextureCraftApp>| {
        let node = harness
            .query_all_by_label(label)
            .find(|node| node.accesskit_node().toggled().is_some() && !node.accesskit_node().is_disabled())
            .expect("a live toggle");
        // A section gated by a switch holds the gate's state; its switch ("Enable") flips it, while its title folds it
        node.query_by_role_and_label(Role::Switch, "Enable").map_or_else(|| node.rect(), |switch| switch.rect())
    };
    let rect = live(harness);
    harness.hover_at(rect.center());
    harness.run_steps(2);
    let at = live(harness).center();
    click_at(harness, at);
}

/// Picks the segment named `label`
fn pick_segment(harness: &mut Harness<'_, TextureCraftApp>, label: &str) {
    let at = harness.get_by_role_and_label(Role::RadioButton, label).rect().center();
    click_at(harness, at);
}

/// How many colour stops the gradient editor shows: each is named "Color stop i of n"
fn color_stops(harness: &Harness<'_, TextureCraftApp>) -> usize {
    harness
        .query_all(egui_kittest::kittest::by().predicate(|node| {
            node.label()
                .and_then(|label| label.strip_prefix("Color stop ").map(str::to_owned))
                .is_some_and(|rest| rest.split_once(" of ").is_some_and(|(i, n)| i.parse::<usize>().is_ok() && n.parse::<usize>().is_ok()))
        }))
        .count()
}

/// The rows a switch adds show once it is turned, the ones it takes away go, and rows of another kind or setting stay out
/// A switch row: the generator, its switch, the rows that appear, are shown after, go, and are absent after
type SwitchRow = (serde_json::Value, &'static str, &'static [&'static str], &'static [&'static str], &'static [&'static str], &'static [&'static str]);

#[test]
fn rows_follow_their_switches() {
    // (generator, switch, rows that appear, rows shown after, rows that go, rows absent after)
    let rows: [SwitchRow; 3] = [
        // Ambient Occlusion's micro details have no curvature
        (
            json!({"generator": "ambientOcclusion"}),
            "Use Micro Details",
            &["AO Radius", "AO Depth"],
            &["Micro Height", "Micro Normal"],
            &[],
            &["Curvature Type"],
        ),
        // The texture's rows and its slot; Triplanar Contrast waits for Triplanar
        (json!({"generator": "position"}), "Use Texture", &["Texture Opacity", "Texture"], &["Triplanar", "Scale"], &[], &["Triplanar Contrast"]),
        // Random checker colours have no colour to pick; the borders keep theirs
        (json!({"generator": "uvChecker"}), "Random", &[], &["UV Borders Color"], &["Checker Color"], &[]),
    ];
    for (added, flip, appear, shown, gone, absent) in rows {
        let (mut harness, _) = harness_with(added.clone());
        for label in appear {
            assert_eq!(count(&harness, label), 0, "{added}: {label} waits for its switch");
        }
        for label in gone {
            assert!(count(&harness, label) > 0, "{added}: {label} shows before the switch");
        }

        toggle(&mut harness, flip);

        for label in appear.iter().chain(shown) {
            assert!(count(&harness, label) > 0, "{added}: {label} shows once switched");
        }
        for label in gone.iter().chain(absent) {
            assert_eq!(count(&harness, label), 0, "{added}: {label} stays out");
        }
    }

    // A custom gradient shows its colour stops, at least the two a gradient has
    let (mut harness, _) = harness_with(json!({"generator": "uvRandomColor"}));
    assert_eq!(color_stops(&harness), 0, "the stops wait for Custom Gradient");
    pick_segment(&mut harness, "Custom Gradient");
    assert!(color_stops(&harness) >= 2, "a custom gradient shows its stops");

    let (harness, _) = harness_with(json!({"generator": "dirt"}));
    assert_eq!(count(&harness, "Use Texture"), 0, "wear generators have no texture");
}

/// An instance showing its source's generator offers its Micro Height only the anchor points below both: one between the source and the instance is refused by the source's mask
#[test]
fn an_inherited_generators_micro_height_lists_only_anchors_below_its_owner() {
    const BELOW: &str = "Height below";
    const BETWEEN: &str = "Height between";
    let mut session = texturecraft_engine::sample_session(512, 256).unwrap();
    session.active_set = 1;
    let low = execute(&mut session, "layer.add.fill", &json!({})).unwrap()["layer"].clone();
    execute(&mut session, "effect.add.anchor", &json!({"layer": low, "target": "content", "name": BELOW})).unwrap();
    let source = execute(&mut session, "layer.add.fill", &json!({"color": [0.8, 0.3, 0.1]})).unwrap()["layer"].clone();
    execute(&mut session, "mask.add.black", &json!({"layer": source})).unwrap();
    let added = execute(&mut session, "effect.add.generator", &json!({"layer": source, "generator": "dirt", "microHeight": true})).unwrap();
    let effect = LayerId(added["effect"].as_u64().unwrap());
    let between = execute(&mut session, "layer.add.fill", &json!({})).unwrap()["layer"].clone();
    execute(&mut session, "effect.add.anchor", &json!({"layer": between, "target": "content", "name": BETWEEN})).unwrap();
    let instance = execute(&mut session, "layer.instance", &json!({"layer": source})).unwrap()["layer"].clone();
    execute(&mut session, "layer.select", &json!({"layer": instance})).unwrap();
    session.target = texturecraft_engine::StackTarget::Effect(effect);
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 2400.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|context| TextureCraftApp::new(context, session));
    harness.state_mut().ui.dock.close(Panel::Layers);
    harness.state_mut().ui.dock.focus(Panel::Properties);
    harness.run_steps(6);

    harness.get_by_role_and_label(Role::Button, "Micro Details").scroll_to_me();
    harness.run_steps(3);
    harness.get_by_role_and_label(Role::Button, "Micro Details").click();
    harness.run_steps(3);

    // The Micro Height slot card opens its picker; its Anchor points tab lists what the slot may read
    slot_reading(&harness, "Empty").scroll_to_me();
    harness.run_steps(3);
    slot_reading(&harness, "Empty").click();
    harness.run_steps(3);
    harness.get_by_role_and_label(Role::Tab, "Anchor points").click();
    harness.run_steps(3);

    let offered: Vec<_> = harness.get_all_by_role(Role::ListItem).filter_map(|row| row.accesskit_node().label()).collect();
    assert!(offered.iter().any(|label| label.contains(BELOW)), "the anchor below the source is offered: {offered:?}");
    assert!(!offered.iter().any(|label| label.contains(BETWEEN)), "the anchor above the source is excluded: {offered:?}");
}

/// Whether control `label` with `role` shows on
fn is_on(harness: &Harness<'_, TextureCraftApp>, role: Role, label: &str) -> bool {
    harness.get_by_role_and_label(role, label).accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
}

#[test]
fn a_point_pick_waits_for_the_view_until_escape() {
    let (mut harness, effect) = harness_with(json!({"generator": "3dLinearGradient"}));
    let (start, end) = ("Pick 3D Position Start on the mesh", "Pick 3D Position End on the mesh");
    assert!(!is_on(&harness, Role::Button, start) && !is_on(&harness, Role::Button, end));

    click_live(&mut harness, Role::Button, end);
    assert!(is_on(&harness, Role::Button, end), "armed: the next click in the view sets the end");
    assert!(!is_on(&harness, Role::Button, start), "only the point picked waits");
    assert!(harness.state().generator_point_pick_armed(), "the pick is the app's");

    click_live(&mut harness, Role::Button, start);
    assert!(is_on(&harness, Role::Button, start) && !is_on(&harness, Role::Button, end), "arming the start hands the wait over");

    harness.key_press(egui::Key::Escape);
    harness.run_steps(3);
    assert!(!is_on(&harness, Role::Button, start), "Esc cancels the pick");
    assert!(!harness.state().generator_point_pick_armed(), "Esc drops the app's pick");

    // Selecting something else drops the pick: coming back finds it disarmed
    click_live(&mut harness, Role::Button, end);
    let layer = harness.state().session.doc.project.effect(effect).unwrap().0;

    execute(&mut harness.state_mut().session, "layer.select", &json!({"layer": layer.0, "target": "content"})).unwrap();
    harness.run_steps(3);

    execute(&mut harness.state_mut().session, "layer.select", &json!({"layer": layer.0, "target": effect.0})).unwrap();
    harness.run_steps(3);

    assert!(!is_on(&harness, Role::Button, end), "a pick left behind is dropped");

    // Swapping to a kind without points cancels the pending pick
    click_live(&mut harness, Role::Button, end);
    for kind in ["position", "3dLinearGradient"] {
        execute(&mut harness.state_mut().session, "effect.set", &json!({"effect": effect.0, "generator": kind})).unwrap();
        harness.run_steps(3);
    }
    assert!(!is_on(&harness, Role::Button, end), "a pick on a swapped kind is dropped");

    let (mut next, same_effect) = harness_with(json!({"generator": "3dLinearGradient"}));
    assert_eq!(effect, same_effect);
    click_live(&mut harness, Role::Button, end);
    assert!(is_on(&harness, Role::Button, end));

    std::mem::swap(&mut harness.state_mut().session, &mut next.state_mut().session);
    harness.run_steps(3);

    assert!(!is_on(&harness, Role::Button, end), "a point pick belongs to its document");
}

/// The preview opens enlarged in a window of its own from its button, closes on a second click, and closes with its generator
#[test]
fn the_preview_opens_enlarged_in_its_own_window() {
    let (mut harness, effect) = harness_with(json!({"generator": "edgeWear"}));
    // `GeneratorPreview` is crate-private (pp.A19), so the window is read through its picture
    let pictures = |harness: &Harness<'_, TextureCraftApp>| harness.query_all_by_role_and_label(Role::Image, "Preview").count();
    let closed = pictures(&harness);

    click_live(&mut harness, Role::Button, "Enlarge preview");
    assert!(pictures(&harness) > closed, "a click on the preview opens it enlarged");

    click_live(&mut harness, Role::Button, "Enlarge preview");
    assert_eq!(pictures(&harness), closed, "a second click closes it");

    click_live(&mut harness, Role::Button, "Enlarge preview");
    assert!(pictures(&harness) > closed);
    execute(&mut harness.state_mut().session, "effect.remove", &json!({"effect": effect.0})).unwrap();
    harness.run_steps(3);
    assert_eq!(pictures(&harness), closed, "it closes with its generator");
}
