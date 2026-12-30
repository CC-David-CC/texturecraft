//! The Layers panel rows: thumbnails select and disclose their own effects without editing the
//! document, and the row and thumbnail menus act on the layer they were opened on.

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable, by};
use serde_json::{Value, json};
use texturecraft_engine::core::{Channel, EffectKind, LayerId, LayerKind, Source};
use texturecraft_engine::{StackTarget, execute};
use texturecraft_ui_egui::TextureCraftApp;

use crate::SETTLE_FRAMES;

fn id(v: Value, key: &str) -> u64 {
    v[key].as_u64().unwrap()
}

/// A session whose top layer, "Masked fill", has one content effect and a mask with one effect.
fn harness() -> (Harness<'static, TextureCraftApp>, LayerId) {
    let mut session = texturecraft_engine::sample_session(256, 64).unwrap();
    let layer = LayerId(id(execute(&mut session, "layer.add.fill", &json!({"color": "#336699"})).unwrap(), "layer"));
    execute(&mut session, "layer.rename", &json!({"layer": layer.0, "name": "Masked fill"})).unwrap();
    execute(&mut session, "effect.add.filter", &json!({"target": "content", "filter": "invert", "name": "Effect A"})).unwrap();
    execute(&mut session, "mask.add.black", &Value::Null).unwrap();
    execute(&mut session, "effect.add.generator", &json!({"generator": "position", "level": 0.5, "name": "Effect M"})).unwrap();
    execute(&mut session, "layer.select", &json!({"layer": layer.0})).unwrap();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1600.0, 1200.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    h.run_steps(4);
    (h, layer)
}

/// The accessible name of the mask thumbnail of the layer row `layer`
fn mask_thumbnail_name(layer: &str) -> String {
    format!("Select the mask (Alt+click: show it in the viewport, Shift+click: switch it on or off) ({layer})")
}

/// The accessible name of the content thumbnail of the layer row `layer`
fn content_thumbnail_name(layer: &str) -> String {
    format!("Select the layer content ({layer})")
}

/// Centre of the content (`mask` false) or mask thumbnail of the layer row named `name`, found by its accessible name.
fn thumb(h: &Harness<'_, TextureCraftApp>, name: &str, mask: bool) -> egui::Pos2 {
    let label = if mask { mask_thumbnail_name(name) } else { content_thumbnail_name(name) };
    h.get_by_label(&label).rect().center()
}

/// Toggle the effect rows through the selected layer's content thumbnail.
pub(super) fn click_selected_content_thumbnail(h: &mut Harness<'_, TextureCraftApp>) {
    let layer = h.state().session.selected_layer().unwrap();
    let name = &h.state().session.doc.project.layers[&layer].name;
    h.get_by_label(&content_thumbnail_name(name)).click();
    h.run_steps(3);
}

fn click(h: &mut Harness<'_, TextureCraftApp>, at: egui::Pos2) {
    h.drag_at(at);
    h.drop_at(at);
    h.run_steps(3);
}

/// An instance without a mask of its own shows its source's mask thumbnail with the effect badge, so
/// that thumbnail opens the source mask's effects and each of those rows can be selected from the instance.
#[test]
fn an_instance_mask_thumbnail_opens_the_inherited_mask_effects() {
    let (mut h, source) = harness();
    let instance = LayerId(id(execute(&mut h.state_mut().session, "layer.instance", &json!({"layer": source.0})).unwrap(), "layer"));
    execute(&mut h.state_mut().session, "layer.rename", &json!({"layer": instance.0, "name": "Instance row"})).unwrap();
    execute(&mut h.state_mut().session, "layer.select", &json!({"layer": instance.0})).unwrap();
    h.run_steps(4);
    assert!(h.state().session.doc.project.layers[&instance].mask.is_none(), "the instance draws with its source's mask");
    assert!(super::query_layer_row(&h, "Effect M").is_none(), "stacks start closed");

    let mask = thumb(&h, "Instance row", true);
    click(&mut h, mask);
    assert_eq!(h.state().session.selected_layer(), Some(instance));
    assert_eq!(h.state().session.target, StackTarget::Mask);
    assert!(super::query_layer_row(&h, "Effect M").is_some(), "the inherited mask effect is listed");
    click(&mut h, mask);
    assert!(super::query_layer_row(&h, "Effect M").is_none(), "the same thumbnail closes the stack");
    click(&mut h, mask);

    // Select the effect through the instance
    let row = super::layer_row(&h, "Effect M").rect();
    click(&mut h, row.center());

    let StackTarget::Effect(effect) = h.state().session.target else { panic!("{:?}", h.state().session.target) };
    assert_eq!(h.state().session.doc.project.effect(effect).map(|(owner, _)| owner), Some(source));
    assert_eq!(h.state().session.selected_layer(), Some(instance));
    assert!(super::query_layer_row(&h, "Effect M").is_some(), "selecting an effect leaves its stack open");
}

/// An instance with a mask of its own lists that mask's effects, not its source's.
#[test]
fn an_instance_with_its_own_mask_opens_its_own_mask_effects() {
    let (mut h, source) = harness();
    let instance = LayerId(id(execute(&mut h.state_mut().session, "layer.instance", &json!({"layer": source.0})).unwrap(), "layer"));
    execute(&mut h.state_mut().session, "layer.rename", &json!({"layer": instance.0, "name": "Instance row"})).unwrap();
    execute(&mut h.state_mut().session, "layer.select", &json!({"layer": instance.0})).unwrap();
    execute(&mut h.state_mut().session, "mask.add.black", &Value::Null).unwrap();
    execute(&mut h.state_mut().session, "effect.add.generator", &json!({"generator": "position", "level": 0.5, "name": "Own effect"})).unwrap();
    execute(&mut h.state_mut().session, "layer.select", &json!({"layer": instance.0})).unwrap();
    h.run_steps(4);

    let mask = thumb(&h, "Instance row", true);
    click(&mut h, mask);

    assert!(super::query_layer_row(&h, "Own effect").is_some(), "the instance's own mask effect is listed");
    assert!(super::query_layer_row(&h, "Effect M").is_none(), "the source's mask effect is not");
}

#[test]
fn mask_and_content_thumbnails_toggle_their_own_stacks() {
    let (mut h, layer) = harness();
    let content = thumb(&h, "Masked fill", false);
    let mask = thumb(&h, "Masked fill", true);
    assert!(super::query_layer_row(&h, "Effect A").is_none() && super::query_layer_row(&h, "Effect M").is_none(), "stacks start closed");

    click(&mut h, mask);
    assert_eq!(h.state().session.selected_layer(), Some(layer));
    assert_eq!(h.state().session.target, StackTarget::Mask);
    assert!(super::query_layer_row(&h, "Effect M").is_some());
    click(&mut h, mask);
    assert!(super::query_layer_row(&h, "Effect M").is_none(), "the same mask thumbnail closes its stack");
    click(&mut h, mask);
    assert!(super::query_layer_row(&h, "Effect M").is_some());

    click(&mut h, content);
    assert_eq!(h.state().session.target, StackTarget::Content);
    assert!(super::query_layer_row(&h, "Effect M").is_none(), "switching thumbnails closes the mask stack");
    assert!(super::query_layer_row(&h, "Effect A").is_some());
    click(&mut h, content);
    assert!(super::query_layer_row(&h, "Effect A").is_none(), "the same content thumbnail closes its stack");
    click(&mut h, content);
    let row = super::layer_row(&h, "Effect A").rect();
    click(&mut h, row.center());
    assert!(matches!(h.state().session.target, StackTarget::Effect(_)));
    assert!(super::query_layer_row(&h, "Effect A").is_some(), "selecting an effect leaves its stack open");
}

#[test]
fn keyboard_toggles_effects_without_editing_the_document() {
    let (mut h, layer) = harness();
    let session = &h.state().session;
    let (project, history, modified) = (session.doc.project.clone(), session.history_labels(), session.modified);
    let content = content_thumbnail_name("Masked fill");
    assert_eq!(h.get_by_label(&content).accesskit_node().data().is_expanded(), Some(false));

    h.get_by_label(&content).focus();
    h.run_steps(3);
    assert!(h.get_by_label(&content).is_focused());
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(super::query_layer_row(&h, "Effect A").is_some());
    assert_eq!(h.get_by_label(&content).accesskit_node().data().is_expanded(), Some(true));
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(super::query_layer_row(&h, "Effect A").is_none());
    assert_eq!(h.get_by_label(&content).accesskit_node().data().is_expanded(), Some(false));

    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(h.get_by_label(&content).is_focused());
    assert_eq!(h.get_by_label(&content).accesskit_node().data().is_expanded(), Some(true));

    let session = &h.state().session;
    let empty = session.doc.project.texture_sets[session.ts()]
        .stack
        .iter()
        .rev()
        .find_map(|id| {
            let layer = session.doc.project.layers.get(id)?;
            (layer.mask.is_none() && layer.content_effects.is_empty()).then(|| (*id, layer.name.clone()))
        })
        .expect("sample contains an empty paint layer");
    let empty_thumbnail = content_thumbnail_name(&empty.1);
    h.get_by_label(&empty_thumbnail).focus();
    h.run_steps(3);
    assert!(h.get_by_label(&empty_thumbnail).is_focused());
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().session.selected_layer(), Some(empty.0));
    assert_ne!(empty.0, layer);
    assert!(super::query_layer_row(&h, "Effect A").is_none() && super::query_layer_row(&h, "Effect M").is_none(), "switching layers closes the old stack");
    assert_eq!(h.get_by_label(&empty_thumbnail).accesskit_node().data().is_expanded(), None);

    let session = &h.state().session;
    assert_eq!(session.doc.project, project);
    assert_eq!(session.history_labels(), history);
    assert_eq!(session.modified, modified);
}

fn right_click(h: &mut Harness<'_, TextureCraftApp>, at: egui::Pos2) {
    h.hover_at(at);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed, modifiers: egui::Modifiers::NONE });
    }
    h.run_steps(3);
}

#[test]
fn thumbnail_menus_apply_actions_to_the_clicked_layer_and_stack() {
    let (mut h, clicked) = harness();
    let selected = {
        let session = &mut h.state_mut().session;
        let layer = LayerId(id(execute(session, "layer.add.fill", &json!({"name": "Another fill"})).unwrap(), "layer"));
        execute(session, "mask.add.white", &Value::Null).unwrap();
        layer
    };
    h.run_steps(3);

    assert_eq!(h.state().session.selected_layer(), Some(selected));

    let at = thumb(&h, "Masked fill", true);
    right_click(&mut h, at);
    assert!(h.query_by_label("Flatten layer").is_none());
    h.get_by_label("Toggle mask").click();
    h.run_steps(3);
    let project = &h.state().session.doc.project;

    assert!(!project.layers[&clicked].mask.as_ref().unwrap().enabled);
    assert!(project.layers[&selected].mask.as_ref().unwrap().enabled);
    assert_eq!(h.state().session.target, StackTarget::Mask);

    // Opening the material menu must preserve the selected mask
    let at = thumb(&h, "Masked fill", false);
    right_click(&mut h, at);
    assert!(h.query_by_label("Toggle mask").is_none());

    // The same items as the toolbar's Add effect on the content: a generator can't go there, so it is greyed
    assert!(h.get_by_label_contains("Add generator").accesskit_node().is_disabled());
    h.get_by_label_contains("Add levels").click();
    h.run_steps(3);
    let layer = &h.state().session.doc.project.layers[&clicked];

    assert_eq!(layer.content_effects.len(), 2);
    assert_eq!(layer.mask.as_ref().unwrap().effects.len(), 1);
}

#[test]
fn the_mask_thumbnail_menu_adds_effects_to_the_mask() {
    let (mut h, layer) = harness();
    let at = thumb(&h, "Masked fill", false);
    click(&mut h, at);
    assert_eq!(h.state().session.target, StackTarget::Content);

    let at = thumb(&h, "Masked fill", true);
    right_click(&mut h, at);
    assert_eq!(h.state().session.target, StackTarget::Content, "opening the menu does not select a different target");
    assert!(h.query_by_label("Add anchor point").is_none(), "the mask menu leaves out anchor points, which record layer content");
    h.get_by_label("Add fill").click();
    h.run_steps(3);

    let layer = &h.state().session.doc.project.layers[&layer];
    let mask = layer.mask.as_ref().expect("the layer keeps its mask");
    assert_eq!(mask.effects.len(), 2, "the mask menu adds a fill beside the existing mask effect");
    assert_eq!(layer.content_effects.len(), 1, "the content effects are untouched");
    let added = mask.effects.last().expect("the mask menu adds an effect");
    assert!(matches!(added.kind, texturecraft_engine::core::EffectKind::Fill { .. }));
    assert_eq!(h.state().session.target, StackTarget::Effect(added.id), "the new mask effect is selected");
}

#[test]
fn the_context_menu_solos_a_layer_without_touching_the_document() {
    let (mut h, layer) = harness();
    let (project, history, modified) = (h.state().session.doc.project.clone(), h.state().session.history_labels(), h.state().session.modified);
    let row = super::layer_row(&h, "Masked fill").rect();
    right_click(&mut h, row.center());
    h.get_by_label("Solo layer").click();
    h.run_steps(3);
    assert_eq!(h.state().session.solo, Some(texturecraft_engine::Solo { layer, ignore_mask: false }));
    assert_eq!(h.state().session.doc.project, project, "soloing is not an edit");
    assert_eq!((h.state().session.history_labels(), h.state().session.modified), (history.clone(), modified));

    // The entry is lit while the layer is soloed; clicking it again ends the solo
    right_click(&mut h, row.center());
    h.get_by_label("Solo layer").click();
    h.run_steps(3);
    assert_eq!(h.state().session.solo, None);

    right_click(&mut h, row.center());
    h.get_by_label("Solo layer without its mask").click();
    h.run_steps(3);
    assert_eq!(h.state().session.solo, Some(texturecraft_engine::Solo { layer, ignore_mask: true }));
    right_click(&mut h, row.center());
    h.get_by_label("Solo layer without its mask").click();
    h.run_steps(3);
    assert_eq!(h.state().session.solo, Some(texturecraft_engine::Solo { layer, ignore_mask: false }), "the second entry only switches the mask back on");
    assert_eq!((h.state().session.doc.project.clone(), h.state().session.history_labels()), (project, history));
}

fn alt_click(h: &mut Harness<'_, TextureCraftApp>, at: egui::Pos2) {
    click_with(h, at, egui::Modifiers::ALT);
}

/// A primary click at `position` with `modifiers` held
fn click_with(h: &mut Harness<'_, TextureCraftApp>, position: egui::Pos2, modifiers: egui::Modifiers) {
    h.event(egui::Event::ModifiersChanged(modifiers));
    h.hover_at(position);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: position, button: egui::PointerButton::Primary, pressed, modifiers });
        h.run_steps(2);
    }

    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    h.run_steps(3);
}

#[test]
fn alt_click_on_a_mask_thumbnail_shows_that_mask_alone_without_changing_the_document() {
    let (mut h, layer) = harness();
    let history = h.state().session.history_labels().len();
    let project = h.state().session.doc.project.clone();

    let at = thumb(&h, "Masked fill", true);
    click(&mut h, at);
    assert_eq!(h.state().session.view, texturecraft_engine::ViewMode::Material, "a plain click only selects");

    alt_click(&mut h, at);
    assert_eq!(h.state().session.view, texturecraft_engine::ViewMode::Mask(layer));
    let gray = h.state().session.mask_view_rgba(layer, (64, 64)).unwrap();
    assert!(gray.chunks(4).all(|px| px[0] == px[1] && px[1] == px[2] && px[3] == 255), "the mask is shown in gray");
    assert!(gray.chunks(4).any(|px| px[0] != gray[0]), "the position generator shapes the mask");
    assert_eq!(h.state().session.history_labels().len(), history, "view only: no history step");
    assert_eq!(h.state().session.doc.project, project, "view only: the project is unchanged");

    execute(&mut h.state_mut().session, "viewport.displayMaterial", &Value::Null).unwrap();
    h.run_steps(2);
    assert_eq!(h.state().session.view, texturecraft_engine::ViewMode::Material, "Display material (M) returns");
}

#[test]
fn shift_click_on_a_mask_thumbnail_switches_the_mask_off_and_on_in_one_undo_step_each() {
    let (mut h, layer) = harness();
    let at = thumb(&h, "Masked fill", true);
    let name = mask_thumbnail_name("Masked fill");
    let target = h.state().session.target;
    let history = h.state().session.history_labels().len();
    let mask = h.state().session.doc.project.layers[&layer].mask.clone().unwrap();

    assert_eq!(h.get_by_label(&name).accesskit_node().description().as_deref(), Some("Mask on"));

    click_with(&mut h, at, egui::Modifiers::SHIFT);

    let bypassed = h.state().session.doc.project.layers[&layer].mask.as_ref().unwrap();
    assert!(!bypassed.enabled);
    assert_eq!(bypassed.effects, mask.effects, "the mask keeps its effects while bypassed");
    assert_eq!(h.state().session.history_labels().len(), history + 1);
    assert_eq!(h.state().session.target, target, "Shift+click toggles instead of selecting the mask");

    // A pointer click on a part of a list row keeps the focus on the row
    assert!(super::layer_row(&h, "Masked fill").is_focused(), "the clicked layer's row holds the focus");
    let thumbnail = h.get_by_label(&name);
    assert_eq!(thumbnail.accesskit_node().description().as_deref(), Some("Mask off"), "the disabled indicator shows while the mask is bypassed");

    click_with(&mut h, at, egui::Modifiers::SHIFT);

    assert_eq!(h.state().session.doc.project.layers[&layer].mask, Some(mask), "toggling back restores the mask as it was");
    assert_eq!(h.state().session.history_labels().len(), history + 2);
    assert_eq!(h.get_by_label(&name).accesskit_node().description().as_deref(), Some("Mask on"));

    h.state_mut().session.undo().unwrap();

    assert!(!h.state().session.doc.project.layers[&layer].mask.as_ref().unwrap().enabled, "one undo undoes one toggle");
}

#[test]
fn shift_click_on_a_mask_thumbnail_works_with_no_layer_selected() {
    let (mut harness, layer) = harness();
    let row = super::layer_row(&harness, "Masked fill").rect();
    let mask_thumbnail = thumb(&harness, "Masked fill", true);
    let history = harness.state().session.history_labels().len();

    click_with(&mut harness, row.center(), egui::Modifiers::COMMAND);

    assert!(harness.state().session.selected_layers().is_empty());
    assert!(harness.state().session.doc.project.layers[&layer].mask.as_ref().unwrap().enabled);

    click_with(&mut harness, mask_thumbnail, egui::Modifiers::SHIFT);

    assert!(!harness.state().session.doc.project.layers[&layer].mask.as_ref().unwrap().enabled, "the toggle acts on the clicked layer");
    assert!(harness.state().session.selected_layers().is_empty());
    assert_eq!(harness.state().session.history_labels().len(), history + 1);
}

#[test]
fn the_mask_toggle_shortcut_requires_a_selected_layer() {
    let (mut harness, layer) = harness();
    let row = super::layer_row(&harness, "Masked fill").rect();
    harness.state_mut().ui.keymap.insert("mask.toggle".into(), "F7".into());

    harness.key_press(egui::Key::F7);
    harness.run_steps(3);

    assert!(!harness.state().session.doc.project.layers[&layer].mask.as_ref().unwrap().enabled);

    click_with(&mut harness, row.center(), egui::Modifiers::COMMAND);
    assert!(harness.state().session.selected_layers().is_empty());
    let notice_count = crate::notices(&harness).len();

    harness.key_press(egui::Key::F7);
    harness.run_steps(3);

    assert_eq!(crate::notices(&harness).len(), notice_count, "the shortcut is inactive when it has no target");
    assert!(!harness.state().session.doc.project.layers[&layer].mask.as_ref().unwrap().enabled);
}

/// A plain click on the content thumbnail ends the mask view; an Alt+click on it keeps the view and only selects the content
#[test]
fn clicking_the_material_thumbnail_leaves_the_mask_view() {
    let (mut h, layer) = harness();
    let mask_thumbnail = thumb(&h, "Masked fill", true);
    let material_thumbnail = thumb(&h, "Masked fill", false);

    alt_click(&mut h, material_thumbnail);

    assert_eq!(h.state().session.view, texturecraft_engine::ViewMode::Material, "Alt+click on the content leaves the view alone");

    alt_click(&mut h, mask_thumbnail);

    assert_eq!(h.state().session.view, texturecraft_engine::ViewMode::Mask(layer));
    assert_eq!(h.state().session.target, StackTarget::Mask);

    click(&mut h, material_thumbnail);

    assert_eq!(h.state().session.view, texturecraft_engine::ViewMode::Material);
    assert_eq!(h.state().session.target, StackTarget::Content, "the layer content is selected");

    alt_click(&mut h, mask_thumbnail);
    assert_eq!(h.state().session.view, texturecraft_engine::ViewMode::Mask(layer));

    alt_click(&mut h, material_thumbnail);

    assert_eq!(h.state().session.view, texturecraft_engine::ViewMode::Mask(layer), "Alt+click on the content keeps the mask view");
    assert_eq!(h.state().session.target, StackTarget::Content);
}

/// Pointer moves of the opacity cell drag, one per frame
const OPACITY_DRAG_MOVES: usize = 4;

/// How far left each move of the opacity cell drag goes, in points
const OPACITY_DRAG_STEP: f32 = 10.0;

/// A drag on a row's opacity cell is one undo step, however many frames it spans
#[test]
fn dragging_a_row_opacity_adds_one_undo_step() {
    let (mut h, layer) = harness();
    let row = super::layer_row(&h, "Masked fill").rect();
    let cell = h.get_all_by_role(egui::accesskit::Role::SpinButton).map(|node| node.rect()).find(|cell| row.contains(cell.center())).unwrap();
    let opacity = |h: &Harness<'_, TextureCraftApp>| h.state().session.doc.project.layers[&layer].blend(Channel::BaseColor).unwrap().opacity;
    let (before, steps) = (opacity(&h), h.state().session.history_labels().len());

    // A leftward drag lowers it from 100 %, a frame per move as a real drag arrives
    let from = cell.center();
    h.hover_at(from);
    h.run_steps(1);
    h.event(egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    h.run_steps(1);
    let step_left = |step: usize| from - egui::vec2(OPACITY_DRAG_STEP * step as f32, 0.0);
    for step in 1..=OPACITY_DRAG_MOVES {
        h.hover_at(step_left(step));
        h.run_steps(1);
    }
    h.event(egui::Event::PointerButton {
        pos: step_left(OPACITY_DRAG_MOVES),
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(SETTLE_FRAMES);

    assert!(opacity(&h) < before, "the drag lowers the opacity: {}", opacity(&h));
    assert_eq!(h.state().session.history_labels().len(), steps + 1, "every frame of the drag merges into one step");
}

/// Whether the layer pick list is open: its popover, labelled "Layers here", is in the accessibility tree
fn pick_list_open(h: &Harness<'_, TextureCraftApp>) -> bool {
    h.query_all_by_label("Layers here").next().is_some()
}

/// Holding R and clicking the model lists the layers laying something down there instead of painting with the current tool; a row of the list, clicked or reached with the arrow keys and Enter, selects its layer, and Escape closes it
#[test]
fn r_and_a_click_on_the_model_list_the_layers_there_and_a_row_selects_one_without_painting() {
    let (mut h, _) = harness();
    h.state_mut().ui.keymap.insert("ui.pickLayer".into(), "R".into());
    let session = &mut h.state_mut().session;
    let lower = LayerId(id(execute(session, "layer.add.fill", &json!({"name": "Lower fill", "color": "#aa3322"})).unwrap(), "layer"));
    let upper = LayerId(id(execute(session, "layer.add.fill", &json!({"name": "Upper fill", "color": "#2233aa"})).unwrap(), "layer"));
    let empty = LayerId(id(execute(session, "layer.add.paint", &json!({"name": "Empty on top"})).unwrap(), "layer"));
    h.run_steps(SETTLE_FRAMES);
    let steps = h.state().session.history_labels().len();
    let view = h.state().viewport_rect;
    // A row of the list is named by its layer and then its second line, the channels it lays down
    let in_list = |h: &Harness<'_, TextureCraftApp>, name: &str| {
        h.query_all_by(|node| node.label().is_some_and(|label| super::names_row(&label, name)))
            .map(|node| node.rect())
            .find(|rect| view.contains(rect.center()))
    };
    let open_list = |h: &mut Harness<'_, TextureCraftApp>| {
        let key = |pressed| egui::Event::Key { key: egui::Key::R, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE };
        h.event(key(true));
        h.hover_at(view.center());
        h.run_steps(1);
        click(h, view.center());
        h.event(key(false));
        h.run_steps(SETTLE_FRAMES);
    };

    open_list(&mut h);

    assert!(pick_list_open(&h), "the list is open");
    assert!(in_list(&h, "Upper fill").is_some() && in_list(&h, "Lower fill").is_some(), "both fills under the click are listed over the view");
    assert!(in_list(&h, "Empty on top").is_none(), "the empty top layer lays nothing down there");
    assert_eq!(h.state().session.selected_layer(), Some(empty), "opening the list selects nothing yet");

    // Each key in its own frame, as a user's presses arrive
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(1);
    h.key_press(egui::Key::Enter);
    h.run_steps(SETTLE_FRAMES);

    assert_eq!(h.state().session.selected_layer(), Some(lower), "Down from the top row and Enter select the second layer");
    assert!(!pick_list_open(&h), "picking closes the list");

    open_list(&mut h);
    let row = in_list(&h, "Upper fill").unwrap().center();
    click(&mut h, row);
    h.run_steps(SETTLE_FRAMES);

    assert_eq!(h.state().session.selected_layer(), Some(upper), "the clicked row's layer is selected");
    assert_eq!(h.state().session.history_labels().len(), steps, "no stroke was painted");

    // The first Escape moves egui's focus off the top row: the list must close on it all the same
    open_list(&mut h);
    h.key_press(egui::Key::Escape);
    h.run_steps(SETTLE_FRAMES);

    assert!(!pick_list_open(&h), "Escape closes the list");
    assert_eq!(h.state().session.selected_layer(), Some(upper), "and selects nothing");
}

/// Two fills over the whole model, so R + click opens the list; returns the 3D view
fn two_fills(h: &mut Harness<'_, TextureCraftApp>) -> egui::Rect {
    for name in ["Lower fill", "Upper fill"] {
        execute(&mut h.state_mut().session, "layer.add.fill", &json!({"name": name, "color": "#aa3322"})).unwrap();
    }
    h.run_steps(SETTLE_FRAMES);
    h.state().viewport_rect
}

/// R + click at the middle of the 3D view
fn open_pick_list(h: &mut Harness<'_, TextureCraftApp>) {
    let middle = h.state().viewport_rect.center();
    let key = |pressed| egui::Event::Key { key: egui::Key::R, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE };
    h.event(key(true));
    h.hover_at(middle);
    h.run_steps(1);
    // The pointer stays over the view through the click, as a hand's does: `click` takes it out of the window after the
    // release, and an armed eyedropper whose pointer leaves every window starts a screen capture
    h.drag_at(middle);
    h.event(egui::Event::PointerButton { pos: middle, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    h.run_steps(3);
    h.event(key(false));
    h.run_steps(SETTLE_FRAMES);
    assert!(pick_list_open(h), "the list is open");
}

/// The list opened over an armed point pick is the innermost thing: Escape closes it first, and a press that closes it sets no point
#[test]
fn the_layer_pick_list_takes_escape_and_its_closing_press_before_an_armed_point_pick() {
    let (mut h, _) = harness();
    h.state_mut().ui.keymap.insert("ui.pickLayer".into(), "R".into());
    let view = two_fills(&mut h);
    execute(&mut h.state_mut().session, "mask.add.black", &Value::Null).unwrap();
    let effect = id(execute(&mut h.state_mut().session, "effect.add.generator", &json!({"generator": "3dDistance"})).unwrap(), "effect");
    h.run_steps(SETTLE_FRAMES);
    let generator = |h: &Harness<'_, TextureCraftApp>| h.state().session.doc.project.effect(LayerId(effect)).unwrap().1.kind.clone();
    let armed =
        |h: &Harness<'_, TextureCraftApp>| h.get_by_label("Pick 3D Position on the mesh").accesskit_node().toggled() == Some(egui::accesskit::Toggled::True);
    h.get_by_label("Pick 3D Position on the mesh").click();
    h.run_steps(SETTLE_FRAMES);
    assert!(armed(&h), "the pick is armed");
    let before = generator(&h);

    open_pick_list(&mut h);
    h.key_press(egui::Key::Escape);
    h.run_steps(SETTLE_FRAMES);

    assert!(!pick_list_open(&h), "Escape closes the list");
    assert!(armed(&h), "and leaves the point pick armed");

    open_pick_list(&mut h);
    click(&mut h, view.center() - egui::vec2(60.0, 40.0));
    h.run_steps(SETTLE_FRAMES);

    assert!(!pick_list_open(&h), "a press outside closes the list");
    assert_eq!(generator(&h), before, "and sets no point");
    assert!(armed(&h));
}

/// The list names layers of the stack it was opened on: an edit, an undo or another project closes it
#[test]
fn the_layer_pick_list_closes_when_the_document_changes() {
    let (mut h, _) = harness();
    h.state_mut().ui.keymap.insert("ui.pickLayer".into(), "R".into());
    two_fills(&mut h);
    open_pick_list(&mut h);

    execute(&mut h.state_mut().session, "edit.undo", &Value::Null).unwrap();
    h.run_steps(SETTLE_FRAMES);

    assert!(!pick_list_open(&h));
}

/// The list holds the spot it was opened on: a view that changed size or camera no longer has it under that point
#[test]
fn the_layer_pick_list_closes_when_the_view_changes() {
    let (mut h, _) = harness();
    h.state_mut().ui.keymap.insert("ui.pickLayer".into(), "R".into());
    two_fills(&mut h);
    open_pick_list(&mut h);

    h.state_mut().session.camera.yaw += 0.5;
    h.run_steps(SETTLE_FRAMES);

    assert!(!pick_list_open(&h), "the camera turned");

    open_pick_list(&mut h);
    h.set_size(egui::vec2(1300.0, 1000.0));
    h.run_steps(SETTLE_FRAMES);

    assert!(!pick_list_open(&h), "the view was resized");
}

/// Whether a screen pick is armed, as `ui.inspect` reports it under `screenPick` (the armed owner, or null)
fn eyedropper_armed(h: &mut Harness<'_, TextureCraftApp>) -> bool {
    let ctx = h.ctx.clone();
    let inspect = texturecraft_ui_egui::control::handle(h.state_mut(), &ctx, "ui.inspect", &Value::Null);
    !inspect["result"]["screenPick"].is_null()
}

#[test]
fn r_and_a_click_leaves_an_armed_eyedropper_armed() {
    let (mut h, _) = harness();
    h.state_mut().ui.keymap.insert("ui.pickLayer".into(), "R".into());
    let view = two_fills(&mut h);
    let ctx = h.ctx.clone();
    // An armed eyedropper with the pointer outside every window turns into a screen capture: the user arms it with the
    // pointer in the window
    h.hover_at(view.center());
    h.run_steps(1);

    // `bar` is the waiting colour bar's id; which bar waits does not matter here
    texturecraft_ui_egui::control::handle(h.state_mut(), &ctx, "ui.eyedropper", &json!({"bar": 1}));
    h.run_steps(SETTLE_FRAMES);
    assert!(eyedropper_armed(&mut h), "armed before the list opens");

    open_pick_list(&mut h);

    assert!(eyedropper_armed(&mut h));

    h.key_press(egui::Key::Escape);
    h.run_steps(SETTLE_FRAMES);

    assert!(!pick_list_open(&h), "Escape closes the list first");
    assert!(eyedropper_armed(&mut h), "and leaves the eyedropper armed");
}

#[test]
fn a_stroke_released_while_r_is_held_ends() {
    let (mut h, _) = harness();
    h.state_mut().ui.keymap.insert("ui.pickLayer".into(), "R".into());
    execute(&mut h.state_mut().session, "layer.add.paint", &Value::Null).unwrap();
    h.run_steps(SETTLE_FRAMES);
    let middle = h.state().viewport_rect.center();
    let end = middle + egui::vec2(60.0, 0.0);
    h.drag_at(middle);
    h.run_steps(1);
    h.hover_at(middle + egui::vec2(30.0, 0.0));
    h.run_steps(1);
    assert!(h.state().session.stroke_active(), "the stroke is under way");

    h.event(egui::Event::Key { key: egui::Key::R, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE });
    h.hover_at(end);
    h.run_steps(1);
    h.drop_at(end);
    h.run_steps(SETTLE_FRAMES);

    assert!(!h.state().session.stroke_active());
}

#[test]
fn the_label_under_the_pointer_is_announced_while_r_is_held() {
    let (mut h, _) = harness();
    h.state_mut().ui.keymap.insert("ui.pickLayer".into(), "R".into());
    let view = two_fills(&mut h);
    h.event(egui::Event::Key { key: egui::Key::R, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE });
    h.hover_at(view.center());

    // An announcement lives in the window's status node for the moment it is made, not for as long as the label shows:
    // read it in each frame as the label appears
    let mut announced = false;
    for _ in 0..SETTLE_FRAMES {
        h.step();
        announced |= h.query_all(by().label_contains("Upper fill  +")).any(|node| node.accesskit_node().live() == egui::accesskit::Live::Polite);
    }

    assert!(announced, "the layer's name is announced without moving the focus");
}

/// The row menu's Add bitmap mask opens the texture picker; the pick lands in the layer's existing mask
#[test]
fn the_row_menu_adds_a_bitmap_to_the_clicked_layers_mask() {
    let (mut h, layer) = harness();
    h.state_mut().ui.prefs.language = "en".into();
    let row = super::layer_row(&h, "Masked fill").rect();
    right_click(&mut h, row.center());
    crate::click_widget(&mut h, egui::Role::MenuItem, "Add bitmap mask");
    let alpha = texturecraft_engine::paint::alphas::find("round_soft").unwrap();
    // The picker's grid builds only the tiles in view: its search, which has the focus as it opens, brings the tile up
    h.event(egui::Event::Text(alpha.label.clone()));
    h.run_steps(SETTLE_FRAMES);
    let tile = h
        .query_all_by_role_and_label(egui::accesskit::Role::ListItem, &alpha.label)
        .map(|node| node.rect())
        .min_by(|a, b| a.top().total_cmp(&b.top()))
        .unwrap_or_else(|| panic!("no {} tile", alpha.label));
    crate::click_at(&mut h, tile.center());

    let mask = h.state().session.doc.project.layers[&layer].mask.clone().unwrap();
    let name = texturecraft_engine::fill_alpha::resource_name(alpha);
    let reads = |kind: &EffectKind| matches!(kind, EffectKind::Fill { source: Source::Image { name: read, .. }, .. } if *read == name);
    assert_eq!(mask.effects.len(), 2, "the bitmap lands in the existing mask");
    assert!(mask.effects.iter().any(|effect| reads(&effect.kind)), "{:?}", mask.effects);
}

/// Ctrl+Alt+C copies the selected layer's mask and Ctrl+Alt+V pastes it on the layer selected then
#[test]
fn the_mask_shortcuts_copy_a_mask_to_another_layer() {
    let (mut h, source) = harness();
    let other = LayerId(id(execute(&mut h.state_mut().session, "layer.add.fill", &json!({"name": "Plain fill"})).unwrap(), "layer"));
    h.state_mut().run("layer.select", json!({"layer": source.0}));
    h.run_steps(SETTLE_FRAMES);
    h.state_mut().ui.keymap.insert("mask.copy".into(), "Ctrl+Alt+C".into());
    h.state_mut().ui.keymap.insert("mask.paste".into(), "Ctrl+Alt+V".into());
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::ALT, egui::Key::C);
    h.run_steps(SETTLE_FRAMES);
    h.state_mut().run("layer.select", json!({"layer": other.0}));
    h.run_steps(SETTLE_FRAMES);
    h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::ALT, egui::Key::V);
    h.run_steps(SETTLE_FRAMES);

    let project = &h.state().session.doc.project;
    let kinds = |layer: LayerId| project.layers[&layer].mask.as_ref().map(|mask| mask.effects.iter().map(|effect| effect.kind.clone()).collect::<Vec<_>>());
    assert!(kinds(other).is_some_and(|pasted| !pasted.is_empty() && Some(pasted) == kinds(source)), "{:?}", kinds(other));
}

/// The row menu's Flatten all instances is greyed for a layer without instances, and flattens every instance of it
#[test]
fn the_row_menu_flattens_all_instances_of_the_clicked_layer() {
    let (mut h, source) = harness();
    let row = super::layer_row(&h, "Masked fill").rect();
    right_click(&mut h, row.center());
    assert!(h.get_by_label("Flatten all instances").accesskit_node().is_disabled(), "nothing to flatten without instances");
    h.key_press(egui::Key::Escape);
    h.run_steps(SETTLE_FRAMES);

    let instance = LayerId(id(execute(&mut h.state_mut().session, "layer.instance", &json!({"layer": source.0})).unwrap(), "layer"));
    execute(&mut h.state_mut().session, "layer.rename", &json!({"layer": instance.0, "name": "Instance row"})).unwrap();
    h.run_steps(4);
    let row = super::layer_row(&h, "Masked fill").rect();
    right_click(&mut h, row.center());
    crate::click_widget(&mut h, egui::Role::MenuItem, "Flatten all instances");

    let project = &h.state().session.doc.project;
    assert!(matches!(project.layers[&instance].kind, LayerKind::Paint), "the instance is flattened");
    assert!(matches!(project.layers[&source].kind, LayerKind::Fill(_)), "the clicked layer stays");
}

/// The row menu's Add mask with height combination lands in the clicked layer's existing mask
#[test]
fn the_row_menu_adds_a_height_combination_to_the_clicked_layers_mask() {
    let (mut h, layer) = harness();
    h.state_mut().ui.prefs.language = "en".into();
    let before = h.state().session.doc.project.layers[&layer].mask.as_ref().map_or(0, |mask| mask.effects.len());
    let row = super::layer_row(&h, "Masked fill").rect();
    right_click(&mut h, row.center());
    crate::click_widget(&mut h, egui::Role::MenuItem, "Add mask with height combination");

    let mask = h.state().session.doc.project.layers[&layer].mask.clone().unwrap();
    assert_eq!(mask.effects.len(), before + 1, "the height combination lands in the existing mask");
    assert!(mask.effects.iter().any(|effect| matches!(effect.kind, EffectKind::Compare { .. })), "{:?}", mask.effects);
}

/// The accessible name of the eye of the layer row `layer`
fn eye_name(layer: &str) -> String {
    format!("Visibility {layer}")
}

/// Frames between two clicks on the same eye, so the second is no double click
const CLICK_APART_FRAMES: usize = 40;

/// Click the eye of the layer row `name` with `modifiers` held
fn click_eye(h: &mut Harness<'_, TextureCraftApp>, name: &str, modifiers: egui::Modifiers) {
    // The tooltip of a hovered eye carries the same name
    let eye = h.get_by_role_and_label(egui::Role::Switch, &eye_name(name)).rect().center();
    click_with(h, eye, modifiers);
    h.run_steps(CLICK_APART_FRAMES);
}

/// Alt+click on a layer's eye shows that layer alone without switching its eye (Alt+Shift also ignores its mask), a
/// second Alt+click ends the solo, and a plain click still hides the layer
#[test]
fn alt_click_on_the_eye_solos_and_a_plain_click_still_hides() {
    let (mut h, layer) = harness();
    click_eye(&mut h, "Masked fill", egui::Modifiers::ALT);
    assert_eq!(h.state().session.solo, Some(texturecraft_engine::Solo { layer, ignore_mask: false }));
    assert!(h.state().session.doc.project.layers[&layer].visible, "Alt+click does not touch the layer's own eye");
    click_eye(&mut h, "Masked fill", egui::Modifiers::ALT);
    assert_eq!(h.state().session.solo, None, "Alt+click on the soloed layer ends the solo");
    click_eye(&mut h, "Masked fill", egui::Modifiers::ALT | egui::Modifiers::SHIFT);
    assert_eq!(h.state().session.solo, Some(texturecraft_engine::Solo { layer, ignore_mask: true }), "Alt+Shift also ignores the mask");
    click_eye(&mut h, "Masked fill", egui::Modifiers::ALT);
    assert_eq!(h.state().session.solo, None);
    click_eye(&mut h, "Masked fill", egui::Modifiers::NONE);
    assert!(!h.state().session.doc.project.layers[&layer].visible, "a plain click hides the layer");
    assert_eq!(h.state().session.solo, None);
}

/// The mask thumbnail keeps the keyboard route from #771: Shift+F10 opens its menu, the arrow keys move focus into
/// it, Escape dismisses it and focus returns to the thumbnail
#[test]
fn focused_mask_thumbnail_opens_and_dismisses_its_menu_from_the_keyboard() {
    let (mut h, _) = harness();
    let thumbnail = mask_thumbnail_name("Masked fill");

    h.get_by_label(&thumbnail).focus();
    h.run_steps(SETTLE_FRAMES);
    assert!(h.get_by_label(&thumbnail).is_focused());

    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::F10);
    h.run_steps(SETTLE_FRAMES);
    assert!(h.query_by_label("Toggle mask").is_some(), "Shift+F10 opens the mask thumbnail's menu");
    // A menu opened from the keyboard takes the focus on its first item
    assert!(h.get_by_label("Toggle mask").is_focused(), "the menu opens with the focus on its first item");

    h.key_press(egui::Key::ArrowDown);
    h.run_steps(SETTLE_FRAMES);
    assert!(h.get_by_label("Invert mask background").is_focused(), "the arrow keys move the focus through the menu");

    h.key_press(egui::Key::Escape);
    h.run_steps(SETTLE_FRAMES);
    assert!(h.query_by_label("Toggle mask").is_none(), "Escape dismisses the menu");
    assert!(h.get_by_label(&thumbnail).is_focused(), "and the focus returns to the thumbnail");
}

/// The rows' list of the Layers panel, by its role and name
fn rows_view(h: &Harness<'_, TextureCraftApp>) -> egui::Rect {
    h.get_by(|node| matches!(node.role(), egui::accesskit::Role::List | egui::accesskit::Role::ListBox) && node.label().as_deref() == Some("Layers")).rect()
}

/// Whether the row of the layer `name` is drawn wholly inside the rows' list
fn row_in_view(h: &Harness<'_, TextureCraftApp>, name: &str) -> bool {
    let view = rows_view(h);
    super::query_layer_row(h, name).is_some_and(|row| view.contains_rect(row.rect()))
}

/// When the selection moves to a layer below the panel's visible rows (a pick on the mesh, a command), its row scrolls into view
#[test]
fn a_newly_selected_layer_out_of_view_scrolls_into_view() {
    let (mut h, _) = harness();
    for index in 0..20 {
        execute(&mut h.state_mut().session, "layer.add.fill", &json!({"name": format!("Filler {index}")})).unwrap();
    }
    h.run_steps(SETTLE_FRAMES);
    let bottom = h.state().session.doc.project.texture_sets[h.state().session.ts()].stack[0];
    let name = h.state().session.doc.project.layers[&bottom].name.clone();
    assert!(!row_in_view(&h, &name), "the bottom layer starts out of view");

    execute(&mut h.state_mut().session, "layer.select", &json!({"layer": bottom.0})).unwrap();
    h.run_steps(SETTLE_FRAMES);

    assert!(row_in_view(&h, &name), "its row is inside the panel");
}

/// The name the layer pictures' textures carry (their store's salt, `layers_panel::thumbs::thumbnails`)
const LAYER_PICTURES: &str = "texturecraft.layer-pictures";

/// Every painted mesh of the last frame, folded groups flattened, as its texture and bounds
fn painted_meshes(h: &Harness<'_, TextureCraftApp>) -> Vec<(egui::TextureId, egui::Rect)> {
    fn flatten(shape: &egui::Shape, out: &mut Vec<(egui::TextureId, egui::Rect)>) {
        match shape {
            egui::Shape::Vec(inner) => inner.iter().for_each(|shape| flatten(shape, out)),
            egui::Shape::Mesh(mesh) => out.push((mesh.texture_id, mesh.calc_bounds())),
            _ => {}
        }
    }
    let mut out = Vec::new();
    h.output().shapes.iter().for_each(|clipped| flatten(&clipped.shape, &mut out));
    out
}

/// Whether a layer picture is painted centred inside `rect`
fn picture_in(h: &Harness<'_, TextureCraftApp>, rect: egui::Rect) -> bool {
    let textures = h.ctx.tex_manager();
    let textures = textures.read();
    painted_meshes(h)
        .into_iter()
        .any(|(texture, bounds)| rect.contains(bounds.center()) && textures.meta(texture).is_some_and(|meta| meta.name.contains(LAYER_PICTURES)))
}

/// The layer's content and mask thumbnails and its open effect row get their pictures from the worker
#[test]
fn visible_rows_get_their_thumbnails() {
    let (mut h, _) = harness();
    click_selected_content_thumbnail(&mut h);
    let arrived = |h: &Harness<'_, TextureCraftApp>| {
        let content = h.get_by_label(&content_thumbnail_name("Masked fill")).rect();
        let mask = h.get_by_label(&mask_thumbnail_name("Masked fill")).rect();
        let effect = super::layer_row(h, "Effect A").rect();
        [content, mask, effect].into_iter().all(|rect| picture_in(h, rect))
    };
    let started = std::time::Instant::now();
    while !arrived(&h) {
        assert!(started.elapsed().as_secs() < 60, "thumbnails never arrived");
        h.run_steps(1);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// A layer whose name, or an effect whose name, is too long for the Layers panel of a 1280 x 800 window
fn narrow_harness(effect: Option<&str>, layer_name: &str) -> Harness<'static, TextureCraftApp> {
    let mut session = texturecraft_engine::sample_session(256, 64).unwrap();
    let layer = id(execute(&mut session, "layer.add.fill", &json!({"color": "#336699"})).unwrap(), "layer");
    execute(&mut session, "layer.rename", &json!({"layer": layer, "name": layer_name})).unwrap();
    if let Some(name) = effect {
        execute(&mut session, "effect.add.filter", &json!({"target": "content", "filter": "invert", "name": name})).unwrap();
    }
    execute(&mut session, "layer.select", &json!({"layer": layer})).unwrap();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1280.0, 800.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    h.state_mut().ui.prefs.language = "en".into();
    h.run_steps(4);
    h
}

/// Every painted text of the last frame, folded groups flattened, with where it is painted
fn painted_texts(h: &Harness<'_, TextureCraftApp>) -> Vec<(String, egui::Rect)> {
    fn flatten(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
        match shape {
            egui::Shape::Vec(inner) => inner.iter().for_each(|shape| flatten(shape, out)),
            egui::Shape::Text(text) => out.push((text.galley.text().to_owned(), text.visual_bounding_rect())),
            _ => {}
        }
    }
    let mut out = Vec::new();
    h.output().shapes.iter().for_each(|clipped| flatten(&clipped.shape, &mut out));
    out
}

/// Frames for a tooltip to appear under a resting pointer
const TOOLTIP_FRAMES: usize = 60;

/// Where the name `full` is painted cut short; panics when it is painted whole or not at all
fn cut_short(h: &Harness<'_, TextureCraftApp>, full: &str) -> egui::Rect {
    let texts = painted_texts(h);
    assert!(!texts.iter().any(|(text, _)| text.contains(full)), "the name is cut short in the row");
    texts
        .into_iter()
        .find(|(text, _)| {
            // Cut at the end ("Weathered pa…") or, as the framework's layer rows do, in the middle ("Weathered pa…ges")
            let Some((head, tail)) = text.split_once('…') else { return false };
            let (head, tail) = (head.trim_end(), tail.trim_start());
            head.chars().count() >= 4 && full.starts_with(head) && full.ends_with(tail)
        })
        .map(|(_, rect)| rect)
        .unwrap_or_else(|| panic!("the row paints the start of {full}"))
}

/// Rest the pointer on `at` and tell whether the whole of `full` is painted then
fn shows_in_full_on_hover(h: &mut Harness<'_, TextureCraftApp>, at: egui::Pos2, full: &str) -> bool {
    h.hover_at(at);
    h.run_steps(TOOLTIP_FRAMES);
    painted_texts(h).iter().any(|(text, _)| text.contains(full))
}

// Long enough to be cut short in the narrow panel with any interface face (the craft-fonts faces or egui's own)
const LONG_NAME: &str = "Weathered painted steel plate with scratched edges, chipped rivets and long rust streaks along every seam";

#[test]
fn a_layer_name_cut_short_shows_in_full_on_hover() {
    let mut h = narrow_harness(None, LONG_NAME);
    let at = cut_short(&h, LONG_NAME).center();
    assert!(shows_in_full_on_hover(&mut h, at, LONG_NAME), "the tooltip carries the full name");
}

const LONG_EFFECT_NAME: &str = "Edge wear from curvature with dirt accumulation";

#[test]
fn an_effect_name_cut_short_shows_in_full_on_hover() {
    let mut h = narrow_harness(Some(LONG_EFFECT_NAME), "Fill");
    click_selected_content_thumbnail(&mut h);
    let at = cut_short(&h, LONG_EFFECT_NAME).center();
    assert!(shows_in_full_on_hover(&mut h, at, LONG_EFFECT_NAME), "the tooltip carries the full effect name");
}
