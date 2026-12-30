//! The Assets panel: the type row, breadcrumb, side panes and saved searches

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use texturecraft_engine::brush_preset_cmds::UserBrush;
use texturecraft_engine::materials::{MATERIALS, SmartMaterial};
use texturecraft_engine::smart_masks::SMART_MASKS;
use texturecraft_ui_egui::TextureCraftApp;

/// The reference's capture window
const REFERENCE_WINDOW: egui::Vec2 = egui::vec2(1920.0, 1032.0);
/// The types' positions in the shelf's type row (its table is crate-private)
const MATERIALS_TYPE: usize = 0;
const SMART_MASKS_TYPE: usize = 2;
const BRUSHES_TYPE: usize = 4;
/// The type row with no type picked: every type shows
const EVERY_TYPE: usize = 8;

/// The sample project with the shelf on the Materials type
fn shelf(size: egui::Vec2) -> Harness<'static, TextureCraftApp> {
    let session = texturecraft_engine::sample_session(256, 64).unwrap();
    let mut harness = Harness::builder()
        .with_size(size)
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    harness.state_mut().ui.shelf_tab = MATERIALS_TYPE;
    harness.run_steps(4);
    harness
}

/// The plain materials in the grid's order (by name)
fn plain_materials() -> Vec<&'static SmartMaterial> {
    let mut plain: Vec<_> = MATERIALS.iter().filter(|material| !material.smart).collect();
    plain.sort_by_key(|material| material.label.to_lowercase());
    plain
}

/// A clickable node labelled `label` (its tooltip, once shown, has the same label)
fn button<'a>(harness: &'a Harness<'_, TextureCraftApp>, label: &'a str) -> egui_kittest::Node<'a> {
    harness.get_all_by_label(label).next().unwrap_or_else(|| panic!("no {label}"))
}

#[test]
fn the_search_narrows_the_picked_type_and_greys_types_without_matches() {
    let mut harness = shelf(REFERENCE_WINDOW);
    let material = plain_materials().into_iter().find(|material| material.label.to_lowercase().contains("rust")).unwrap();
    let mask = SMART_MASKS.iter().find(|mask| mask.label.to_lowercase().contains("rust")).unwrap();
    harness.state_mut().ui.shelf_filter = "rust".into();
    harness.state_mut().ui.shelf_tab = SMART_MASKS_TYPE;
    harness.run_steps(3);

    assert!(harness.query_by_label(mask.label).is_some(), "the matching mask shows");
    assert!(harness.query_by_label(material.label).is_none(), "a matching material of another type does not");
    assert!(button(&harness, "Environments").accesskit_node().is_disabled(), "no environment matches");
    assert!(!button(&harness, "Materials").accesskit_node().is_disabled());

    button(&harness, "Materials").click();
    harness.run_steps(3);
    assert_eq!(harness.state().ui.shelf_filter, "rust", "picking a type keeps the search");
    assert!(harness.query_by_label(material.label).is_some());
}

#[test]
fn unavailable_project_images_do_not_make_textures_match() {
    let mut harness = shelf(REFERENCE_WINDOW);
    harness.state_mut().session.doc.resources.insert("unavailable-preview.png".into(), vec![0].into());
    harness.state_mut().ui.shelf_filter = "unavailable-preview.png".into();
    harness.run_steps(3);

    assert!(button(&harness, "Textures").accesskit_node().is_disabled());
    assert!(harness.query_by_label("unavailable-preview.png").is_none());
}

#[test]
fn the_breadcrumb_level_menus_pick_a_library_then_a_folder() {
    let mut harness = shelf(REFERENCE_WINDOW);
    let material = plain_materials()[0].label;

    // Level 0 lists the libraries: the level button after the last crumb browses inside it
    button(&harness, "Browse inside All libraries").click();
    harness.run_steps(2);
    for library in ["Project", "Starter assets", "Your assets"] {
        assert!(harness.query_by_label(library).is_some(), "the level-0 menu offers {library}");
    }
    harness.get_all_by_label("Starter assets").last().unwrap().click();
    harness.run_steps(3);
    assert_eq!(harness.state().ui.shelf_path, ["starter"]);

    // Level 1 lists the folders inside the library
    button(&harness, "Browse inside Starter assets").click();
    harness.run_steps(2);
    harness.get_all_by_label("Brushes").last().unwrap().click();
    harness.run_steps(3);

    assert_eq!(harness.state().ui.shelf_path, ["starter", "Brushes"]);
    assert!(harness.query_by_label(material).is_none(), "the Brushes folder holds no material");
}

#[test]
fn the_thumbnail_size_menu_switches_to_the_list() {
    let mut harness = shelf(REFERENCE_WINDOW);
    let material = plain_materials()[0].label;
    let tile = harness.get_by_label(material).rect();

    button(&harness, "Thumbnail size").click();
    harness.run_steps(2);
    harness.get_all_by_label("List").last().unwrap().click();
    harness.run_steps(3);

    assert_eq!(harness.state().ui.shelf_view, texturecraft_ui_egui::shelf_view::ShelfView::List);
    let row = harness.get_by_label(material).rect();
    assert!(row.width() > tile.width(), "a list row spans the grid, wider than the tile it replaces");
}

#[test]
fn a_saved_search_restores_its_query() {
    let mut harness = shelf(REFERENCE_WINDOW);
    button(&harness, "Saved searches").click();
    harness.state_mut().ui.shelf_filter = "rust".into();
    harness.run_steps(3);

    button(&harness, "Save the current search").click();
    harness.run_steps(2);
    assert_eq!(harness.state().ui.shelf_saved_searches.len(), 1);
    harness.state_mut().ui.shelf_filter.clear();
    harness.run_steps(2);

    harness.get_by_label("rust").click();
    harness.run_steps(2);
    assert_eq!(harness.state().ui.shelf_filter, "rust");

    harness.get_by_label("rust").click_secondary();
    harness.run_steps(2);
    // The context menu opens last, so its Delete is the newest node with that label
    harness.get_all_by_label("Delete").last().unwrap().click();
    harness.run_steps(2);
    assert!(harness.state().ui.shelf_saved_searches.is_empty());
}

#[test]
fn brush_management_follows_the_shelf_type_folder_and_search() {
    let mut harness = shelf(REFERENCE_WINDOW);
    harness.state_mut().session.brush_presets.list.push(UserBrush { name: "Session brush".into(), brush: Default::default(), channels: None, file: None });
    harness.state_mut().ui.shelf_tab = BRUSHES_TYPE;
    harness.run_steps(3);

    assert!(harness.query_by_label("Save current brush").is_some());
    assert!(harness.query_by_role_and_label(egui::Role::List, "My brushes").is_some());

    harness.state_mut().ui.shelf_filter = "no matching brush".into();
    harness.run_steps(2);
    assert!(harness.query_by_label("Save current brush").is_none());

    harness.state_mut().ui.shelf_filter.clear();
    harness.state_mut().ui.shelf_path = vec!["starter".into(), "Brushes".into()];
    harness.run_steps(2);
    assert!(harness.query_by_label("Save current brush").is_none());

    harness.state_mut().ui.shelf_path = vec!["user".into(), "Brushes".into()];
    harness.run_steps(2);
    assert!(harness.query_by_label("Save current brush").is_some());

    harness.state_mut().ui.shelf_tab = MATERIALS_TYPE;
    harness.run_steps(2);
    assert!(harness.query_by_label("Save current brush").is_none());
}

/// The saved brush the My brushes list shows in the right-click test
const SAVED_BRUSH: &str = "Half size brush";

/// The My brushes row of `SAVED_BRUSH`
fn saved_brush_row<'a>(harness: &'a Harness<'_, TextureCraftApp>) -> egui_kittest::Node<'a> {
    let list = harness.get_by_role_and_label(egui::Role::List, "My brushes");
    list.get_all_by_label(SAVED_BRUSH).next().unwrap_or_else(|| panic!("no {SAVED_BRUSH} row"))
}

/// A right-click on a My brushes row opens the brush's menu and leaves the current brush as it was: only a primary
/// click loads a saved brush, as in production
#[test]
fn a_right_click_on_a_saved_brush_opens_its_menu_without_loading_it() {
    let mut harness = shelf(REFERENCE_WINDOW);
    let current = harness.state().session.tool.brush.clone();
    let mut saved = current.clone();
    saved.size = current.size * 0.5;
    harness.state_mut().session.brush_presets.list.push(UserBrush { name: SAVED_BRUSH.into(), brush: saved, channels: None, file: None });
    harness.state_mut().ui.shelf_tab = BRUSHES_TYPE;
    harness.run_steps(3);

    saved_brush_row(&harness).click_secondary();
    harness.run_steps(3);
    assert!(harness.query_by_label("Replace with the current brush").is_some(), "the right-click opens the brush's menu");
    assert_eq!(harness.state().session.tool.brush, current, "the right-click loads no brush");

    harness.key_press(egui::Key::Escape);
    harness.run_steps(3);
    saved_brush_row(&harness).click();
    harness.run_steps(3);
    assert_ne!(harness.state().session.tool.brush, current, "a primary click loads the brush");
}

#[test]
fn saved_smart_materials_keep_their_type_pickable_in_your_assets() {
    let mut harness = shelf(REFERENCE_WINDOW);
    harness.state_mut().library = Some(vec![std::path::PathBuf::from("Mine.tcmat")]);
    harness.state_mut().ui.shelf_path = vec!["user".into()];
    harness.state_mut().ui.shelf_tab = BRUSHES_TYPE;
    harness.run_steps(3);

    assert!(!button(&harness, "Smart materials").accesskit_node().is_disabled(), "a saved smart material is in Your assets");
    assert!(button(&harness, "Materials").accesskit_node().is_disabled(), "no plain material is");
}

#[test]
fn the_favorites_search_shows_only_favorites_until_all_is_picked() {
    let plain = plain_materials();
    let (favorite, other) = (plain[1].label, plain[0].label);
    let mut harness = shelf(REFERENCE_WINDOW);
    // A saved brush, so the My brushes list has a row: a list with none shows nothing
    harness.state_mut().session.brush_presets.list.push(UserBrush { name: "Session brush".into(), brush: Default::default(), channels: None, file: None });
    harness.state_mut().ui.shelf_panes.saved_searches = true;
    harness.run_steps(3);
    crate::shelf_tile(&harness, favorite).click_secondary();
    harness.run_steps(3);
    button(&harness, "Add to favorites").click();
    harness.run_steps(3);

    button(&harness, "Favorites").click();
    harness.run_steps(3);

    assert!(crate::query_shelf_tile(&harness, favorite).is_some(), "the favorite shows");
    assert!(crate::query_shelf_tile(&harness, other).is_none(), "an asset that is no favorite is hidden");
    assert!(harness.query_by_role_and_label(egui::Role::List, "My brushes").is_none(), "the saved brushes list is no favorite either");

    button(&harness, "All").click();
    harness.run_steps(3);

    assert!(crate::query_shelf_tile(&harness, other).is_some(), "All shows every asset again");

    // The saved brushes list is under every type's tiles, in the grid's scroll: content out of view does not run, so the
    // user scrolls down to it
    let at = crate::shelf_tile(&harness, other).rect().center();
    harness.hover_at(at);
    harness.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -100_000.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: egui::Modifiers::NONE,
    });
    harness.run_steps(12);
    assert!(harness.query_by_role_and_label(egui::Role::List, "My brushes").is_some(), "All shows the saved brushes list again");
}

/// The shelf on the Materials type with the first plain material made a favorite through its menu
fn shelf_with_a_favorite(session: texturecraft_engine::Session) -> Harness<'static, TextureCraftApp> {
    let favorite = plain_materials()[0].label;
    let mut harness = Harness::builder()
        .with_size(REFERENCE_WINDOW)
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    harness.state_mut().ui.shelf_tab = MATERIALS_TYPE;
    harness.run_steps(4);
    button(&harness, favorite).click_secondary();
    harness.run_steps(3);
    button(&harness, "Add to favorites").click();
    harness.run_steps(3);
    harness
}

#[test]
fn a_search_saved_under_favorites_shows_only_favorites_again() {
    let mut harness = shelf_with_a_favorite(texturecraft_engine::sample_session(256, 64).unwrap());
    harness.state_mut().ui.shelf_panes.saved_searches = true;
    harness.run_steps(3);
    button(&harness, "Favorites").click();
    harness.run_steps(3);
    button(&harness, "Save the current search").click();
    harness.run_steps(2);
    button(&harness, "All").click();
    harness.run_steps(3);

    // The saved search lists below the fixed Favorites row, under the same name
    harness.get_all_by_label("Favorites").last().unwrap().click();
    harness.run_steps(3);

    assert_eq!(harness.state().ui.shelf_saved_searches.len(), 1);
    assert!(harness.state().ui.shelf_favorites_only, "the saved search shows only favorites, as when it was saved");
}

#[test]
fn hiding_non_applicable_folders_under_favorites_hides_the_folders_of_other_assets() {
    let mut session = texturecraft_engine::sample_session(256, 64).unwrap();
    let png = texturecraft_engine::formats::gray16_png(1, 1, [0.5].into_iter()).unwrap();
    session.import_resource_bytes("photo.png", png).unwrap();
    let mut harness = shelf_with_a_favorite(session);
    harness.state_mut().ui.shelf_tab = EVERY_TYPE;
    harness.state_mut().ui.shelf_favorites_only = true;
    harness.state_mut().ui.shelf_panes.filter_by_path = true;
    harness.state_mut().ui.shelf_panes.hide_non_applicable = true;
    harness.run_steps(4);

    assert!(harness.query_by_label("Starter assets").is_some(), "the favorite's library shows");
    assert!(harness.query_by_label("Project").is_none(), "the project image is no favorite, so its library hides");
}
