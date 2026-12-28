//! Bake presets (save, load, delete), "Apply to All Texture Sets" and the summary toast when a bake finishes.

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::{Value, json};
use texturecraft_engine::core::{BakeAntialiasing, BakeResolution, BakedMap};
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::docking::Panel;
use texturecraft_ui_egui::state::Mode;

fn harness() -> Harness<'static, TextureCraftApp> {
    let mut session = texturecraft_engine::sample_session(256, 64).unwrap();
    for texture_set in &mut session.doc.project.texture_sets {
        texture_set.bake = Default::default();
        texture_set.bake.common.resolution = BakeResolution::R64;
        texture_set.bake.maps.select([BakedMap::Id]);
    }

    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 1000.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|context| TextureCraftApp::new(context, session));
    harness.state_mut().ui.mode = Mode::Baking;
    harness.run_steps(4);
    harness.state_mut().ui.dock.focus(Panel::MeshMapBakers);
    harness.run_steps(3);
    harness
}

fn click(harness: &mut Harness<'_, TextureCraftApp>, label: &str) {
    harness.get_by_label(label).click();
    harness.run_steps(3);
}

fn open_menu(harness: &mut Harness<'_, TextureCraftApp>) {
    harness.get_by_label_contains("Presets").click();
    harness.run_steps(3);
}

fn save_preset(harness: &mut Harness<'_, TextureCraftApp>, name: &str) {
    open_menu(harness);
    harness.state_mut().ui.bake_preset_name = name.to_string();
    harness.run_steps(2);
    click(harness, "Save Preset");
}

fn antialiasing(harness: &Harness<'_, TextureCraftApp>, set: usize) -> BakeAntialiasing {
    harness.state().session.doc.project.texture_sets[set].bake.common.antialiasing
}

#[test]
fn a_saved_preset_loads_back_into_the_active_set_as_one_undo_step() {
    let mut harness = harness();
    harness.state_mut().session.doc.project.texture_sets[0].bake.common.antialiasing = BakeAntialiasing::Subsampling4x4;
    save_preset(&mut harness, "Final");
    assert_eq!(harness.state().ui.bake_presets.len(), 1);
    assert_eq!(harness.state().ui.bake_presets[0].name, "Final");
    assert!(harness.state().ui.bake_preset_name.is_empty(), "the name field is cleared");

    harness.state_mut().session.doc.project.texture_sets[0].bake.common.antialiasing = BakeAntialiasing::None;

    // Linked sets receive the preset's common settings
    harness.state_mut().run("bake.sync", json!({ "group": "common", "ts": [0] }));
    let steps = harness.state().session.history_labels().len();
    open_menu(&mut harness);
    click(&mut harness, "Final");

    assert_eq!(antialiasing(&harness, 0), BakeAntialiasing::Subsampling4x4);
    assert_eq!(antialiasing(&harness, 1), BakeAntialiasing::None, "only the active set loads it");
    assert_eq!(harness.state().session.history_labels().len(), steps + 1);
    harness.state_mut().session.undo().unwrap();

    assert_eq!(antialiasing(&harness, 0), BakeAntialiasing::None);
}

#[test]
fn loading_a_preset_keeps_the_sets_include_in_bake_flag() {
    let mut harness = harness();
    save_preset(&mut harness, "Plain");
    harness.state_mut().session.doc.project.texture_sets[0].bake.common.is_enabled = false;
    open_menu(&mut harness);
    click(&mut harness, "Plain");
    assert!(!harness.state().session.doc.project.texture_sets[0].bake.common.is_enabled);
}

fn preset_reloads_after_the_mesh_shrinks(large: Value, small: Value) {
    let mut harness = harness();
    let reimport = |app: &mut TextureCraftApp, longest_side: f32| {
        let mut mesh = (*app.session.mesh).clone();
        let (min, max) = mesh.bounds();
        let scale = longest_side / (max - min).max_element();
        for position in &mut mesh.positions {
            *position *= scale;
        }

        let bytes = texturecraft_engine::formats::mesh_export::obj_bytes(&mesh, "scaled").unwrap();
        let file = texturecraft_engine::formats::MeshFile { name: "scaled.obj".into(), bytes, warnings: Vec::new() };
        app.session.reimport_mesh(Some(file), false).unwrap();
    };
    let current = |harness: &Harness<'_, TextureCraftApp>| harness.state().session.doc.project.texture_sets[0].bake.clone();
    let app = harness.state_mut();
    reimport(app, 180.0);
    app.run("bake.settings", json!({"patch": large})).unwrap();
    let original = current(&harness);

    reimport(harness.state_mut(), 1.0);
    assert_eq!(current(&harness), original, "reimport keeps the bake settings");
    save_preset(&mut harness, "Original distances");
    assert_eq!(harness.state().ui.bake_presets[0].settings, original);
    let app = harness.state_mut();
    app.run("bake.settings", json!({"patch": small})).unwrap();
    assert!(app.run("bake.settings", json!({"patch": large})).is_none(), "ordinary edits use the current mesh limit");
    assert_ne!(current(&harness), original);

    open_menu(&mut harness);
    click(&mut harness, "Original distances");

    assert_eq!(current(&harness), original, "the preset restores the saved settings");
    assert_eq!(harness.state().session.doc.project.texture_sets[1].bake.cage, original.cage);
}

#[test]
fn a_preset_reloads_saved_scene_cage_distances_after_a_reimport() {
    let cage = |distance| json!({"cage": {"relative_to_bounding_box": false, "max_frontal": distance, "max_rear": distance}});
    preset_reloads_after_the_mesh_shrinks(cage(5.0), cage(0.02));
}

#[test]
fn a_preset_reloads_saved_scene_occluder_distances_after_a_reimport() {
    let occluder = |distance| {
        let rays = json!({"relative_to_bounding_box": false, "max_distance": distance});
        let map = json!({"parameters": {"rays": rays}});
        json!({"maps": {"ao": map, "thickness": map, "bent_normal": map}})
    };
    preset_reloads_after_the_mesh_shrinks(occluder(50.0), occluder(5.0));
}

#[test]
fn a_preset_reloads_a_saved_scene_curvature_radius_after_a_reimport() {
    let curvature = |radius| json!({"maps": {"curvature": {"parameters": {"mesh": {"relative_to_bounding_box": false, "sampling_radius": radius}}}}});
    preset_reloads_after_the_mesh_shrinks(curvature(50.0), curvature(5.0));
}

#[test]
fn presets_survive_the_saved_ui_state() {
    let mut harness = harness();
    save_preset(&mut harness, "Keep");
    let json = serde_json::to_string(&harness.state().ui).unwrap();
    let back: texturecraft_ui_egui::UiState = serde_json::from_str(&json).unwrap();
    assert_eq!(back.bake_presets, harness.state().ui.bake_presets);
}

#[test]
fn apply_to_all_copies_the_active_sets_settings_and_keeps_each_include_flag() {
    let mut harness = harness();
    {
        let session = &mut harness.state_mut().session;
        let first = &mut session.doc.project.texture_sets[0].bake;
        first.common.antialiasing = BakeAntialiasing::Subsampling8x8;
        first.maps.select([BakedMap::Id, BakedMap::Height]);
        session.doc.project.texture_sets[1].bake.common.is_enabled = false;
    }
    assert_ne!(antialiasing(&harness, 1), BakeAntialiasing::Subsampling8x8);

    open_menu(&mut harness);
    click(&mut harness, "Apply to All Texture Sets");

    let second = &harness.state().session.doc.project.texture_sets[1].bake;
    assert_eq!(second.common.antialiasing, BakeAntialiasing::Subsampling8x8);
    assert_eq!(second.maps.enabled().collect::<Vec<_>>(), vec![BakedMap::Id, BakedMap::Height]);
    assert!(!second.common.is_enabled, "Include in Bake stays as it was");
    harness.state_mut().session.undo().unwrap();
    assert_ne!(antialiasing(&harness, 1), BakeAntialiasing::Subsampling8x8, "one undo step");
}

fn run_to_the_end(harness: &mut Harness<'static, TextureCraftApp>) {
    for _ in 0..4000 {
        harness.run_steps(1);
        if harness.state().bake.is_none() {
            return;
        }

        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    panic!("the bake did not finish");
}

#[test]
fn apply_to_all_preserves_settings_from_legacy_flat_parameters() {
    let mut harness = harness();
    let settings = json!({"ts": 0, "dilation": 192, "maxFrontal": 0.2, "ao": {"rays": 512, "maxDistance": 2.0}});
    let app = harness.state_mut();
    app.run("bake.settings", settings).unwrap();
    let expected = app.session.doc.project.texture_sets[0].bake.clone();

    let parameters = texturecraft_ui_egui::bake_presets::apply_params(json!("all"), &expected);
    app.run("bake.settings", parameters).expect("settings already in use can be copied");

    assert_eq!(app.session.doc.project.texture_sets[1].bake, expected);
}

#[test]
fn a_finished_bake_toasts_maps_and_time_and_logs_them() {
    let mut harness = harness();
    harness.state_mut().start_bake(vec![0]);
    run_to_the_end(&mut harness);

    harness.run_steps(2);
    let shown = super::notices(&harness);
    let (text, error) = shown.last().expect("a summary notice");
    assert!(text.contains("Baked") && text.contains('1'), "{text}");
    assert!(!error, "the summary of a bake that went well is no error notice");
    assert!(harness.query_by_label("Open Log").is_none(), "a bake that went well is no error");
    assert!(harness.state().session.log.last().unwrap().starts_with("Bake finished: 1 maps in "));
}

#[test]
fn a_partial_bake_does_not_count_preserved_unchecked_maps() {
    use std::sync::Arc;
    use texturecraft_engine::{Session, compose::BakedMaps, geom::primitives};

    let mesh = primitives::udim_plane().unwrap();
    let mut session = Session::new_project("Tiles", mesh, "builtin:udim_plane", None, 128).unwrap();
    session.doc.baked.insert(0, BakedMaps { resolution: 64, maps: [(BakedMap::Normal, Arc::new(vec![0.4; 64 * 32 * 3]))].into() });
    let set = &mut session.doc.project.texture_sets[0];
    set.bake.common.resolution = BakeResolution::R64;
    set.bake.maps.select([BakedMap::Id]);
    set.bake_excluded_tiles.insert(1002);
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 1000.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|context| TextureCraftApp::new(context, session));
    harness.state_mut().ui.mode = Mode::Baking;
    harness.state_mut().start_bake(vec![0]);

    run_to_the_end(&mut harness);

    harness.run_steps(2);
    let shown = super::notices(&harness);
    let (text, _) = shown.last().expect("a summary notice");
    let total = harness.state().session.baked(0).unwrap().maps.len();
    assert_eq!(total, 2, "the unchecked normal survives the bake");
    let counted = text.split(|c: char| !c.is_ascii_digit()).find_map(|part| part.parse::<usize>().ok()).expect("the notice counts the maps");
    assert!(counted < total, "{text}");
}

#[test]
fn a_failed_set_makes_an_error_toast_that_points_to_the_log() {
    let mut harness = harness();
    {
        let set = &mut harness.state_mut().session.doc.project.texture_sets[1];
        set.uv_tiles = vec![1001];
        set.bake_excluded_tiles.insert(1001);
    }
    harness.state_mut().start_bake(vec![1, 0]);
    run_to_the_end(&mut harness);

    harness.run_steps(2);
    let shown = super::notices(&harness);
    let (text, error) = shown.last().expect("a summary notice");
    assert!(*error, "a failed set makes an error notice");
    assert!(text.contains("1 failed"), "{text}");
    harness.get_by_label("Open Log");
    let log = &harness.state().session.log;
    assert!(log.iter().any(|line| line.starts_with("Bake of texture set 1 failed")), "{log:?}");
    assert!(harness.state().session.baked(0).unwrap().maps.contains_key(&BakedMap::Id), "a later set still bakes");

    harness.state_mut().ui.dock.close(Panel::Log);
    harness.state_mut().ui.log_channel = texturecraft_ui_egui::log_panel::LogChannel::Assets;
    harness.run_steps(2);
    click(&mut harness, "Open Log");

    assert!(harness.state().ui.dock.is_visible(Panel::Log));
    assert!(harness.query_by_label_contains("Bake of texture set 1 failed").is_some());
}
