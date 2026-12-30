//! The levels effect in Properties: Reset, Auto and Invert edit the effect, the editor writes only what changed, a content levels picks its channel, and its colour views edit the red, green and blue curves apart from the combined one

use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::{Value, json};
use texturecraft_engine::core::{Channel, EffectKind, LayerId, Levels, LevelsCurve};
use texturecraft_engine::{HistogramRequest, PanelHistogram, Session, execute};
use texturecraft_ui_egui::TextureCraftApp;

use crate::{BAKE_RESOLUTION, FRAME_SECONDS, PROPERTIES_WINDOW, REDRAW_FRAMES, SETTLE_FRAMES, STARTUP_FRAMES, TEXTURE_RESOLUTION};

/// Auto's minimum share of the sampled texels (levels_properties.rs)
const AUTO_MIN_SHARE: f64 = 0.001;

/// A clouds mask under a levels effect added by `command` with `params`, selected, and its id
fn levels_harness(command: &str, params: Value) -> (Harness<'static, TextureCraftApp>, LayerId) {
    let mut session = texturecraft_engine::sample_session(TEXTURE_RESOLUTION, BAKE_RESOLUTION).unwrap();
    for (id, params) in [
        ("layer.add.fill", json!({"color": [0.8, 0.3, 0.1]})),
        ("mask.add.black", Value::Null),
        ("effect.add.fill", json!({"target": "mask", "procedural": "clouds"})),
        (command, params),
    ] {
        execute(&mut session, id, &params).unwrap();
    }
    let effect = levels_effect(&session);
    open(session, effect)
}

fn open(mut session: Session, effect: LayerId) -> (Harness<'static, TextureCraftApp>, LayerId) {
    let (layer, _) = session.doc.project.effect(effect).unwrap();
    execute(&mut session, "layer.select", &json!({"layer": layer.0, "target": effect.0})).unwrap();

    // Frames of a 60 Hz screen: kittest's default quarter second spreads a double-click past egui's delay
    let mut harness = Harness::builder()
        .with_size(PROPERTIES_WINDOW)
        .with_step_dt(FRAME_SECONDS)
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    harness.run_steps(STARTUP_FRAMES);
    (harness, effect)
}

/// The newest levels effect in the project
fn levels_effect(session: &Session) -> LayerId {
    let layers = session.doc.project.layers.values();
    let effects = layers.flat_map(|layer| layer.content_effects.iter().chain(layer.mask.iter().flat_map(|mask| mask.effects.iter())));
    effects.filter(|effect| matches!(effect.kind, EffectKind::Levels(_))).map(|effect| effect.id).max_by_key(|id| id.0).unwrap()
}

fn levels(harness: &Harness<'_, TextureCraftApp>, effect: LayerId) -> Levels {
    match &harness.state().session.doc.project.effect(effect).unwrap().1.kind {
        EffectKind::Levels(levels) => *levels,
        other => panic!("a levels effect, found {other:?}"),
    }
}

fn undo_steps(harness: &Harness<'_, TextureCraftApp>) -> usize {
    harness.state().session.history_labels().len()
}

/// The button labelled `label` (an effect in the stack can share its name)
fn button<'a>(harness: &'a Harness<'_, TextureCraftApp>, label: &'a str) -> egui_kittest::Node<'a> {
    harness.get_by_role_and_label(Role::Button, label)
}

fn set_levels(harness: &mut Harness<'_, TextureCraftApp>, effect: LayerId, mut params: Value) {
    params["effect"] = json!(effect.0);
    execute(&mut harness.state_mut().session, "effect.set", &params).unwrap();
    harness.run_steps(3);
}

#[test]
fn the_action_row_is_one_undo_step_each_and_never_adds_an_empty_one() {
    let (mut harness, effect) = levels_harness("effect.add.levels", json!({"target": "mask"}));
    assert!(button(&harness, "Reset").accesskit_node().is_disabled(), "nothing to reset at the defaults");

    set_levels(&mut harness, effect, json!({"inLow": 0.1, "inHigh": 0.9, "gamma": 2.0, "outLow": 0.2, "outHigh": 0.7}));

    let steps = undo_steps(&harness);
    button(&harness, "Invert").click();
    harness.run_steps(3);

    assert_eq!(levels(&harness, effect), Levels { in_low: 0.1, in_high: 0.9, gamma: 2.0, out_low: 0.7, out_high: 0.2, ..Levels::default() });
    assert_eq!(undo_steps(&harness), steps + 1, "Invert is one undo step");

    button(&harness, "Reset").click();
    harness.run_steps(3);

    assert_eq!(levels(&harness, effect), Levels::default());
    assert_eq!(undo_steps(&harness), steps + 2, "Reset is one undo step");
    assert!(button(&harness, "Reset").accesskit_node().is_disabled(), "nothing left to reset");

    // Output ends on one value: Invert has nothing to swap
    set_levels(&mut harness, effect, json!({"outLow": 0.5, "outHigh": 0.5}));
    let steps = undo_steps(&harness);
    button(&harness, "Invert").click();
    harness.run_steps(3);

    assert_eq!(undo_steps(&harness), steps, "an Invert that changes nothing adds no undo step");
}

/// The UI histogram samples an overview. The full-resolution histogram command has a different contract.
fn sampled_mask_range(session: &Session, effect: LayerId) -> (f32, f32) {
    let request = HistogramRequest::Levels(effect, Channel::BaseColor);
    let (_, snapshot) = request.snapshot(session).unwrap();
    let Some(PanelHistogram::Levels(histogram)) = request.count(&snapshot, None, &Default::default()).unwrap() else { panic!("expected mask counts") };
    let counts = histogram.all;
    let total: u32 = counts.iter().sum();
    let holds = |count: &u32| f64::from(*count) > f64::from(total) * AUTO_MIN_SHARE;
    (counts.iter().position(holds).unwrap() as f32 / counts.len() as f32, (counts.iter().rposition(holds).unwrap() + 1) as f32 / counts.len() as f32)
}

/// Click once and observe the first edit, including when a worker still has to publish the counts.
fn apply_auto(harness: &mut Harness<'_, TextureCraftApp>, effect: LayerId) -> Levels {
    let before = levels(harness, effect);
    button(harness, "Auto").click();
    wait_for_levels_edit(harness, effect, before)
}

fn wait_for_levels_edit(harness: &mut Harness<'_, TextureCraftApp>, effect: LayerId, before: Levels) -> Levels {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        harness.run_steps(1);
        let edited = levels(harness, effect);
        if edited != before {
            return edited;
        }

        assert!(std::time::Instant::now() < deadline, "Auto did not apply the sampled histogram");
        std::thread::yield_now();
    }
}

#[test]
fn auto_fits_the_input_range_to_the_histogram() {
    let (mut harness, effect) = levels_harness("effect.add.levels", json!({"target": "mask", "gamma": 1.5}));
    let (low, high) = sampled_mask_range(&harness.state().session, effect);

    assert!(low > 0.0 || high < 1.0, "the clouds don't fill the whole range: {low}..{high}");

    let edited = apply_auto(&mut harness, effect);

    assert_eq!((edited.in_low, edited.in_high), (low, high));
    assert_eq!(edited.gamma, 1.5, "Auto leaves gamma");

    let steps = undo_steps(&harness);
    button(&harness, "Auto").click();
    harness.run_steps(3);

    assert_eq!(undo_steps(&harness), steps, "Auto again changes nothing, so it adds no undo step");
}

/// A double click at `at`
fn double_click(harness: &mut Harness<'_, TextureCraftApp>, at: egui::Pos2) {
    crate::double_click_at(harness, at);
}

/// The open gamma field: a number field, named by its label
fn gamma_field<'a>(harness: &'a Harness<'_, TextureCraftApp>) -> Option<egui_kittest::Node<'a>> {
    harness.query_by_role_and_label(Role::SpinButton, "Gamma")
}

#[test]
fn opening_exact_entry_does_not_round_the_saved_value() {
    let (mut harness, effect) = levels_harness("effect.add.levels", json!({"target": "mask", "gamma": 1.23456}));
    let steps = undo_steps(&harness);

    // A double click on the gamma thumb opens the fields with the focus in its own
    let at = harness.get_by_role_and_label(Role::Slider, "Input Levels, Gamma").rect().center();
    double_click(&mut harness, at);
    assert!(gamma_field(&harness).is_some_and(|field| field.is_focused()), "the double click opened the fields, the focus in gamma's");

    harness.key_press(egui::Key::Enter);
    harness.run_steps(3);

    assert_eq!(levels(&harness, effect).gamma, 1.23456);
    assert_eq!(undo_steps(&harness), steps);
}

#[test]
fn replacing_effects_discards_the_old_histogram() {
    let (mut harness, old) = levels_harness("effect.add.levels", json!({"target": "mask"}));
    let old_range = apply_auto(&mut harness, old);

    let session = &mut harness.state_mut().session;
    execute(session, "effect.remove", &json!({"effect": old.0})).unwrap();
    execute(session, "effect.add.fill", &json!({"target": "mask", "value": 0.875})).unwrap();
    let added = execute(session, "effect.add.levels", &json!({"target": "mask"})).unwrap();
    let replacement = LayerId(added["effect"].as_u64().unwrap());
    let expected = sampled_mask_range(session, replacement);

    assert_ne!((old_range.in_low, old_range.in_high), expected, "the replacement reads a constant instead of clouds");
    harness.run_steps(1);

    let edited = apply_auto(&mut harness, replacement);

    assert_eq!((edited.in_low, edited.in_high), expected, "Auto applied the previous effect's histogram");
}

/// The Affects list: the select its row names "Affects", not the Layers channel list
fn affects_list<'a>(harness: &'a Harness<'_, TextureCraftApp>) -> Option<egui_kittest::Node<'a>> {
    harness.query_by_role_and_label(Role::ComboBox, "Affects")
}

/// The segment of the histogram view switch showing `word`
fn display_segment<'a>(harness: &'a Harness<'_, TextureCraftApp>, word: &'a str) -> Option<egui_kittest::Node<'a>> {
    harness.query_by(|node| node.role() == Role::RadioButton && node.label().as_deref() == Some(word))
}

/// A fill layer with a content levels, selected
fn content_levels_harness() -> (Harness<'static, TextureCraftApp>, LayerId) {
    let mut session = texturecraft_engine::sample_session(TEXTURE_RESOLUTION, BAKE_RESOLUTION).unwrap();
    execute(&mut session, "layer.add.fill", &json!({"color": [0.8, 0.3, 0.1]})).unwrap();
    execute(&mut session, "effect.add.levels", &json!({"target": "content"})).unwrap();
    let effect = levels_effect(&session);
    open(session, effect)
}

#[test]
fn a_content_levels_picks_the_channel_it_affects() {
    let (mut harness, effect) = content_levels_harness();
    assert_eq!(levels(&harness, effect).affects, Some(Channel::BaseColor));
    assert!(harness.query_by_label("Blending").is_none(), "levels have no blending");

    for view in ["Colors", "RGB", "R", "G", "B", "Lum"] {
        assert!(display_segment(&harness, view).is_some(), "{view} on the display switch");
    }

    // Selecting a component leaves the image and undo history alone
    let steps = undo_steps(&harness);
    display_segment(&harness, "R").unwrap().click();
    harness.run_steps(SETTLE_FRAMES);

    assert_eq!(undo_steps(&harness), steps, "a display pick adds no undo step");

    affects_list(&harness).unwrap().click();
    harness.run_steps(SETTLE_FRAMES);

    assert!(
        harness.query_by(|node| node.role() == Role::ListBoxOption && node.label().as_deref() == Some("Normal")).is_none(),
        "levels pass normal maps through"
    );

    harness.get_by(|node| node.role() == Role::ListBoxOption && node.label().as_deref() == Some("Roughness")).click();
    harness.run_steps(REDRAW_FRAMES);

    assert_eq!(levels(&harness, effect).affects, Some(Channel::Roughness));
    assert_eq!(undo_steps(&harness), steps + 1, "a channel pick is one undo step");
    assert!(display_segment(&harness, "Colors").is_none(), "one value: no display choice");
}

/// The centre of the thumb of the editor's slider named `label`
fn handle(harness: &Harness<'_, TextureCraftApp>, label: &str) -> egui::Pos2 {
    harness.get_by_role_and_label(Role::Slider, label).rect().center()
}

/// Presses at `from`, moves in a few steps to `to` (one frame each, like a hand) and releases
fn drag(harness: &mut Harness<'_, TextureCraftApp>, from: egui::Pos2, to: egui::Pos2) {
    harness.drag_at(from);
    harness.run_steps(2);
    for step in 1..=4 {
        harness.hover_at(from + (to - from) * (step as f32 / 4.0));
        harness.run_steps(1);
    }
    harness.drop_at(to);
    harness.run_steps(3);
}

#[test]
fn rgb_levels_actions_follow_the_selected_curve() {
    let (mut harness, effect) = content_levels_harness();
    set_levels(&mut harness, effect, json!({"gamma": 1.5, "rgb": {"blue": {"outLow": 0.25}}}));
    let before = levels(&harness, effect);

    display_segment(&harness, "R").unwrap().click();
    harness.run_steps(SETTLE_FRAMES);
    let input = handle(&harness, "Input Levels, Input black");
    drag(&mut harness, input, input + egui::vec2(25.0, 0.0));

    let edited = levels(&harness, effect);
    assert!(edited.rgb[0].in_low > 0.0);
    assert_eq!(&edited.rgb[1..], &before.rgb[1..]);
    assert_eq!(edited.combined(), before.combined());
    assert!(harness.query_by_role_and_label(Role::RadioButton, "R, modified").is_some(), "the marker has a distinct accessible name");
    assert!(harness.query_by_role_and_label(Role::RadioButton, "G").is_some(), "green has no marker");

    let after_auto = apply_auto(&mut harness, effect);
    assert!(after_auto.rgb[0].in_high - after_auto.rgb[0].in_low < 0.1, "red's narrow histogram drives Auto");
    assert_eq!(&after_auto.rgb[1..], &before.rgb[1..]);
    assert_eq!(after_auto.combined(), before.combined());

    button(&harness, "Invert").click();
    harness.run_steps(SETTLE_FRAMES);
    assert_eq!(levels(&harness, effect).rgb[0].out_low, 1.0);
    assert_eq!(levels(&harness, effect).combined(), before.combined());

    button(&harness, "Reset").click();
    harness.run_steps(SETTLE_FRAMES);
    let reset = levels(&harness, effect);
    assert_eq!(reset.rgb[0], LevelsCurve::default());
    assert_eq!(&reset.rgb[1..], &before.rgb[1..]);
    assert_eq!(reset.combined(), before.combined());
    assert!(harness.query_by_role_and_label(Role::RadioButton, "R").is_some());

    for view in ["RGB", "Lum", "Colors"] {
        display_segment(&harness, view).unwrap().click();
        harness.run_steps(SETTLE_FRAMES);
        let current = levels(&harness, effect);

        button(&harness, "Invert").click();
        harness.run_steps(SETTLE_FRAMES);

        let inverted = levels(&harness, effect);
        assert_eq!(inverted.rgb, reset.rgb, "{view} preserves the component curves");
        assert_eq!((inverted.out_low, inverted.out_high), (current.out_high, current.out_low), "{view} edits the combined curve");
    }

    let steps = undo_steps(&harness);
    button(&harness, "Reset all").click();
    harness.run_steps(SETTLE_FRAMES);
    assert_eq!(levels(&harness, effect), before.reset());
    assert_eq!(undo_steps(&harness), steps + 1);
}

/// Picks the red curve, opens the fields from the gamma thumb with the keyboard and types `text` into gamma's
fn draft_red_gamma(harness: &mut Harness<'_, TextureCraftApp>, text: &str) {
    display_segment(harness, "R").unwrap().click();
    harness.run_steps(SETTLE_FRAMES);
    harness.get_by_role_and_label(Role::Slider, "Input Levels, Gamma").focus();
    harness.run_steps(SETTLE_FRAMES);
    harness.key_press(egui::Key::Enter);
    harness.run_steps(SETTLE_FRAMES);
    // Typed, not set: the framework's number field commits a screen reader's SetValue as a whole entry, and a draft is
    // what the user leaves in the field while typing
    harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    harness.run_steps(1);
    gamma_field(harness).unwrap().type_text(text);
    harness.run_steps(SETTLE_FRAMES);

    let gamma = gamma_field(harness).unwrap();
    assert!(gamma.is_focused());
    assert_eq!(gamma.value().as_deref(), Some(text));
}

#[test]
fn switching_components_commits_the_previous_curves_focused_value() {
    let (mut harness, effect) = content_levels_harness();
    let steps = undo_steps(&harness);
    draft_red_gamma(&mut harness, "2.5");
    assert_eq!(levels(&harness, effect).rgb[0].gamma, 1.0, "the field still holds a draft");

    display_segment(&harness, "G").unwrap().click();
    harness.run_steps(SETTLE_FRAMES);

    let green = display_segment(&harness, "G").unwrap();
    assert_eq!(green.accesskit_node().toggled(), Some(egui::accesskit::Toggled::True), "the switch still selects green");
    let edited = levels(&harness, effect);
    assert_eq!(edited.rgb[0].gamma, 2.5, "leaving the field commits to red");
    assert_eq!(edited.rgb[1], LevelsCurve::default(), "the edit leaves green alone");
    assert!(green.is_focused(), "focus follows the selected component");
    assert_eq!(undo_steps(&harness), steps + 1);
}

#[test]
fn switching_components_keeps_an_invalid_levels_draft_editable() {
    let (mut harness, effect) = content_levels_harness();
    let before = levels(&harness, effect);
    let steps = undo_steps(&harness);
    draft_red_gamma(&mut harness, "bad");

    display_segment(&harness, "G").unwrap().click();
    harness.run_steps(SETTLE_FRAMES);

    assert!(harness.query_by_label("Enter a finite number").is_some(), "invalid input needs feedback");
    let gamma = gamma_field(&harness).unwrap();
    assert!(gamma.is_focused());
    assert_eq!(gamma.value().as_deref(), Some("bad"));
    assert_eq!(levels(&harness, effect), before);
    assert_eq!(undo_steps(&harness), steps);

    harness.key_press(egui::Key::Escape);
    harness.run_steps(SETTLE_FRAMES);
    display_segment(&harness, "G").unwrap().click();
    harness.run_steps(SETTLE_FRAMES);

    assert_eq!(display_segment(&harness, "G").unwrap().accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
    assert_eq!(levels(&harness, effect), before);
}

#[test]
fn replacing_a_project_discards_the_previous_levels_draft() {
    fn new_project_with_levels(app: &mut TextureCraftApp) -> LayerId {
        app.run("project.new", json!({"mesh": "plane", "resolution": TEXTURE_RESOLUTION})).unwrap();
        app.run("layer.add.fill", json!({"color": [0.8, 0.3, 0.1]})).unwrap();
        app.run("effect.add.levels", json!({"target": "content"})).unwrap();
        levels_effect(&app.session)
    }

    let (mut harness, _) = content_levels_harness();
    let original = new_project_with_levels(harness.state_mut());
    harness.run_steps(SETTLE_FRAMES);
    draft_red_gamma(&mut harness, "2.5");

    // A command batch can replace the project and select the same effect ID between frames
    let replacement = new_project_with_levels(harness.state_mut());
    assert_eq!(replacement, original);
    let before = levels(&harness, replacement);
    let steps = undo_steps(&harness);
    harness.run_steps(SETTLE_FRAMES);
    harness.key_press(egui::Key::Enter);
    harness.run_steps(SETTLE_FRAMES);

    assert_eq!(levels(&harness, replacement), before, "the old draft cannot edit the new project");
    assert_eq!(undo_steps(&harness), steps);
}

#[test]
fn combined_auto_includes_the_color_after_its_component_curve() {
    let (mut harness, effect) = content_levels_harness();
    set_levels(&mut harness, effect, json!({"clamp": true, "rgb": {"red": {"outLow": 0.5}}}));
    let configured = levels(&harness, effect);

    let edited = apply_auto(&mut harness, effect);

    // The fill's red 0.8 reaches the combined stage as 0.9
    assert!((0.9..0.95).contains(&edited.in_high), "combined Auto fits the transformed red: {edited:?}");
    assert!(edited.in_low <= 0.1, "the unchanged blue stays inside the combined range");
    assert_eq!(edited.rgb, configured.rgb, "combined Auto leaves the component curves intact");
}

#[test]
fn combined_auto_waits_for_clamp_changed_in_the_same_pass() {
    let (mut harness, effect) = content_levels_harness();
    set_levels(&mut harness, effect, json!({"rgb": {"red": {"inLow": 0.9, "outLow": 0.96}}}));
    let previous = apply_auto(&mut harness, effect);
    assert!(previous.in_high < 0.95, "the unclamped curve extrapolates below the output handle");
    set_levels(&mut harness, effect, json!({"inHigh": 0.99}));
    let configured = levels(&harness, effect);

    let clamp = harness.get_by_role_and_label(Role::Switch, "Clamp").accesskit_node().locate();
    let auto = button(&harness, "Auto").accesskit_node().locate();

    // The harness normally runs a separate frame for each queued event
    harness.input_mut().events.extend([clamp, auto].map(|(target_node, target_tree)| {
        egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest { target_node, target_tree, action: egui::accesskit::Action::Click, data: None })
    }));
    harness.run_steps(1);
    let after_click = levels(&harness, effect);
    assert!(after_click.clamp);
    assert_ne!(after_click.in_high, previous.in_high, "Auto cannot apply the old range while the new sample is pending");

    let edited = wait_for_levels_edit(&mut harness, effect, Levels { clamp: true, ..configured });
    assert!((0.96..0.985).contains(&edited.in_high), "explicit Auto fits the clamped sample: {edited:?}");
}
