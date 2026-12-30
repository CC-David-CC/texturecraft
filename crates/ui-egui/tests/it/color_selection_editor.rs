//! The color selection in Properties: the ID Mask slot, output value, background, one row per ID color, remove, and the pick mode

use egui::accesskit::Role;
use egui::{Event, Modifiers, PointerButton, Pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::{Value, json};
use texturecraft_engine::core::{BakedMap, EffectKind, LayerId};
use texturecraft_engine::{StackTarget, ViewMode, execute};
use texturecraft_ui_egui::TextureCraftApp;

use crate::{BAKE_RESOLUTION, PROPERTIES_WINDOW, REDRAW_FRAMES, SETTLE_FRAMES, STARTUP_FRAMES, TEXTURE_RESOLUTION};

const FIRST: [f32; 3] = [200.0 / 255.0, 0.0, 0.0];
const SECOND: [f32; 3] = [10.0 / 255.0, 1.0, 0.0];
const THIRD: [f32; 3] = [30.0 / 255.0, 0.0, 1.0];
const ID_PART: [u8; 3] = [90, 160, 220];

/// The Colors band's button that starts a pick
const PICK_COLOR: &str = "Pick color";

/// An ID map of one color, as a PNG
fn id_map_png() -> Vec<u8> {
    let [red, green, blue] = ID_PART;
    let image = image::RgbaImage::from_pixel(4, 4, image::Rgba([red, green, blue, 255]));
    let mut bytes = Vec::new();
    image.write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png).unwrap();
    bytes
}

/// A selected color selection of three colors on a fill layer's mask
fn color_selection_session(with_id_map: bool) -> (texturecraft_engine::Session, LayerId) {
    let mut session = texturecraft_engine::sample_session(TEXTURE_RESOLUTION, BAKE_RESOLUTION).unwrap();
    if with_id_map {
        let image = session.import_resource_bytes("id.png", id_map_png()).unwrap();
        execute(&mut session, "textureSet.meshMap.set", &json!({"map": "id", "image": image})).unwrap();
    } else {
        // The sample bakes an ID map with the others
        execute(&mut session, "textureSet.meshMap.clear", &json!({"map": "id"})).unwrap();
    }

    let layer = LayerId(execute(&mut session, "layer.add.fill", &Value::Null).unwrap()["layer"].as_u64().unwrap());
    execute(&mut session, "mask.add.colorSelection", &Value::Null).unwrap();
    let effect = session.doc.project.layer(layer).unwrap().mask.as_ref().unwrap().effects[0].id;
    execute(&mut session, "effect.set", &json!({"effect": effect.0, "colors": [FIRST, SECOND, THIRD]})).unwrap();
    session.target = StackTarget::Effect(effect);
    (session, effect)
}

fn app_with_color_selection(with_id_map: bool) -> (Harness<'static, TextureCraftApp>, LayerId) {
    let (session, effect) = color_selection_session(with_id_map);
    let mut harness = Harness::builder()
        .with_size(PROPERTIES_WINDOW)
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    harness.run_steps(STARTUP_FRAMES);
    (harness, effect)
}

fn colors(harness: &Harness<'_, TextureCraftApp>, effect: LayerId) -> Vec<[f32; 3]> {
    match &harness.state().session.doc.project.effect(effect).unwrap().1.kind {
        EffectKind::ColorSelection(selection) => selection.colors.clone(),
        other => panic!("not a color selection: {other:?}"),
    }
}

fn click_at(harness: &mut Harness<'_, TextureCraftApp>, position: Pos2) {
    harness.event(Event::PointerMoved(position));
    harness.run_steps(1);
    harness.event(Event::PointerButton { pos: position, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    harness.run_steps(1);
    harness.event(Event::PointerButton { pos: position, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    harness.run_steps(SETTLE_FRAMES);
}

/// Whether the pointer is the eyedropper: the cursor the last pass settled on
fn pointer_is_eyedropper(harness: &Harness<'_, TextureCraftApp>) -> bool {
    craft::ui::runtime::cursor::current(&harness.ctx) == Some(craft::color_ui::ui::eyedropper_cursor().into())
}

/// The accessible name of `color`'s row button `action` ("Pick color" on the swatch, "Remove" on the ×)
fn row_label(action: &str, color: [f32; 3]) -> String {
    let [red, green, blue] = color.map(|value| (value * 255.0).round() as u8);
    format!("{action} R {red} G {green} B {blue}")
}

#[test]
fn pick_mode_shows_the_id_map_and_a_click_on_the_mesh_adds_its_color() {
    let (mut harness, effect) = app_with_color_selection(true);
    harness.get_by_label(PICK_COLOR).click();
    harness.run_steps(SETTLE_FRAMES);

    assert!(harness.state().picking_id_color.is_some_and(|pick| pick.effect == effect && pick.index.is_none()));
    assert_eq!(harness.state().session.view, ViewMode::MeshMap(BakedMap::Id));

    let center = harness.state().viewport_rect.center();
    harness.event(Event::PointerMoved(center));
    harness.run_steps(2);

    assert!(pointer_is_eyedropper(&harness), "the pointer is an eyedropper");

    click_at(&mut harness, center);

    let picked = colors(&harness, effect);
    assert_eq!(picked.len(), 4, "the click adds a row");
    assert_eq!(picked[3], ID_PART.map(|channel| channel as f32 / 255.0));
    assert!(harness.state().picking_id_color.is_none(), "one click ends pick mode");
    assert_eq!(harness.state().session.view, ViewMode::Material, "the earlier view comes back");
}

#[test]
fn without_an_id_map_picking_is_off() {
    let (mut harness, effect) = app_with_color_selection(false);
    harness.get_by_label(PICK_COLOR).click();
    harness.run_steps(SETTLE_FRAMES);
    let repick = row_button(&harness, FIRST, "Pick color");
    click_at(&mut harness, repick);

    assert!(harness.state().picking_id_color.is_none());
    assert_eq!(colors(&harness, effect).len(), 3);
}

/// The point of `color`'s row part `action`: the remove part by its own name, the repick by the thumb at the row's start
fn row_button(harness: &Harness<'_, TextureCraftApp>, color: [f32; 3], action: &str) -> Pos2 {
    let row = harness.get_by_label(&row_label(action, color)).rect();
    if action == "Remove" { row.center() } else { egui::pos2(row.left() + row.height() / 2.0, row.center().y) }
}

#[test]
fn removing_a_row_cancels_a_pending_replacement() {
    let (mut harness, effect) = app_with_color_selection(true);
    let repick = row_button(&harness, SECOND, "Pick color");
    click_at(&mut harness, repick);

    assert_eq!(harness.state().picking_id_color.unwrap().index, Some(1));

    let remove = row_button(&harness, FIRST, "Remove");
    click_at(&mut harness, remove);

    assert_eq!(colors(&harness, effect), vec![SECOND, THIRD]);
    assert!(harness.state().picking_id_color.is_none(), "removing a row must not leave a replacement targeting a different color");
    assert_eq!(harness.state().session.view, ViewMode::Material);
}

#[test]
fn escape_cancels_the_pick_without_editing_colors() {
    let (mut harness, effect) = app_with_color_selection(true);
    harness.get_by_label(PICK_COLOR).click();
    harness.run_steps(SETTLE_FRAMES);
    let history = harness.state().session.history_labels();

    harness.key_press(egui::Key::Escape);
    harness.run_steps(SETTLE_FRAMES);

    assert!(harness.state().picking_id_color.is_none());
    assert_eq!(harness.state().session.view, ViewMode::Material);
    assert_eq!(colors(&harness, effect), vec![FIRST, SECOND, THIRD]);
    assert_eq!(harness.state().session.history_labels(), history);
}

/// Whether the Log's rail flyout shows: its tab panel, which the flyout names after the panel
fn log_flyout_shows(harness: &Harness<'_, TextureCraftApp>) -> bool {
    let name = texturecraft_ui_egui::docking::Panel::Log.name();
    harness.query_all(egui_kittest::kittest::by().role(Role::TabPanel)).any(|group| group.accesskit_node().label().as_deref() == Some(name))
}

#[test]
fn escape_cancels_id_picking_with_a_hidden_rail_popup() {
    let (mut harness, effect) = app_with_color_selection(true);
    harness.get_by_label(PICK_COLOR).click();
    harness.run_steps(SETTLE_FRAMES);
    // The user opens the Log from its rail icon: a press leaves the focus where Tab hides the chrome
    crate::rail::click_rail(&mut harness, "Log");
    harness.run_steps(SETTLE_FRAMES);
    assert!(log_flyout_shows(&harness), "the rail icon opened the Log's flyout");
    harness.key_press(egui::Key::Tab);
    harness.run_steps(SETTLE_FRAMES);

    assert!(craft::ui::shell::chrome_state(&harness.ctx, egui::ViewportId::ROOT).chrome_hidden);
    assert!(!log_flyout_shows(&harness), "the flyout hides with the chrome");
    assert!(harness.state().picking_id_color.is_some());

    let history = harness.state().session.history_labels();

    harness.key_press(egui::Key::Escape);
    harness.run_steps(SETTLE_FRAMES);

    assert!(harness.state().picking_id_color.is_none(), "one Escape cancels ID picking despite the hidden popup");
    assert_eq!(harness.state().session.view, ViewMode::Material);
    assert_eq!(colors(&harness, effect), vec![FIRST, SECOND, THIRD]);
    assert_eq!(harness.state().session.history_labels(), history);
}

/// The drawn bounds of `node`, none for a node that draws nothing
fn drawn_bounds(node: &egui_kittest::Node<'_>) -> Option<egui::Rect> {
    let rect = node.accesskit_node().bounding_box()?;
    Some(egui::Rect::from_min_max(egui::pos2(rect.x0 as f32, rect.y0 as f32), egui::pos2(rect.x1 as f32, rect.y1 as f32)))
}

#[test]
fn picking_from_the_popup_closes_it_before_the_viewport_click() {
    use texturecraft_ui_egui::properties_popup::PropertiesPopup;

    let (mut harness, effect) = app_with_color_selection(true);
    let bounds = harness.state().viewport_rect;
    let at = bounds.center() - egui::vec2(100.0, 100.0);
    harness.state_mut().properties_popup = PropertiesPopup { open: true, at, bounds };
    harness.run_steps(REDRAW_FRAMES);

    // The popup's Pick color is the one nearest where the popup opened; the popup is the container that holds it. A
    // node with no bounds (a live region, a group that only names its children) draws nothing and is passed over
    let (button, button_rect) = harness
        .query_all_by_label(PICK_COLOR)
        .filter_map(|node| drawn_bounds(&node).map(|rect| (node, rect)))
        .min_by(|(_, a), (_, b)| a.min.distance(at).total_cmp(&b.min.distance(at)))
        .unwrap();
    let center = harness.state().viewport_rect.center();
    let mut container = button.parent();
    let popup = loop {
        let Some(node) = container else { panic!("the popup covers a point of the viewport") };
        if let Some(rect) = drawn_bounds(&node).filter(|rect| rect.contains(center)) {
            break rect;
        }
        container = node.parent();
    };
    let pick = button_rect.center();
    click_at(&mut harness, pick);

    assert!(harness.state().picking_id_color.is_some());
    assert!(popup.contains(center), "pick a point the popup would otherwise cover");

    click_at(&mut harness, center);

    assert_eq!(colors(&harness, effect).len(), 4, "the next viewport click must pick, even under the former popup");
    assert!(!harness.state().properties_popup.open);
}

#[test]
fn a_2d_pick_replaces_the_chosen_row_and_undo_restores_it() {
    use texturecraft_ui_egui::state::ViewLayout;

    let (mut harness, effect) = app_with_color_selection(true);
    harness.state_mut().ui.layout = ViewLayout::Only3D;
    harness.run_steps(SETTLE_FRAMES);
    let center = harness.state().viewport_rect.center();
    harness.state_mut().ui.layout = ViewLayout::Only2D;
    harness.run_steps(SETTLE_FRAMES);
    let repick = row_button(&harness, SECOND, "Pick color");
    click_at(&mut harness, repick);
    click_at(&mut harness, center);

    assert_eq!(colors(&harness, effect), vec![FIRST, ID_PART.map(|channel| channel as f32 / 255.0), THIRD]);
    assert_eq!(harness.state().session.view, ViewMode::Material);
    assert!(!harness.state().session.stroke_active());

    harness.state_mut().session.undo().unwrap();

    assert_eq!(colors(&harness, effect), vec![FIRST, SECOND, THIRD]);
}

#[test]
fn deselection_cancels_picking_and_preserves_a_view_chosen_meanwhile() {
    let (mut harness, effect) = app_with_color_selection(true);
    harness.get_by_label(PICK_COLOR).click();
    harness.run_steps(SETTLE_FRAMES);
    execute(&mut harness.state_mut().session, "viewport.view", &json!({"mode": "uvChecker"})).unwrap();
    harness.state_mut().session.target = StackTarget::Content;
    harness.run_steps(SETTLE_FRAMES);

    assert!(harness.state().picking_id_color.is_none());
    assert_eq!(harness.state().session.view, ViewMode::UvChecker);
    assert_eq!(colors(&harness, effect), vec![FIRST, SECOND, THIRD]);
}

#[test]
fn removing_an_image_during_id_picking_falls_back_to_material() {
    let (mut harness, _) = app_with_color_selection(true);
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgba8(1, 1).write_to(&mut png, image::ImageFormat::Png).unwrap();
    let session = &mut harness.state_mut().session;
    let name = session.import_resource_bytes("preview.png", png.into_inner()).unwrap();
    execute(session, "viewport.view", &json!({"mode": "image", "image": name})).unwrap();
    harness.get_by_label(PICK_COLOR).click();
    harness.run_steps(3);

    assert_eq!(harness.state().session.view, ViewMode::MeshMap(BakedMap::Id));
    assert!(harness.state().picking_id_color.is_some());

    let app = harness.state_mut();
    execute(&mut app.session, "resource.remove", &json!({"name": name})).unwrap();
    texturecraft_ui_egui::id_color_pick::IdColorPick::end(app);

    assert_eq!(app.session.view, ViewMode::Material);
    assert!(app.picking_id_color.is_none());
}

#[test]
#[ignore = "requires a GPU adapter; set TC_UI_SNAPSHOTS to save the rendered views"]
fn color_selection_snapshots_and_quick_mask_pick() {
    let (session, _) = color_selection_session(true);
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 960.0))
        .with_pixels_per_point(1.0)
        .wgpu()
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|context| {
            let mut app = TextureCraftApp::new(context, session);
            app.ui.layout = texturecraft_ui_egui::state::ViewLayout::Only3D;
            app
        });
    let adapter = harness.state().render_state.as_ref().unwrap().adapter.get_info();
    eprintln!("Offscreen adapter: {adapter:?}");

    let save = |harness: &mut Harness<'_, TextureCraftApp>, name: &str| {
        harness.run_steps(8);
        let image = harness.render().unwrap();
        if let Some(directory) = std::env::var_os("TC_UI_SNAPSHOTS") {
            let path = std::path::Path::new(&directory).join(format!("{name}.png"));
            image.save(&path).unwrap();
            eprintln!("wrote {}", path.display());
        }
        image
    };

    save(&mut harness, "color-selection-editor");
    harness.get_by_label(PICK_COLOR).click();
    let center = harness.state().viewport_rect.center();
    harness.hover_at(center + egui::vec2(80.0, 0.0));
    let expected = save(&mut harness, "color-selection-picking");

    execute(&mut harness.state_mut().session, "viewport.quickMask", &json!({"enabled": true})).unwrap();
    execute(&mut harness.state_mut().session, "viewport.quickMask.edit", &json!({"editing": true})).unwrap();
    let with_quick_mask = save(&mut harness, "color-selection-picking-quick-mask");

    assert_eq!(
        with_quick_mask.get_pixel(center.x as u32, center.y as u32),
        expected.get_pixel(center.x as u32, center.y as u32),
        "picking must display the ID map while quick-mask editing is enabled"
    );

    click_at(&mut harness, center);

    assert!(harness.state().session.quick_mask.editing, "picking preserves quick-mask editing");

    save(&mut harness, "color-selection-quick-mask-restored");

    execute(&mut harness.state_mut().session, "viewport.quickMask.edit", &json!({"editing": false})).unwrap();
    harness.state_mut().ui.layout = texturecraft_ui_egui::state::ViewLayout::Only2D;
    harness.get_by_label(PICK_COLOR).click();
    save(&mut harness, "color-selection-picking-2d");
    click_at(&mut harness, center);

    assert!(harness.state().picking_id_color.is_none());

    execute(&mut harness.state_mut().session, "textureSet.meshMap.clear", &json!({"map": "id"})).unwrap();
    save(&mut harness, "color-selection-no-id-map");
}

fn selection(harness: &Harness<'_, TextureCraftApp>, effect: LayerId) -> texturecraft_engine::core::ColorSelection {
    match &harness.state().session.doc.project.effect(effect).unwrap().1.kind {
        EffectKind::ColorSelection(selection) => selection.clone(),
        other => panic!("not a color selection: {other:?}"),
    }
}

#[test]
fn the_id_mask_slot_picks_a_texture_and_its_x_goes_back_to_the_mesh_map() {
    let (mut session, effect) = color_selection_session(true);
    let texture = session.import_resource_bytes("parts.png", id_map_png()).unwrap();
    let mut harness = Harness::builder()
        .with_size(PROPERTIES_WINDOW)
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    harness.run_steps(STARTUP_FRAMES);

    harness.get_by_label("ID Mask").click();
    harness.run_steps(SETTLE_FRAMES);
    picker_tile(&harness, &texture).click();
    harness.run_steps(REDRAW_FRAMES);

    assert_eq!(selection(&harness, effect).id_map.as_deref(), Some(texture.as_str()));

    let clear = harness.get_by_role_and_label(Role::Button, "Clear").rect().center();
    click_at(&mut harness, clear);

    assert_eq!(selection(&harness, effect).id_map, None);
    assert!(harness.query_by_role_and_label(Role::Button, "Clear").is_none(), "the mesh map has no ×");
}

/// The open ID Mask picker's tile `label`: the picker's popover draws after the panels, so its tile is the last list
/// item of that name (the Assets panel may list the same image)
fn picker_tile<'h>(harness: &'h Harness<'_, TextureCraftApp>, label: &'h str) -> egui_kittest::Node<'h> {
    harness.get_all_by_role_and_label(Role::ListItem, label).last().unwrap_or_else(|| panic!("no picker tile {label}"))
}

/// Whether the ID Mask picker's tile `label` shows as the current one: the picker's selection
fn tile_is_current(harness: &Harness<'_, TextureCraftApp>, label: &str) -> bool {
    picker_tile(harness, label).accesskit_node().is_selected() == Some(true)
}

#[test]
fn reading_the_mesh_map_shows_no_tile_as_the_current_id_mask() {
    let (mut session, effect) = color_selection_session(true);
    let texture = session.import_resource_bytes("parts.png", id_map_png()).unwrap();
    let mut harness = Harness::builder()
        .with_size(PROPERTIES_WINDOW)
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    harness.run_steps(STARTUP_FRAMES);

    assert_eq!(selection(&harness, effect).id_map, None, "the selection reads the ID mesh map");

    harness.get_by_label("ID Mask").click();
    harness.run_steps(SETTLE_FRAMES);

    assert!(!tile_is_current(&harness, "Import..."), "Import... is an action, not the map read");
    assert!(!tile_is_current(&harness, &texture));

    picker_tile(&harness, &texture).click();
    harness.run_steps(REDRAW_FRAMES);
    harness.get_by_label("ID Mask").click();
    harness.run_steps(SETTLE_FRAMES);

    assert!(tile_is_current(&harness, &texture), "a chosen texture is the current tile");
    assert!(!tile_is_current(&harness, "Import..."));
}

#[test]
fn a_hand_picked_id_mask_picks_without_a_bake() {
    let (mut session, effect) = color_selection_session(false);
    session.doc.baked.clear();
    let texture = session.import_resource_bytes("parts.png", id_map_png()).unwrap();
    execute(&mut session, "effect.set", &json!({"effect": effect.0, "idMap": texture})).unwrap();
    let mut harness = Harness::builder()
        .with_size(PROPERTIES_WINDOW)
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    harness.run_steps(STARTUP_FRAMES);

    harness.get_by_label(PICK_COLOR).click();
    harness.run_steps(SETTLE_FRAMES);

    assert!(harness.state().picking_id_color.is_some_and(|pick| pick.effect == effect), "Pick color starts picking with no bake");

    let center = harness.state().viewport_rect.center();
    click_at(&mut harness, center);

    let picked = colors(&harness, effect);
    assert_eq!(picked.len(), 4, "the click adds a row");
    assert_eq!(picked[3], ID_PART.map(|channel| channel as f32 / 255.0), "read from the chosen image");
}

#[test]
fn clearing_the_only_id_mask_ends_a_waiting_pick() {
    let (mut session, effect) = color_selection_session(false);
    session.doc.baked.clear();
    let texture = session.import_resource_bytes("parts.png", id_map_png()).unwrap();
    execute(&mut session, "effect.set", &json!({"effect": effect.0, "idMap": texture})).unwrap();
    let mut harness = Harness::builder()
        .with_size(PROPERTIES_WINDOW)
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    harness.run_steps(STARTUP_FRAMES);
    harness.get_by_label(PICK_COLOR).click();
    harness.run_steps(SETTLE_FRAMES);

    assert!(harness.state().picking_id_color.is_some(), "the pick waits");

    let clear = harness.get_by_role_and_label(Role::Button, "Clear").rect().center();
    click_at(&mut harness, clear);

    assert_eq!(selection(&harness, effect).id_map, None);
    assert!(harness.state().picking_id_color.is_none(), "with no ID map left the pick ends");
    assert_eq!(harness.state().session.view, ViewMode::Material, "and the earlier view comes back");
}
