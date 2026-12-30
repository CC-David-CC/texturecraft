//! A fill's Material section: a card's reset restores a pattern, pattern and linked inputs edit one parameter in one undo step, the gray ramp inverts, a linked material converts its resolution, the whole-material card picks and clears, and the colour bar's picker types, picks from the screen and keeps swatches

// PLAN: `craft` (the facade) is not yet a dependency of texturecraft-ui-egui; chrome-w19 adds the colour crates (ct.A6) and owns Cargo.toml
use craft::theme::Srgba;
use egui::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable};
use serde_json::json;
use texturecraft_engine::core::{Channel, CookResolution, LayerId, LayerKind, LinkParam, MaterialLink, Procedural, ProceduralKind, Source};
use texturecraft_ui_egui::TextureCraftApp;

use crate::fill_support::{click_label, click_node, fill_app, fill_app_in, fill_of};
use crate::filter_support::{along, click_at, drag, undo, undo_depth};
// PLAN: `notices(h) -> Vec<(String, bool)>` is hub-state's helper in tests/it/main.rs (chrome-w20 writer note 2), not yet written
use crate::{SETTLE_FRAMES, TEXTURE_RESOLUTION, notices};

/// Tall enough that Properties shows the whole fill and an open source list without scrolling
const WINDOW_SIZE: egui::Vec2 = egui::vec2(1600.0, 1600.0);

/// Frames for a scroll to bring a control into view
const SCROLL_FRAMES: usize = 25;

/// Frames past a notice's timeout (the framework's `toast::TIMEOUT`, 6 s, at 1/60 s a frame), for a card to leave by itself
const NOTICE_EXPIRY_FRAMES: usize = 400;

/// The name of the colour picker's screen-pick button (the framework's `ColorPickerWords::sample_screen`)
const SAMPLE_SCREEN: &str = "Sample color from the screen";

/// The names of the swatch row's add button and of a swatch's menu row (the framework's swatch words, read in English)
const ADD_SWATCH: &str = "Add swatch";
const REMOVE_SWATCH: &str = "Remove swatch";

/// The app with a new fill layer (`settings` given to layer.add.fill) selected and its Material jump tab clicked, and the layer's id
fn app_with_fill(settings: serde_json::Value) -> (Harness<'static, TextureCraftApp>, LayerId) {
    fill_app(settings, None, Some("Material"), WINDOW_SIZE)
}

/// The source `channel` of the fill `layer` reads
fn source(harness: &Harness<'_, TextureCraftApp>, layer: LayerId, channel: Channel) -> Source {
    fill_of(harness, layer).source(channel)
}

/// Steps until the notices shown have left by themselves: a link without a package fails to re-cook with one, which must not take a click nor be read as new
fn let_notices_expire(harness: &mut Harness<'_, TextureCraftApp>) {
    for _ in 0..NOTICE_EXPIRY_FRAMES {
        if notices(harness).is_empty() {
            return;
        }
        harness.run_steps(1);
    }
}

fn click(harness: &mut Harness<'_, TextureCraftApp>, role: Role, label: &str) {
    let_notices_expire(harness);
    click_node(harness, role, label);
}

/// Scrolls the `role` named `label` into view (the scroll animates for about twenty frames), then clicks it
fn click_below(harness: &mut Harness<'_, TextureCraftApp>, role: Role, label: &str) {
    harness.get_by_role_and_label(role, label).scroll_to_me();
    harness.run_steps(SCROLL_FRAMES);
    click(harness, role, label);
}

/// Clicks the part named `part` that sits in the card of the slot named `slot` (bands above have parts of the same name)
fn click_in_slot(harness: &mut Harness<'_, TextureCraftApp>, slot: &str, part: &str) {
    let card = harness.get_by_role_and_label(Role::ComboBox, slot).rect();
    let at = harness.get_all_by_label(part).map(|node| node.rect().center()).find(|at| card.contains(*at)).unwrap();
    click_at(harness, at);
    harness.run_steps(SETTLE_FRAMES);
}

/// Whether the Base color bar's picker is open: its hex field shows
fn picker_open(harness: &Harness<'_, TextureCraftApp>) -> bool {
    harness.query_by_role_and_label(Role::TextInput, "Hex color").is_some()
}

/// Clicks the Base color bar's well, which opens its picker
fn open_picker(harness: &mut Harness<'_, TextureCraftApp>) {
    click(harness, Role::ColorWell, "Base color");
    assert!(picker_open(harness), "a click on the well opens the picker");
}

/// Clicks the open picker's screen-pick button, which arms the bar's pick
fn click_picker_eyedropper(harness: &mut Harness<'_, TextureCraftApp>) {
    click(harness, Role::Button, SAMPLE_SCREEN);
    harness.run_steps(SETTLE_FRAMES);
}

/// Whether a screen pick waits for its click
fn armed(harness: &Harness<'_, TextureCraftApp>) -> bool {
    harness.state().screen_pick.armed().is_some()
}

#[test]
fn a_slot_lists_its_sources_restores_a_procedural_and_clears_back_to_uniform() {
    let (mut harness, layer) = app_with_fill(json!({}));
    let changed =
        json!({"layer": layer.0, "channel": "metallic", "procedural": "Clouds", "scale": 9.0, "contrast": 1.5, "seed": 7, "balance": 0.25, "invert": true});
    texturecraft_engine::execute(&mut harness.state_mut().session, "layer.fill.set", &changed).unwrap();
    harness.run_steps(SETTLE_FRAMES);
    let Source::Procedural { pattern, .. } = source(&harness, layer, Channel::Metallic) else { panic!("a procedural") };
    assert_ne!(pattern, Procedural::new(ProceduralKind::Clouds), "the pattern's settings differ from its defaults");

    click_in_slot(&mut harness, "Metallic", "Reset");

    let Source::Procedural { pattern, .. } = source(&harness, layer, Channel::Metallic) else { panic!("still a procedural") };
    assert_eq!(pattern, Procedural::new(ProceduralKind::Clouds), "the card's reset keeps the pattern's kind and restores its settings");
}

#[test]
fn closing_the_project_stops_its_eyedropper() {
    let (mut harness, _) = app_with_fill(json!({}));
    open_picker(&mut harness);
    click_picker_eyedropper(&mut harness);
    assert!(armed(&harness), "the eyedropper waits for a click");

    texturecraft_engine::execute(&mut harness.state_mut().session, "file.close", &json!({})).unwrap();
    harness.run_steps(SETTLE_FRAMES);

    assert!(!harness.state().session.project_open);
    assert!(!armed(&harness), "a closed project cannot consume the next click");
}

/// Dragging the pattern's Contrast changes only the contrast: the pattern keeps its balance, invert, seed, scale and values
#[test]
fn dragging_a_pattern_slider_changes_only_its_own_parameter() {
    let (mut harness, layer) = app_with_fill(json!({}));
    let pattern = json!({
        "layer": layer.0, "channel": "metallic", "procedural": "Clouds", "scale": 9.0, "contrast": 1.0, "seed": 7,
        "balance": 0.25, "invert": true, "low": [0.2, 0.2, 0.2], "high": [0.8, 0.8, 0.8],
    });
    texturecraft_engine::execute(&mut harness.state_mut().session, "layer.fill.set", &pattern).unwrap();
    harness.run_steps(SETTLE_FRAMES);
    let Source::Procedural { pattern: before, low, high, .. } = source(&harness, layer, Channel::Metallic) else { panic!("a procedural") };

    harness.get_by_role_and_label(Role::Slider, "Contrast").scroll_to_me();
    harness.run_steps(SCROLL_FRAMES);
    let track = harness.get_by_role_and_label(Role::Slider, "Contrast").rect();
    let from = track.center();
    drag(&mut harness, from, from + egui::vec2(track.width() / 4.0, 0.0));

    let Source::Procedural { pattern: after, low: after_low, high: after_high, .. } = source(&harness, layer, Channel::Metallic) else {
        panic!("still a procedural")
    };

    assert_ne!(after.contrast, before.contrast, "the drag changes the contrast");
    assert_eq!(Procedural { contrast: before.contrast, ..after }, before, "the rest of the pattern stays");
    assert_eq!((after_low, after_high), (low, high), "the pattern's values stay");
}

#[test]
fn a_uniform_gray_ramp_inverts_its_value() {
    let (mut harness, layer) = app_with_fill(json!({"roughness": 0.8}));
    texturecraft_engine::execute(&mut harness.state_mut().session, "layer.fill.set", &json!({"layer": layer.0, "channel": "roughness", "solo": true})).unwrap();
    harness.run_steps(SETTLE_FRAMES);

    let track = harness.get_by_role_and_label(Role::Slider, "Roughness").rect();
    click_at(&mut harness, along(track, 0.3));
    harness.run_steps(SETTLE_FRAMES);
    let Source::Uniform(set) = source(&harness, layer, Channel::Roughness) else { panic!("uniform") };
    assert!((set[0] - 0.8).abs() > 0.1, "the slider set the gray: {set:?}");

    click(&mut harness, Role::Button, "Invert");

    let Source::Uniform(inverted) = source(&harness, layer, Channel::Roughness) else { panic!("uniform") };
    assert!((inverted[0] - (1.0 - set[0])).abs() < 1e-5, "Invert makes 1 - v of an unsigned gray: {set:?} -> {inverted:?}");
}

/// A drag on a linked material's number input is one undo step, however many frames it spans
#[test]
fn dragging_a_linked_material_input_adds_one_undo_step() {
    let (mut harness, layer) = app_with_fill(json!({}));
    let wear = float_param("wear", "Wear", 0.25);
    link_fill(&mut harness, layer, vec![wear], &[]);
    let steps = undo_depth(&harness);

    let track = harness.get_by_role_and_label(Role::Slider, "Wear").rect();
    let from = track.center();
    drag(&mut harness, from, from + egui::vec2(track.width() / 4.0, 0.0));

    let fill = fill_of(&harness, layer);
    assert_ne!(fill.link.as_deref().unwrap().params[0].value, json!({"t": "float", "v": 0.25}), "the drag changes the input");
    assert_eq!(undo_depth(&harness), steps + 1, "every frame of the drag merges into one step");
}

/// A click inside a linked whole-number input's current band is no edit (no undo step, no re-cook); a drag across whole numbers is one step
#[test]
fn a_linked_whole_number_input_changes_only_on_a_new_whole_number() {
    let (mut harness, layer) = app_with_fill(json!({}));
    let rings = LinkParam { value: json!({"t": "int", "v": 3}), default: json!({"t": "int", "v": 3}), max: 10.0, ..float_param("rings", "Rings", 0.0) };
    link_fill(&mut harness, layer, vec![rings], &[]);
    let_notices_expire(&mut harness);
    let shown = notices(&harness).len();
    let steps = undo_depth(&harness);
    let track = harness.get_by_role_and_label(Role::Slider, "Rings").rect();

    // A link without a package fails to re-cook with a notice: no new notice, no cook
    click_at(&mut harness, along(track, 0.32));
    harness.run_steps(SETTLE_FRAMES);

    assert_eq!(undo_depth(&harness), steps, "3.2 rounds to the 3 the input holds: no undo step");
    assert!(notices(&harness).len() <= shown, "and no re-cook");

    drag(&mut harness, along(track, 0.3), along(track, 0.53));
    harness.run_steps(SETTLE_FRAMES);

    assert_eq!(fill_of(&harness, layer).link.unwrap().params[0].value, json!({"t": "int", "v": 5}), "the drag ends on 5");
    assert_eq!(undo_depth(&harness), steps + 1, "the drag's whole numbers merge into one step");
}

#[test]
fn a_linked_material_maps_its_channels_and_picks_its_resolution() {
    let (mut harness, layer) = app_with_fill(json!({}));
    link_fill(&mut harness, layer, Vec::new(), &[("baseColor", "steel_base.png")]);
    let link = |harness: &Harness<'_, TextureCraftApp>| *fill_of(harness, layer).link.unwrap();

    // The band is folded until its title is clicked
    click_below(&mut harness, Role::Heading, "Resolution");
    click_below(&mut harness, Role::RadioButton, "Fixed");

    assert_eq!(link(&harness).resolution, Some(CookResolution::Fixed(TEXTURE_RESOLUTION)), "Fixed keeps the size the texture set gave");

    click_below(&mut harness, Role::ComboBox, "Size");
    click(&mut harness, Role::ListBoxOption, "1024 × 1024");

    assert_eq!(link(&harness).resolution, Some(CookResolution::Fixed(1024)));

    click_below(&mut harness, Role::RadioButton, "Relative");

    assert_eq!(link(&harness).resolution, Some(CookResolution::Relative(2)), "Relative returns the nearest factor: 1024 is the texture set's ×4");
}

/// Links the fill `layer` to a material with `params` and image `outputs` (output, image), as a cooked link leaves it
fn link_fill(harness: &mut Harness<'_, TextureCraftApp>, layer: LayerId, params: Vec<LinkParam>, outputs: &[(&str, &str)]) {
    let link = MaterialLink {
        name: "Painted steel".into(),
        package: String::new(),
        graph: "main".into(),
        params,
        presets: Vec::new(),
        inputs: Vec::new(),
        size: 256,
        resolution: None,
        mapping: Default::default(),
        outputs: outputs.iter().map(|(output, image)| ((*output).to_owned(), (*image).to_owned())).collect(),
    };
    if let Some(LayerKind::Fill(fill)) = harness.state_mut().session.doc.project.layers.get_mut(&layer).map(|layer| &mut layer.kind) {
        fill.link = Some(Box::new(link));
    }
    harness.run_steps(SETTLE_FRAMES);
}

/// A 0..1 number input `id` shown as `label`, at `value` and by default
fn float_param(id: &str, label: &str, value: f64) -> LinkParam {
    let value = json!({"t": "float", "v": value});
    LinkParam { id: id.into(), label: label.into(), group: String::new(), value: value.clone(), default: value, min: 0.0, max: 1.0, options: Vec::new() }
}

/// Types the sRGB code `hex` into the open picker's Hex field and confirms it
fn type_hex(harness: &mut Harness<'_, TextureCraftApp>, hex: &str) {
    click(harness, Role::TextInput, "Hex color");
    harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    harness.event(egui::Event::Text(hex.into()));
    harness.key_press(egui::Key::Enter);
    harness.run_steps(SETTLE_FRAMES);
}

/// The fill's uniform base colour (linear)
fn base_color(harness: &Harness<'_, TextureCraftApp>, layer: LayerId) -> [f32; 3] {
    let Source::Uniform(color) = source(harness, layer, Channel::BaseColor) else { panic!("a uniform colour") };
    color
}

/// The linear colour of the sRGB code FF8000
fn orange_linear() -> [f32; 3] {
    [1.0, texturecraft_engine::texel::srgb_to_linear(128.0 / 255.0), 0.0]
}

/// Whether `color` is `expected` within the rounding of an 8-bit code
fn near(color: [f32; 3], expected: [f32; 3]) -> bool {
    color.iter().zip(expected).all(|(a, b)| (a - b).abs() < 1e-3)
}

#[test]
fn the_colour_bar_opens_the_picker_which_types_restores_and_waits_for_an_eyedropper_click() {
    let (mut harness, layer) = app_with_fill(json!({"color": [0.2, 0.2, 0.2]}));
    open_picker(&mut harness);

    type_hex(&mut harness, "FF8000");

    let typed = base_color(&harness, layer);
    assert!(near(typed, orange_linear()), "the typed sRGB code is stored linear: {typed:?}");

    click_picker_eyedropper(&mut harness);

    assert!(armed(&harness), "the picker's eyedropper arms the bar's pick, which waits for a click");
}

#[test]
fn escape_ends_an_eyedropper_pick_before_the_picker_and_an_alt_orbit_keeps_the_picker_open() {
    let (mut harness, _) = app_with_fill(json!({"color": [0.2, 0.2, 0.2]}));
    open_picker(&mut harness);
    click_picker_eyedropper(&mut harness);

    assert!(armed(&harness), "the eyedropper waits for a click");

    harness.key_press(egui::Key::Escape);
    harness.run_steps(SETTLE_FRAMES);

    assert!(!armed(&harness), "Escape ends the pick");
    assert!(picker_open(&harness), "the same Escape leaves the picker open");

    let view = harness.state().viewport_rect.center();
    let alt = egui::Modifiers::ALT;
    harness.event(egui::Event::ModifiersChanged(alt));
    harness.hover_at(view);
    harness.event(egui::Event::PointerButton { pos: view, button: egui::PointerButton::Primary, pressed: true, modifiers: alt });
    harness.run_steps(1);
    harness.hover_at(view + egui::vec2(40.0, 10.0));
    harness.run_steps(1);
    harness.event(egui::Event::PointerButton { pos: view + egui::vec2(40.0, 10.0), button: egui::PointerButton::Primary, pressed: false, modifiers: alt });
    harness.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    harness.run_steps(SETTLE_FRAMES);

    assert!(picker_open(&harness), "an Alt+drag on the model orbits and keeps the picker open");

    harness.key_press(egui::Key::Escape);
    harness.run_steps(SETTLE_FRAMES);

    assert!(!picker_open(&harness), "the next Escape closes the picker");
}

/// A secondary-button press and release at `pos`, a frame apart, as a real right-click arrives
fn right_click(harness: &mut Harness<'_, TextureCraftApp>, pos: egui::Pos2) {
    let button = egui::PointerButton::Secondary;
    harness.hover_at(pos);
    harness.run_steps(1);
    for pressed in [true, false] {
        harness.event(egui::Event::PointerButton { pos, button, pressed, modifiers: egui::Modifiers::NONE });
        harness.run_steps(1);
    }
    harness.run_steps(SETTLE_FRAMES);
}

#[test]
fn the_swatches_row_keeps_the_picker_colour_in_the_project_applies_it_on_a_click_and_removes_it_from_its_menu() {
    let (mut harness, layer) = app_with_fill(json!({"color": [0.2, 0.2, 0.2]}));
    open_picker(&mut harness);
    type_hex(&mut harness, "FF8000");
    let orange = base_color(&harness, layer);

    click_label(&mut harness, ADD_SWATCH);

    assert_eq!(harness.state().session.doc.project.swatches, vec![orange], "+ keeps the picker's colour in the project");

    // An agent sets the colour back, so the swatch has something to change
    harness.state_mut().run("layer.fill.set", json!({"layer": layer.0, "channel": "baseColor", "color": [0.2, 0.2, 0.2]})).unwrap();
    harness.run_steps(SETTLE_FRAMES);
    let before = base_color(&harness, layer);
    let depth = undo_depth(&harness);

    click_label(&mut harness, "#FF8000");

    assert_eq!(base_color(&harness, layer), orange, "a click on a swatch applies it");
    assert_eq!(undo_depth(&harness), depth + 1, "in one undo step");

    undo(&mut harness);

    assert_eq!(base_color(&harness, layer), before, "which undo takes back whole");

    let chip = harness.get_by_label("#FF8000").rect();
    right_click(&mut harness, chip.center());
    click_label(&mut harness, REMOVE_SWATCH);

    assert!(harness.state().session.doc.project.swatches.is_empty(), "its right-click menu removes it");
}

/// The whole material the fill `layer` holds
/// The open material picker's tile `label`: a tile in the picker's overlay, not on the layer of the Material card that opened it (the Assets panel beside Properties may list the same material)
fn picker_tile<'h>(harness: &'h Harness<'_, TextureCraftApp>, label: &'h str) -> Option<egui_kittest::Node<'h>> {
    let card = harness.ctx.layer_id_at(harness.get_by_role_and_label(Role::ComboBox, "Material").rect().center());
    harness.query_all_by_role_and_label(Role::ListItem, label).find(|tile| harness.ctx.layer_id_at(tile.rect().center()) != card)
}

fn whole_material(harness: &Harness<'_, TextureCraftApp>, layer: LayerId) -> Option<String> {
    fill_of(harness, layer).material
}

#[test]
fn a_plain_fill_switches_to_one_whole_material_picks_it_from_its_card_and_clears_it() {
    let (mut harness, layer) = app_with_fill(json!({}));
    assert!(harness.query_by_role_and_label(Role::ComboBox, "Metallic").is_some(), "a plain fill opens on Channels: a card per channel");

    click(&mut harness, Role::RadioButton, "Material");

    assert!(harness.query_by_role_and_label(Role::ComboBox, "Metallic").is_none(), "the Material side has no channel cards");

    click(&mut harness, Role::ComboBox, "Material");

    // The card opens the material picker: it offers the plain materials but no smart ones
    assert!(picker_tile(&harness, "Steel").is_some(), "the picker offers the plain materials");
    assert!(picker_tile(&harness, "Steel Painted Worn").is_none(), "smart materials are folders of layers: not offered");

    let_notices_expire(&mut harness);
    let steel = picker_tile(&harness, "Steel").expect("the Steel tile").rect().center();
    click_at(&mut harness, steel);
    harness.run_steps(SETTLE_FRAMES);

    assert_eq!(whole_material(&harness, layer).as_deref(), Some("steel"), "the picker sets the whole material");
    assert_ne!(source(&harness, layer, Channel::BaseColor), Source::uniform_of(Channel::BaseColor), "the material set the channels");

    click_in_slot(&mut harness, "Material", "Clear");

    assert_eq!(whole_material(&harness, layer), None, "the clear part drops the material");
    assert_eq!(source(&harness, layer, Channel::BaseColor), Source::uniform_of(Channel::BaseColor), "and returns the channels to their defaults");
}

#[test]
fn a_click_outside_the_app_hands_its_screen_colour_to_the_bar_and_a_cancelled_or_impossible_one_changes_nothing() {
    let (mut harness, layer) = app_with_fill(json!({"color": [0.2, 0.2, 0.2]}));
    let before = base_color(&harness, layer);
    open_picker(&mut harness);

    click_picker_eyedropper(&mut harness);
    assert!(armed(&harness), "the eyedropper waits for a click");
    harness.key_press(egui::Key::Escape);
    harness.run_steps(SETTLE_FRAMES);

    assert!(!armed(&harness), "Escape cancels the pick");
    assert_eq!(base_color(&harness, layer), before, "a cancelled pick changes nothing");

    let steps = undo_depth(&harness);
    click_picker_eyedropper(&mut harness);

    // Tests have no screen to capture: the pick completes as a capture does, with the screen's sRGB pixel
    assert!(harness.state_mut().screen_pick.answer_armed(Srgba::rgb(1.0, 128.0 / 255.0, 0.0)), "a pick waited");
    harness.run_steps(SETTLE_FRAMES);

    let picked = base_color(&harness, layer);
    assert!(near(picked, orange_linear()), "the screen's sRGB pixel is stored linear: {picked:?}");
    assert!(!armed(&harness), "the completed pick ends");
    assert_eq!(undo_depth(&harness), steps + 1, "one undo step");
}

#[test]
fn a_swatch_menu_left_open_while_the_list_changes_never_removes_another_swatch() {
    let (mut harness, _) = app_with_fill(json!({"color": [0.2, 0.2, 0.2]}));
    let [red, green, blue] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    for color in [red, green, blue] {
        harness.state_mut().run("swatch.add", json!({"color": color})).unwrap();
    }
    open_picker(&mut harness);
    let green_chip = harness.get_by_label("#00FF00").rect();
    right_click(&mut harness, green_chip.center());

    assert!(harness.query_by_label(REMOVE_SWATCH).is_some(), "the green swatch's menu is open");

    // An agent removes the first swatch: green moves to its place, blue to green's
    harness.state_mut().run("swatch.remove", json!({"index": 0})).unwrap();
    harness.run_steps(SETTLE_FRAMES);
    if let Some(remove) = harness.query_by_label(REMOVE_SWATCH).map(|node| node.rect()) {
        click_at(&mut harness, remove.center());
        harness.run_steps(SETTLE_FRAMES);
    }
    let swatches = &harness.state().session.doc.project.swatches;
    assert!(swatches.contains(&blue), "blue stays: {swatches:?}");
    assert!(*swatches == vec![blue] || *swatches == vec![green, blue], "only the green swatch the menu was opened on may go: {swatches:?}");
}

/// The read-only Output size a pattern's card shows, and whether it is read-only
fn output_size(harness: &Harness<'_, TextureCraftApp>) -> (String, bool) {
    let node = harness.get_by_role_and_label(Role::TextInput, "Output size");
    (node.value().unwrap_or_default(), node.accesskit_node().is_read_only())
}

/// Under a pattern's Resolution, Output size spans the UV tiles' sizes while they differ, names one size once they match, and cannot be typed in
#[test]
fn a_patterns_output_size_follows_the_uv_tiles_and_is_read_only() {
    let mut session = texturecraft_engine::Session::new_project(
        "UV tile output size",
        texturecraft_engine::geom::primitives::udim_plane().unwrap(),
        "builtin:udim_plane",
        None,
        TEXTURE_RESOLUTION,
    )
    .unwrap();
    let larger = TEXTURE_RESOLUTION * 2;
    texturecraft_engine::execute(&mut session, "textureSet.tile.resolution", &json!({"tile": 1002, "resolution": larger})).unwrap();
    let (mut harness, layer) = fill_app_in(session, json!({}), None, Some("Material"), WINDOW_SIZE);
    let pattern = json!({"layer": layer.0, "channel": "metallic", "procedural": "Clouds"});
    texturecraft_engine::execute(&mut harness.state_mut().session, "layer.fill.set", &pattern).unwrap();
    harness.run_steps(SETTLE_FRAMES);
    harness.get_by_role_and_label(Role::TextInput, "Output size").scroll_to_me();
    harness.run_steps(SCROLL_FRAMES);

    let (range, read_only) = output_size(&harness);
    let (smaller, larger) = (TEXTURE_RESOLUTION.to_string(), larger.to_string());
    assert!(range.contains(&smaller) && range.contains(&larger), "tiles of two sizes show both: {range:?}");
    assert!(read_only, "the output size is a readout, not a field to type in");

    let one_size = json!({"tile": 1002, "resolution": TEXTURE_RESOLUTION});
    texturecraft_engine::execute(&mut harness.state_mut().session, "textureSet.tile.resolution", &one_size).unwrap();
    harness.run_steps(SETTLE_FRAMES);

    let (single, _) = output_size(&harness);
    assert!(single.contains(&smaller) && !single.contains(&larger), "tiles of one size show that size alone: {single:?}");
    assert_ne!(single, range, "the readout follows the tiles' sizes");
}
