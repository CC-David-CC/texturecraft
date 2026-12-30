//! An asset tile's right-click menu: the info block says what the asset is, and its rows act on it

use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use texturecraft_engine::materials::MATERIALS;
use texturecraft_ui_egui::TextureCraftApp;

/// The types' positions in the shelf's type row (its table is crate-private)
const MATERIALS_TYPE: usize = 0;
const BRUSHES_TYPE: usize = 4;
const TEXTURES_TYPE: usize = 6;

/// The sample project with the shelf on type `tab`
fn shelf(tab: usize) -> Harness<'static, TextureCraftApp> {
    let session = texturecraft_engine::sample_session(256, 64).unwrap();
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 960.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    harness.state_mut().ui.shelf_tab = tab;
    harness.run_steps(4);
    harness
}

fn right_click(harness: &mut Harness<'_, TextureCraftApp>, label: &str) {
    crate::shelf_tile(harness, label).click_secondary();
    harness.run_steps(3);
}

/// Answers the file pick the app is waiting for with `files`, as a user choosing them in the dialog
fn answer_pick(harness: &mut Harness<'_, TextureCraftApp>, files: &[std::path::PathBuf]) {
    let ctx = harness.ctx.clone();
    texturecraft_ui_egui::control::handle(harness.state_mut(), &ctx, "ui.pick", &json!({"files": files}));
    harness.run_steps(4);
}

#[test]
fn export_resource_writes_the_image_as_imported() {
    let mut harness = shelf(TEXTURES_TYPE);
    let mut bytes = Vec::new();
    image::RgbaImage::from_pixel(4, 4, image::Rgba([180, 90, 40, 255])).write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png).unwrap();
    let name = harness.state_mut().session.import_resource_bytes("plate.png", bytes.clone()).unwrap();
    harness.run_steps(3);
    let dir = super::temp_dir::TempDir::new("shelf-export-resource");
    let target = dir.join("exported.png");

    right_click(&mut harness, &name);
    harness.get_by_label("Export resource...").click();
    harness.run_steps(4);
    answer_pick(&mut harness, std::slice::from_ref(&target));

    assert_eq!(std::fs::read(&target).unwrap(), bytes, "the exported file is the resource's own bytes");
}

fn preset_names(harness: &Harness<'_, TextureCraftApp>) -> Vec<String> {
    harness.state().session.brush_presets.list.iter().map(|preset| preset.name.clone()).collect()
}

/// Selects the menu's Name field text and types `text`
fn type_name(harness: &mut Harness<'_, TextureCraftApp>, text: &str) {
    harness.get_by_role_and_label(egui::Role::TextInput, "Name").click();
    harness.run_steps(3);
    harness.key_press_modifiers(Modifiers::COMMAND, Key::A);
    harness.event(egui::Event::Text(text.into()));
    harness.run_steps(3);
}

#[test]
fn a_saved_brush_name_field_renames_on_enter_and_not_on_escape() {
    let dir = super::temp_dir::TempDir::new("shelf-rename-brush");
    let mut harness = shelf(BRUSHES_TYPE);
    harness.state_mut().session.brush_presets.dir = Some(dir.to_path_buf());

    // Keep the saved brush in view at the beginning of the sorted grid
    texturecraft_engine::execute(&mut harness.state_mut().session, "brush.preset.store", &json!({"name": "Aa ink"})).unwrap();
    harness.run_steps(3);

    right_click(&mut harness, "Aa ink");
    type_name(&mut harness, "Never applied");
    harness.key_press(Key::Escape);
    harness.run_steps(3);

    assert_eq!(preset_names(&harness), ["Aa ink"], "Escape keeps the name");

    right_click(&mut harness, "Aa ink");
    type_name(&mut harness, "Aa pen");
    harness.key_press(Key::Enter);
    harness.run_steps(3);

    assert_eq!(preset_names(&harness), ["Aa pen"], "Enter renames the brush");
}

#[test]
fn a_project_image_menu_renames_it_keeping_its_star_and_greys_reload_without_a_file() {
    let mut harness = shelf(TEXTURES_TYPE);
    let mut bytes = Vec::new();
    image::RgbaImage::from_pixel(4, 4, image::Rgba([180, 90, 40, 255])).write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png).unwrap();
    let name = harness.state_mut().session.import_resource_bytes("plate.png", bytes).unwrap();
    harness.run_steps(3);
    pick_from_menu(&mut harness, &name, "Add to favorites");

    right_click(&mut harness, &name);
    assert!(harness.get_by_label("Reload").accesskit_node().is_disabled(), "an image not imported from a file can't reload");
    type_name(&mut harness, "stone");
    harness.key_press(Key::Enter);
    harness.run_steps(3);

    let resources = &harness.state().session.doc.resources;
    assert!(resources.contains_key("stone.png") && !resources.contains_key(&name), "Enter renames the image, keeping its extension");
    let favorites: Vec<&str> = harness.state().ui.shelf_favorites.iter().map(|favorite| favorite.id.as_str()).collect();
    assert_eq!(favorites, ["stone.png"], "the star follows the rename");
}

/// Whether the tile `first` comes before the tile `second` in the grid (rows top to bottom, each left to right)
fn comes_before(harness: &Harness<'_, TextureCraftApp>, first: &str, second: &str) -> bool {
    let place = |label: &str| {
        let rect = crate::shelf_tile(harness, label).rect();
        (rect.top(), rect.left())
    };
    place(first) < place(second)
}

fn pick_from_menu(harness: &mut Harness<'_, TextureCraftApp>, tile: &str, row: &str) {
    right_click(harness, tile);
    harness.get_by_label(row).click();
    harness.run_steps(3);
}

#[test]
fn favorites_come_first_newest_first_with_a_star_until_removed() {
    let mut plain: Vec<_> = MATERIALS.iter().filter(|material| !material.smart).collect();
    plain.sort_by_key(|material| material.label.to_lowercase());
    let (first, second, third) = (plain[0].label, plain[1].label, plain[2].label);
    let mut harness = shelf(MATERIALS_TYPE);

    pick_from_menu(&mut harness, third, "Add to favorites");
    pick_from_menu(&mut harness, second, "Add to favorites");

    assert!(comes_before(&harness, second, third) && comes_before(&harness, third, first), "favorites first, the newest first");
    let names = |label: &str| crate::shelf_tile(&harness, label).accesskit_node().label().unwrap_or_default();
    assert!(names(second).contains("Favorite"), "the star is announced with the tile's name");
    assert!(!names(first).contains("Favorite"));

    pick_from_menu(&mut harness, second, "Remove from favorites");

    assert!(comes_before(&harness, first, second), "a removed favorite goes back to its place by name");
    assert!(comes_before(&harness, third, first), "the other favorite stays first");
}

#[test]
fn set_custom_preview_shows_a_picked_picture_until_removed() {
    let material = MATERIALS.iter().filter(|material| !material.smart).min_by_key(|material| material.label.to_lowercase()).unwrap();
    let mut harness = shelf(MATERIALS_TYPE);
    let dir = super::temp_dir::TempDir::new("shelf-custom-preview");
    let picture = dir.join("preview.png");
    image::RgbaImage::from_pixel(8, 4, image::Rgba([40, 160, 90, 255])).save(&picture).unwrap();
    let not_a_picture = dir.join("notes.png");
    std::fs::write(&not_a_picture, b"not a picture").unwrap();
    let picked =
        |harness: &Harness<'_, TextureCraftApp>| harness.state().ui.shelf_custom_previews.iter().map(|preview| preview.file.clone()).collect::<Vec<_>>();

    pick_from_menu(&mut harness, material.label, "Set custom preview...");
    answer_pick(&mut harness, std::slice::from_ref(&picture));

    assert_eq!(picked(&harness), std::slice::from_ref(&picture), "the tile shows the picked picture");

    pick_from_menu(&mut harness, material.label, "Set custom preview...");
    answer_pick(&mut harness, &[not_a_picture]);

    assert_eq!(picked(&harness), [picture], "a file that isn't a picture leaves the preview as it was");

    pick_from_menu(&mut harness, material.label, "Remove custom preview");

    assert!(picked(&harness).is_empty(), "the tile shows its own thumbnail again");
    right_click(&mut harness, material.label);
    assert!(harness.query_by_label("Remove custom preview").is_none(), "only a tile with a custom preview offers to remove it");
}
