//! Export textures › a texture set's Output maps (texturecraft #670): a tick per map, its file
//! name pattern, and its own file type and bit depth.

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::state::{FileType, MapExport, SetExport};

use super::temp_dir::TempDir;

/// The Export textures window open on the first texture set's page
fn harness() -> Harness<'static, TextureCraftApp> {
    harness_at(egui::vec2(1600.0, 960.0))
}

fn harness_at(size: egui::Vec2) -> Harness<'static, TextureCraftApp> {
    let session = texturecraft_engine::sample_session(256, 64).unwrap();
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    h.state_mut().ui.prefs.language = "en".into();
    h.run_steps(4);
    h.state_mut().ui.windows.export = true;
    h.run_steps(4);
    // The window's set list row; its name cell carries the same name, and the dock's list comes first
    let name = h.state().session.doc.project.texture_sets[0].name.clone();
    h.get_all_by_role_and_label(egui::Role::ListItem, &name).last().unwrap().click();
    h.run_steps(4);
    h
}

fn click(h: &mut Harness<'_, TextureCraftApp>, label: &str) {
    h.get_all_by_label(label).last().unwrap_or_else(|| panic!("no {label}")).click();
    h.run_steps(4);
}

/// The number in "N textures selected for export"
fn selected(h: &Harness<'_, TextureCraftApp>) -> usize {
    (0..500).find(|n| h.query_by_label(&format!("{n} textures selected for export")).is_some()).expect("the footer count")
}

fn maps(h: &Harness<'_, TextureCraftApp>) -> std::collections::BTreeMap<usize, MapExport> {
    h.state().ui.export.sets.get(&0).map(|o| o.maps.clone()).unwrap_or_default()
}

/// The first texture set's planned files with the window's settings
fn plan(h: &mut Harness<'_, TextureCraftApp>) -> Vec<serde_json::Value> {
    let preset = h.state().ui.export.preset.clone();
    let v = texturecraft_engine::execute(&mut h.state_mut().session, "export.plan", &serde_json::json!({"preset": preset, "ts": 0})).unwrap();
    v.as_array().unwrap().clone()
}

#[test]
fn feedback_psd_preflight_keeps_map_controls_available() {
    let mut h = harness();
    let available = plan(&mut h).len();
    assert!(available >= 3);
    let preset = h.state().ui.export.preset.clone();
    let settings = &mut h.state_mut().ui.export;
    settings.format = "psd".into();
    settings.bit_depth = 16;
    settings.size = 8192;
    let params = serde_json::json!({"ts": 0, "preset": preset, "format": "psd", "bitDepth": 16, "size": 8192});

    let error = texturecraft_engine::execute(&mut h.state_mut().session, "export.plan", &params).unwrap_err();
    assert!(error.to_string().contains("2 GiB"), "{error}");
    h.run_steps(4);

    assert_eq!(h.get_all_by_label_contains("Enable override for map ").count(), available);
    let size = h.get_all_by_role(egui::Role::ComboBox).find(|combo| combo.value().as_deref() == Some("Export size")).expect("a map's size list");
    size.click();
    h.run_steps(4);
    click(&mut h, "128x128");

    assert!(maps(&h).values().any(|map| map.size == Some(128)));
    assert_eq!(h.state().ui.export.size, 8192);
}

#[test]
fn unticking_a_map_leaves_it_out_and_the_menu_ticks_all() {
    let mut h = harness();
    let before = selected(&h);
    let rows = plan(&mut h).len();

    // The window comes last, and its map rows last in it
    let boxes = h.get_all_by_role(egui::Role::CheckBox).count();
    h.get_all_by_role(egui::Role::CheckBox).nth(boxes - rows).unwrap().click();
    h.run_steps(4);

    assert_eq!(selected(&h), before - 1);
    assert_eq!(maps(&h).values().filter(|m| !m.enabled).count(), 1);

    click(&mut h, "Output maps menu");
    click(&mut h, "Uncheck all");

    assert_eq!(selected(&h), before - rows);
    click(&mut h, "Output maps menu");
    click(&mut h, "Invert all");

    assert_eq!(selected(&h), before);
    assert!(!h.state().ui.export.sets.contains_key(&0), "nothing left to remember");

    click(&mut h, "Output maps menu");
    click(&mut h, "Uncheck all");
    click(&mut h, "Include all");

    assert_eq!(selected(&h), before, "Include all ticks the output maps too");
}

#[test]
fn a_map_override_sets_its_own_file_type_and_marks_the_set() {
    let mut h = harness();
    let rows = plan(&mut h).len();
    let pencils = |h: &Harness<'_, TextureCraftApp>| {
        h.get_all_by_role(egui::Role::Button)
            .filter(|node| node.accesskit_node().label().is_some_and(|name| name.starts_with("Enable override for map ")))
            .count()
    };
    assert_eq!(pencils(&h), rows, "a pencil per map row");

    h.get_all_by_role(egui::Role::Button)
        .find(|node| node.accesskit_node().label().is_some_and(|name| name.starts_with("Enable override for map ")))
        .expect("the first map's pencil")
        .click();
    h.run_steps(4);
    let map_overrides = maps(&h);

    assert_eq!(map_overrides.values().filter(|map| map.file_type.is_some()).count(), 1, "the pencil overrides its own map: {map_overrides:?}");

    click(&mut h, "Output maps menu");
    click(&mut h, "Override every item");

    assert_eq!(maps(&h).values().filter(|map_overrides| map_overrides.file_type.is_some()).count(), rows);
    click(&mut h, "Output maps menu");
    click(&mut h, "Clear all overrides");

    assert!(maps(&h).is_empty());
}

#[test]
fn export_writes_a_map_with_its_own_file_type() {
    let mut h = harness();
    let first = plan(&mut h)[0]["map"].as_u64().unwrap() as usize;
    let dir = TempDir::new("export-map-overrides");
    let template = h.state().ui.export.preset.clone();
    let mut overrides = SetExport { maps_template: template, ..SetExport::default() };
    overrides.maps.insert(first, MapExport { enabled: true, file_type: Some(FileType { format: "targa".into(), bit_depth: 8, dithering: false }), size: None });
    let export = &mut h.state_mut().ui.export;
    export.dir = dir.display().to_string();
    export.sets.insert(0, overrides);
    export.skip = (1..32).collect();
    h.run_steps(3);
    click(&mut h, "Export");

    // The export writes a texture set per frame
    for _ in 0..64 {
        if h.state().ui.export.job.is_none() {
            break;
        }

        h.run_steps(1);
    }
    h.run_steps(2);
    let names: Vec<String> = std::fs::read_dir(&*dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();

    assert_eq!(names.iter().filter(|n| n.ends_with(".tga")).count(), 1, "{names:?}");
}

#[test]
fn a_map_the_template_no_longer_has_is_ignored() {
    let mut h = harness();
    let before = selected(&h);
    let template = h.state().ui.export.preset.clone();
    let mut overrides = SetExport { maps_template: template, ..SetExport::default() };
    overrides.maps.insert(999, MapExport { enabled: false, file_type: None, size: None });
    h.state_mut().ui.export.sets.insert(0, overrides);
    h.run_steps(3);

    assert_eq!(selected(&h), before, "the export still plans every file");
}

#[test]
fn a_map_picks_its_own_size_and_the_export_writes_it_at_that_size() {
    let mut h = harness();
    let expected = plan(&mut h);
    let first = expected[0]["map"].as_u64().unwrap() as usize;
    let combo = h.get_all_by_role(egui::Role::ComboBox).find(|combo| combo.value().as_deref() == Some("Export size")).expect("a map's size list");
    combo.click();
    h.run_steps(4);
    click(&mut h, "128x128");

    assert_eq!(maps(&h).get(&first).and_then(|map| map.size), Some(128), "{:?}", maps(&h));

    let dir = TempDir::new("export-map-sizes");
    let set_count = h.state().session.set_count();
    let export = &mut h.state_mut().ui.export;
    export.dir = dir.display().to_string();
    export.skip = (1..set_count).collect();
    h.run_steps(3);
    click(&mut h, "Export");
    for _ in 0..64 {
        if h.state().ui.export.job.is_none() {
            break;
        }

        h.run_steps(1);
    }
    h.run_steps(2);

    assert_eq!(std::fs::read_dir(&*dir).unwrap().count(), expected.len());
    for file in expected {
        let path = dir.join(file["file"].as_str().unwrap());
        let side = if file["map"].as_u64().unwrap() as usize == first { 128 } else { 256 };

        assert_eq!(image::image_dimensions(&path).unwrap(), (side, side), "{}", path.display());
    }
}

/// Two rows whose own file type has one bit depth each show their own greyed bit depth list: a list per row, each its
/// own node (main's rows once shared one id, so the second list was lost).
#[test]
fn rows_with_a_one_depth_file_type_each_have_their_own_bit_depth_list() {
    let mut h = harness();
    let depth_lists = |h: &Harness<'_, TextureCraftApp>| {
        let lists = h.get_all_by_role(egui::Role::ComboBox).filter(|node| node.accesskit_node().label().is_some_and(|label| label.starts_with("Bit depth")));
        lists.map(|node| (node.accesskit_node().id(), node.accesskit_node().is_disabled())).collect::<Vec<_>>()
    };
    let before = depth_lists(&h);
    let rows: Vec<usize> = plan(&mut h).iter().take(2).map(|file| file["map"].as_u64().unwrap() as usize).collect();
    let template = h.state().ui.export.preset.clone();
    let mut overrides = SetExport { maps_template: template, ..SetExport::default() };
    for map in &rows {
        let file_type = FileType { format: "hdr".into(), bit_depth: 32, dithering: false };
        overrides.maps.insert(*map, MapExport { enabled: true, file_type: Some(file_type), size: None });
    }
    h.state_mut().ui.export.sets.insert(0, overrides);
    h.run_steps(4);

    let added: Vec<_> = depth_lists(&h).into_iter().filter(|list| !before.contains(list)).collect();

    assert_eq!(rows.len(), 2);
    assert_eq!(added.len(), rows.len(), "each overriding row has a bit depth list of its own: {added:?}");
    assert!(added.iter().all(|(_, disabled)| *disabled), "a file type with one bit depth greys its list");
}

/// On a small screen each map's own size list is still reachable: brought into view it lies inside the window, and a
/// pick there sets that map's size.
#[test]
fn texture_set_map_sizes_are_reachable_on_a_narrow_screen() {
    let mut h = harness_at(egui::vec2(800.0, 480.0));
    let size_list = |h: &Harness<'_, TextureCraftApp>| {
        let mut lists = h.get_all_by_role(egui::Role::ComboBox);
        lists.rfind(|list| list.accesskit_node().label().is_some_and(|label| label.starts_with("Size of map "))).expect("a map size list").rect()
    };

    h.get_all_by_role(egui::Role::ComboBox)
        .rfind(|list| list.accesskit_node().label().is_some_and(|label| label.starts_with("Size of map ")))
        .expect("a map size list")
        .scroll_to_me();
    h.run_steps(12);
    let shown = size_list(&h);

    assert!(h.ctx.content_rect().contains_rect(shown), "the last map's size list is inside the window: {shown:?}");
    h.get_all_by_role(egui::Role::ComboBox)
        .rfind(|list| list.accesskit_node().label().is_some_and(|label| label.starts_with("Size of map ")))
        .expect("a map size list")
        .click();
    h.run_steps(4);
    click(&mut h, "128x128");

    assert!(maps(&h).values().any(|map| map.size == Some(128)), "{:?}", maps(&h));
}
