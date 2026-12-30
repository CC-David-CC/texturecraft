use egui::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable, by};
use texturecraft_engine::core::{BakeResolution, BakeSettings, BakedMap, CageType, CurvatureMethod, HeightNormalization};
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::docking::Panel;
use texturecraft_ui_egui::state::Mode;

/// A bake-mode app with only `map` enabled and Mesh Map Settings in front
fn harness(map: Option<BakedMap>) -> Harness<'static, TextureCraftApp> {
    let mut session = texturecraft_engine::sample_session(256, 64).unwrap();
    session.doc.project.texture_sets[0].bake = Default::default();
    session.doc.project.texture_sets[0].bake.common.resolution = BakeResolution::R64;
    session.doc.project.texture_sets[0].bake.maps.select(map);
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 1500.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|context| TextureCraftApp::new(context, session));
    harness.state_mut().ui.mode = Mode::Baking;
    harness.run_steps(4);
    harness.state_mut().ui.dock.focus(Panel::MeshMapSettings);
    harness.run_steps(3);
    harness
}

/// The maps the first texture set will bake
fn enabled_maps(harness: &Harness<'_, TextureCraftApp>) -> Vec<BakedMap> {
    harness.state().session.doc.project.texture_sets[0].bake.maps.enabled().collect()
}

/// Click a map's row in Mesh Map Bakers, which shows its settings
fn select_map(harness: &mut Harness<'_, TextureCraftApp>, name: &str) {
    harness.get_by_role_and_label(Role::ListItem, name).click();
    harness.run_steps(3);
}

/// Click the checkbox of a map's row in Mesh Map Bakers, which includes the map in the bake or leaves it out
fn include_map(harness: &mut Harness<'_, TextureCraftApp>, name: &str) {
    click_checkbox(harness, &format!("Include {name}"));
}

/// The query for the control labelled `label`: a setting's field group and its side label's text node carry its label
/// too, and a slider row's number field shares its slider's name and state, so the slider stands for the row
fn control(label: &str) -> egui_kittest::kittest::By<'_> {
    by().label(label).predicate(|node| !matches!(node.role(), Role::Group | Role::Label | Role::SpinButton))
}

/// Whether the control labelled `label` is greyed out
fn control_disabled(harness: &Harness<'_, TextureCraftApp>, label: &str) -> bool {
    harness.get(control(label)).accesskit_node().is_disabled()
}

/// Whether a greyed control gives `reason` as why it is greyed: its description, which its tooltip shows
fn greyed_because(harness: &Harness<'_, TextureCraftApp>, reason: &'static str) -> bool {
    harness.query_all(by().predicate(move |node| node.description().as_deref() == Some(reason))).next().is_some()
}

/// Click a checkbox by its name
fn click_checkbox(harness: &mut Harness<'_, TextureCraftApp>, name: &str) {
    harness.get_by_role_and_label(Role::CheckBox, name).click();
    harness.run_steps(3);
}

/// Scroll the widget labelled `label` into view and click it
fn click(harness: &mut Harness<'_, TextureCraftApp>, label: &str) {
    harness.get_by_label(label).scroll_to_me();
    harness.run_steps(3);
    harness.get_by_label(label).click();
    harness.run_steps(3);
}

/// Type `text` as the value of the slider labelled `label`, in the number field beside its track
fn type_slider_value(harness: &mut Harness<'_, TextureCraftApp>, label: &str, text: &str) {
    harness.get_by_role_and_label(Role::SpinButton, label).click();
    harness.run_steps(2);
    harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    harness.event(egui::Event::Text(text.into()));
    harness.key_press(egui::Key::Enter);
    harness.run_steps(3);
}

#[test]
fn mesh_map_edits_update_all_sets_without_copying_unedited_fields() {
    let mut harness = harness(Some(BakedMap::AmbientOcclusion));
    let session = &mut harness.state_mut().session;
    assert_eq!(session.set_count(), 2);
    let second = &mut session.doc.project.texture_sets[1].bake;
    *second = BakeSettings::default();
    second.common.is_enabled = false;
    second.common.resolution = BakeResolution::R128;
    second.common.resolution_height = Some(BakeResolution::R256);
    second.maps.ao.is_enabled = false;
    second.maps.ao.parameters.rays.rays = 16;
    second.maps.ao.parameters.ground_plane.offset = 3.0;
    second.maps.height.parameters.scaling_divisor = 2.0;
    let before = session.doc.project.clone();
    let history_steps = session.history_labels().len();

    click_checkbox(&mut harness, "Ground Plane");

    let mut expected = before.clone();
    for texture_set in &mut expected.texture_sets {
        texture_set.bake.maps.ao.parameters.ground_plane.enabled = true;
    }
    let session = &mut harness.state_mut().session;
    assert_eq!(session.doc.project, expected);
    assert_eq!(session.history_labels().len(), history_steps + 1);
    session.undo().unwrap();
    assert_eq!(session.doc.project, before);
    session.redo().unwrap();
    assert_eq!(session.doc.project, expected);
}

#[test]
fn the_curvature_checkbox_switches_to_relative_units_when_the_radius_is_large() {
    use serde_json::json;
    use texturecraft_engine::{execute, formats};

    let mut harness = harness(Some(BakedMap::Curvature));
    let session = &mut harness.state_mut().session;
    let mut mesh = (*session.mesh).clone();
    let (min, max) = mesh.bounds();
    let scale = 180.0 / (max - min).max_element();
    for position in &mut mesh.positions {
        *position *= scale;
    }

    let bytes = formats::mesh_export::obj_bytes(&mesh, "larger").unwrap();
    session.reimport_mesh(Some(formats::MeshFile { name: "larger.obj".into(), bytes, warnings: Vec::new() }), false).unwrap();
    execute(
        session,
        "bake.settings",
        &json!({"ts": "all", "patch": {"maps": {"curvature": {"parameters": {
            "method": CurvatureMethod::Mesh, "mesh": {"relative_to_bounding_box": false, "sampling_radius": 50.0}
        }}}}}),
    )
    .unwrap();
    let expected = session.bake_distance_limits().sampling_radius(true);
    harness.run_steps(3);
    select_map(&mut harness, "Curvature");

    click_checkbox(&mut harness, "Relative to Bounding Box");

    for set in &harness.state().session.doc.project.texture_sets {
        let mesh = set.bake.maps.curvature.parameters.mesh;
        assert!(mesh.relative_to_bounding_box);
        assert_eq!(mesh.sampling_radius, expected);
    }
}

#[test]
fn common_settings_edits_update_all_sets_and_keep_their_map_selection() {
    let mut harness = harness(Some(BakedMap::AmbientOcclusion));
    let session = &mut harness.state_mut().session;
    let second = &mut session.doc.project.texture_sets[1].bake;
    *second = BakeSettings::default();
    second.common.is_enabled = false;
    second.common.resolution = BakeResolution::R128;
    second.maps.select([BakedMap::Height]);
    let before = session.doc.project.clone();

    harness.state_mut().ui.dock.focus(Panel::CommonSettings);
    harness.run_steps(3);
    click_checkbox(&mut harness, "Apply Diffusion");

    let mut expected = before.clone();
    for texture_set in &mut expected.texture_sets {
        texture_set.bake.common.apply_diffusion = true;
    }

    assert_eq!(harness.state().session.doc.project, expected);

    harness.get_all_by_value("64").next().unwrap().click();
    harness.run_steps(3);
    click(&mut harness, "256");
    for texture_set in &mut expected.texture_sets {
        texture_set.bake.common.resolution = BakeResolution::R256;
    }

    assert_eq!(harness.state().session.doc.project, expected);

    click_checkbox(&mut harness, "Use Low Poly Mesh as High Poly Mesh");
    for texture_set in &mut expected.texture_sets {
        texture_set.bake.high_poly.use_low_as_high = true;
    }

    assert_eq!(harness.state().session.doc.project, expected);
}

#[test]
fn secondary_rays_edit_from_another_set_updates_all_sets() {
    let mut harness = harness(Some(BakedMap::AmbientOcclusion));
    let session = &mut harness.state_mut().session;
    session.doc.project.texture_sets[1].bake = BakeSettings::default();
    session.doc.project.texture_sets[1].bake.maps.ao.parameters.rays.rays = 16;
    texturecraft_engine::execute(session, "textureSet.select", &serde_json::json!({"ts": 1})).unwrap();
    harness.run_steps(3);
    select_map(&mut harness, "Ambient Occlusion");
    let history_steps = harness.state().session.history_labels().len();

    type_slider_value(&mut harness, "Secondary Rays", "128");

    let session = &harness.state().session;
    assert_eq!(session.ts(), 1);
    for texture_set in &session.doc.project.texture_sets {
        assert_eq!(texture_set.bake.maps.ao.parameters.rays.rays, 128);
    }

    assert_eq!(session.history_labels().len(), history_steps + 1);
}

#[test]
fn map_selection_stays_per_set() {
    let mut harness = harness(Some(BakedMap::AmbientOcclusion));
    let second = harness.state().session.doc.project.texture_sets[1].bake.clone();

    include_map(&mut harness, "Ambient Occlusion");
    assert!(enabled_maps(&harness).is_empty());
    assert_eq!(harness.state().session.doc.project.texture_sets[1].bake, second);

    click_checkbox(&mut harness, "Check All");
    assert_eq!(enabled_maps(&harness), BakedMap::ALL);
    assert_eq!(harness.state().session.doc.project.texture_sets[1].bake, second);
}

#[test]
fn bake_texture_set_visibility_is_independent_of_bake_selection() {
    let mut harness = harness(Some(BakedMap::AmbientOcclusion));
    let before: Vec<_> = harness.state().session.doc.project.texture_sets.iter().map(|texture_set| texture_set.bake.clone()).collect();
    let active_set = harness.state().session.ts();

    harness.get_all_by_label("Show or hide the texture set").nth(1).unwrap().click();
    harness.run_steps(3);

    let session = &harness.state().session;
    assert!(session.doc.project.texture_sets[0].visible);
    assert!(!session.doc.project.texture_sets[1].visible);
    assert_eq!(session.ts(), active_set);
    for (texture_set, settings) in session.doc.project.texture_sets.iter().zip(&before) {
        assert_eq!(&texture_set.bake, settings);
    }

    harness.get_all_by_label("Show or hide the texture set").nth(1).unwrap().click();
    harness.run_steps(3);
    assert!(harness.state().session.doc.project.texture_sets[1].visible);
}

#[test]
fn texture_set_resolution_controls_are_independent_from_bake_output() {
    let mut harness = harness(Some(BakedMap::AmbientOcclusion));
    let before = harness.state().session.doc.project.clone();
    let active_set = harness.state().session.ts();
    harness.get_all_by_value("256x256").nth(1).unwrap().click();
    harness.run_steps(3);
    click(&mut harness, "128x128");
    wait_for_resolution(&mut harness, 1, 128);

    let session = &harness.state().session;
    assert_eq!(session.ts(), active_set);
    assert_eq!(session.doc.project.texture_sets[0], before.texture_sets[0]);
    assert_eq!(session.doc.project.texture_sets[1].bake, before.texture_sets[1].bake);
    harness.state_mut().session.undo().unwrap();
    assert_eq!(harness.state().session.doc.project, before);
}

fn wait_for_resolution(harness: &mut Harness<'_, TextureCraftApp>, texture_set: usize, resolution: u32) {
    for _ in 0..100 {
        harness.run_steps(1);
        if harness.state().session.doc.project.texture_sets[texture_set].resolution == resolution {
            return;
        }

        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("texture set resize did not finish");
}

#[test]
fn tile_resolution_overrides_can_be_changed_and_removed_in_bake_mode() {
    let session = texturecraft_engine::Session::new_project(
        "Tile resolution controls",
        texturecraft_engine::geom::primitives::udim_plane().unwrap(),
        "builtin:udim_plane",
        None,
        256,
    )
    .unwrap();
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 1500.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|context| TextureCraftApp::new(context, session));
    harness.state_mut().ui.mode = Mode::Baking;
    harness.run_steps(4);
    let before = harness.state().session.doc.project.clone();

    harness.get_by_label("UV tile 1002 resolution").click();
    harness.run_steps(3);
    click(&mut harness, "128x128");
    let texture_set = &harness.state().session.doc.project.texture_sets[0];
    assert_eq!(texture_set.resolution, 256);
    assert_eq!(texture_set.tile_resolution(1001), 256);
    assert_eq!(texture_set.tile_resolution(1002), 128);
    assert_eq!(texture_set.bake, before.texture_sets[0].bake);

    harness.get_by_label("UV tile 1002 resolution").click();
    harness.run_steps(3);
    click(&mut harness, "Remove resolution override");
    assert_eq!(harness.state().session.doc.project, before);
    harness.state_mut().session.undo().unwrap();
    harness.run_steps(3);
    assert_eq!(harness.state().session.doc.project.texture_sets[0].tile_resolution(1002), 128, "undo brings the override back");

    harness.state_mut().ui.dock.focus(Panel::CommonSettings);
    harness.run_steps(3);
    harness.get_all_by_value("2048").next().unwrap().click();
    harness.run_steps(3);
    click(&mut harness, "64");
    let texture_set = &harness.state().session.doc.project.texture_sets[0];
    assert_eq!(texture_set.resolution, 256);
    assert_eq!(texture_set.tile_resolution(1002), 128);
    assert_eq!(texture_set.bake.common.resolution, BakeResolution::R64);
}

#[test]
fn bake_texture_sets_list_uv_tiles_and_their_resolutions() {
    let mut session = texturecraft_engine::Session::new_project(
        "UV tile list",
        texturecraft_engine::geom::primitives::udim_plane().unwrap(),
        "builtin:udim_plane",
        None,
        256,
    )
    .unwrap();
    texturecraft_engine::execute(&mut session, "textureSet.tile.resolution", &serde_json::json!({"tile": 1002, "resolution": 128})).unwrap();
    let before = session.doc.project.clone();
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 1500.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|context| TextureCraftApp::new(context, session));
    harness.state_mut().ui.mode = Mode::Baking;
    harness.run_steps(4);

    harness.get_by_role_and_label(Role::TreeItem, "UV tile 1001");
    harness.get_by_role_and_label(Role::TreeItem, "UV tile 1002");
    click_checkbox(&mut harness, "Include UV tile 1002 in bake");
    assert!(harness.state().session.doc.project.texture_sets[0].bake_excluded_tiles.contains(&1002));
    assert!(!harness.get_by_label("Bake (7)").accesskit_node().is_disabled(), "7 checked maps on the one tile left");
    click_checkbox(&mut harness, "Include UV tile 1001 in bake");
    assert!(harness.get_by_label("Bake (0)").accesskit_node().is_disabled());
    harness.state_mut().session.undo().unwrap();
    harness.state_mut().session.undo().unwrap();
    harness.run_steps(3);
    assert_eq!(harness.state().session.doc.project, before);
}

#[test]
fn restoring_map_defaults_updates_other_sets_even_when_active_values_are_default() {
    let mut harness = harness(Some(BakedMap::AmbientOcclusion));
    let session = &mut harness.state_mut().session;
    let second = &mut session.doc.project.texture_sets[1].bake;
    *second = BakeSettings::default();
    second.common.is_enabled = false;
    second.maps.ao.is_enabled = false;
    second.maps.ao.parameters.rays.rays = 16;
    second.maps.ao.parameters.ground_plane.offset = 3.0;
    let before = session.doc.project.clone();

    click(&mut harness, "Restore Defaults");

    let mut expected = before.clone();
    expected.texture_sets[1].bake.maps.ao.parameters = BakeSettings::default().maps.ao.parameters;
    let session = &mut harness.state_mut().session;
    assert_eq!(session.doc.project, expected);
    session.undo().unwrap();
    assert_eq!(session.doc.project, before);
}

#[test]
fn restoring_common_defaults_keeps_each_sets_inclusion_and_maps() {
    let mut harness = harness(Some(BakedMap::AmbientOcclusion));
    let session = &mut harness.state_mut().session;
    session.doc.project.texture_sets[0].bake.common = Default::default();
    let second = &mut session.doc.project.texture_sets[1].bake;
    *second = BakeSettings::default();
    second.common.is_enabled = false;
    second.common.resolution = BakeResolution::R128;
    second.common.resolution_height = Some(BakeResolution::R256);
    second.common.apply_diffusion = false;
    second.maps.select([BakedMap::Height]);
    second.high_poly.low_suffix = "_custom_low".into();
    let before = session.doc.project.clone();

    harness.state_mut().ui.dock.focus(Panel::CommonSettings);
    harness.run_steps(3);
    harness.get_by_role_and_label(Role::Button, "Reset Common Settings").click();
    harness.run_steps(3);

    let mut expected = before.clone();
    expected.texture_sets[1].bake.common = Default::default();
    expected.texture_sets[1].bake.common.is_enabled = false;

    // The section holds the High-Poly Parameters too, so its reset covers them
    expected.texture_sets[1].bake.high_poly = Default::default();
    let session = &mut harness.state_mut().session;
    assert_eq!(session.doc.project, expected);
    session.undo().unwrap();

    assert_eq!(session.doc.project, before);
}

#[test]
fn output_axes_unlock_independently_and_relock_to_width() {
    let mut harness = harness(None);
    harness.get_by_role_and_label(Role::Tab, "Texture Sets");
    harness.get_by_role_and_label(Role::Tab, "Mesh Map Settings");
    harness.state_mut().ui.dock.focus(Panel::CommonSettings);
    harness.run_steps(3);
    let width = harness.state().session.doc.project.texture_sets[0].bake.common.resolution.pixels().to_string();
    assert!(harness.get_all_by_value(&width).nth(1).unwrap().accesskit_node().is_disabled());

    click(&mut harness, "Lock Output Size");
    assert!(!harness.get_all_by_value(&width).nth(1).unwrap().accesskit_node().is_disabled());
    harness.get_all_by_value(&width).next().unwrap().click();
    harness.run_steps(3);
    click(&mut harness, "128");
    let settings = &harness.state().session.doc.project.texture_sets[0].bake.common;
    assert_eq!(settings.resolution, BakeResolution::R128);
    assert_eq!(settings.resolution_height.map(BakeResolution::pixels), Some(width.parse().unwrap()));

    click(&mut harness, "Lock Output Size");
    assert_eq!(harness.state().session.doc.project.texture_sets[0].bake.common.output_size(), (128, 128));
    assert!(harness.get_all_by_value("128").nth(1).unwrap().accesskit_node().is_disabled());
    harness.state_mut().ui.dock.focus(Panel::MeshMapSettings);
    harness.run_steps(3);
    harness.state_mut().ui.dock.focus(Panel::CommonSettings);
    harness.run_steps(3);
    assert!(harness.get_all_by_value("128").nth(1).unwrap().accesskit_node().is_disabled());

    harness.state_mut().ui.mode = Mode::Painting;
    harness.run_steps(3);
    assert!(!harness.state().ui.dock.is_open(Panel::CommonSettings));
    assert!(harness.state().ui.dock.is_open(Panel::Assets));
}

#[test]
fn height_controls_follow_manual_normalization_and_the_row_checkbox_enables_height() {
    let mut harness = harness(None);
    assert!(harness.query_by_label("Normalization").is_none());
    select_map(&mut harness, "Height");
    assert!(!harness.state().session.doc.project.texture_sets[0].bake.maps.height.is_enabled, "selecting is not enabling");
    assert!(control_disabled(&harness, "Scaling Divisor"));
    click(&mut harness, "Normalization");
    click(&mut harness, "Manual");

    assert!(!control_disabled(&harness, "Scaling Divisor"));
    assert_eq!(harness.state().session.doc.project.texture_sets[0].bake.maps.height.parameters.normalization, HeightNormalization::Manual);

    include_map(&mut harness, "Height");
    assert!(harness.state().session.doc.project.texture_sets[0].bake.maps.height.is_enabled);
    click(&mut harness, "Restore Defaults");

    assert!(harness.state().session.doc.project.texture_sets[0].bake.maps.height.is_enabled, "Restore Defaults keeps the map enabled");
    assert_eq!(harness.state().session.doc.project.texture_sets[0].bake.maps.height.parameters.normalization, HeightNormalization::RelativeToLowMesh);
    assert!(control_disabled(&harness, "Scaling Divisor"));
    include_map(&mut harness, "Height");
    assert!(!harness.state().session.doc.project.texture_sets[0].bake.maps.height.is_enabled);
}

#[test]
fn clicking_a_row_shows_that_maps_settings_without_changing_what_bakes() {
    let mut harness = harness(Some(BakedMap::Curvature));
    harness.state_mut().ui.dock.focus(Panel::CommonSettings);
    harness.run_steps(3);
    let before = enabled_maps(&harness);

    select_map(&mut harness, "Ambient Occlusion");
    assert!(harness.state().ui.dock.is_visible(Panel::MeshMapSettings), "selecting a map fronts its settings");
    harness.get_by_label("Attenuation");
    assert!(harness.query_by_label("Method").is_none());
    select_map(&mut harness, "Opacity");
    harness.get_by_label("No Parameters");
    assert!(harness.query_by_label("Attenuation").is_none());
    assert_eq!(enabled_maps(&harness), before);

    harness.get_by_role_and_label(Role::Button, "Common Settings").click();
    harness.run_steps(3);

    assert!(harness.state().ui.dock.is_visible(Panel::CommonSettings));
    assert_eq!(enabled_maps(&harness), before);
}

#[test]
fn curvature_controls_follow_the_method_and_grey_out_by_their_switches() {
    let mut harness = harness(Some(BakedMap::Curvature));
    let curvature = |harness: &Harness<'_, TextureCraftApp>| harness.state().session.doc.project.texture_sets[0].bake.maps.curvature.parameters;

    assert_eq!(curvature(&harness).method, CurvatureMethod::Mesh);
    assert!(harness.query_by_label("Details").is_none());
    harness.get(control("Sampling Radius"));
    for bound in ["Value Bounds Min", "Value Bounds Max"] {
        assert!(control_disabled(&harness, bound), "{bound} is greyed while tonemapping is automatic");
    }

    click(&mut harness, "Auto Tonemapping (per UV Tile)");
    for bound in ["Value Bounds Min", "Value Bounds Max"] {
        assert!(!control_disabled(&harness, bound));
    }

    assert!(!curvature(&harness).mesh.auto_tonemapping);

    click(&mut harness, "Method");
    click(&mut harness, "Generate from Normal Map");

    assert_eq!(curvature(&harness).method, CurvatureMethod::NormalMap);
    assert!(harness.query_by_label("Sampling Radius").is_none());
    harness.get(control("Details"));

    assert!(!control_disabled(&harness, "Seams Intensity"));
    click(&mut harness, "Enable Seams");

    assert!(control_disabled(&harness, "Seams Intensity"));
}

#[test]
fn cage_and_skew_controls_require_a_high_poly_and_grey_out_with_a_reason() {
    let mut harness = harness(None);
    harness.state_mut().ui.dock.focus(Panel::CommonSettings);
    harness.run_steps(3);

    // Without a high poly everything that needs one shows greyed, as in the reference
    for needs_high in ["Match", "Max Frontal Distance", "Edge Protection"] {
        assert!(control_disabled(&harness, needs_high), "{needs_high} is greyed");
    }
    assert!(greyed_because(&harness, "The cage applies once a high poly mesh is loaded."));
    assert!(greyed_because(&harness, "Skew Correction applies once a high poly mesh is loaded."));

    harness.state_mut().session.add_high_poly_bytes("High.obj", b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n".to_vec()).unwrap();
    harness.run_steps(3);

    assert!(!control_disabled(&harness, "Max Frontal Distance"));
    assert!(!greyed_because(&harness, "The cage applies once a high poly mesh is loaded."));
    harness.get_by_role_and_label(Role::Button, "Reset Skew Correction");
    harness.state_mut().session.doc.project.texture_sets[0].bake.cage.average_normals = false;
    harness.run_steps(3);

    assert!(control_disabled(&harness, "Edge Protection"), "the section shows greyed");
    assert!(greyed_because(&harness, "Skew Correction needs Average Normals turned on in the cage settings."));
    harness.state_mut().session.doc.project.texture_sets[0].bake.high_poly.use_low_as_high = true;
    harness.run_steps(3);
    assert!(greyed_because(&harness, "Skew Correction is not available while the low poly mesh is used as the high poly mesh."));
    assert!(greyed_because(&harness, "The cage is not used while the low poly mesh is used as the high poly mesh."));
    assert!(harness.get(by().label_contains("Paint Cage")).accesskit_node().is_disabled(), "the low poly as its own high poly has no cage to paint");
    let settings = &mut harness.state_mut().session.doc.project.texture_sets[0].bake;
    (settings.cage.average_normals, settings.high_poly.use_low_as_high) = (true, false);
    harness.run_steps(3);

    assert!(!control_disabled(&harness, "Edge Protection"));

    click(&mut harness, "Cage Type");
    click(&mut harness, "Automatic (Experimental)");

    assert_eq!(harness.state().session.doc.project.texture_sets[0].bake.cage.kind, CageType::Automatic);
    for distance_based_only in ["Max Frontal Distance", "Average Normals"] {
        assert!(harness.query_by_label(distance_based_only).is_none(), "the automatic cage has no {distance_based_only}");
    }

    assert!(harness.query(by().label_contains("Paint Cage")).is_none(), "the automatic cage is not painted");
    assert!(
        harness.get_by_role_and_label(Role::CheckBox, "Matching Error").accesskit_node().is_disabled(),
        "greyed with the automatic cage, as in the reference"
    );
    assert!(greyed_because(&harness, "Skew Correction needs a distance-based cage: the automatic cage is fitted to the high poly as it is."));

    click(&mut harness, "Cage Type");
    click(&mut harness, "Custom File");

    assert_eq!(harness.state().session.doc.project.texture_sets[0].bake.cage.kind, CageType::CustomFile);
    // The field and its list both carry the name; the list is the cage file's row
    harness.get_by_role_and_label(Role::List, "Cage Scene");
    assert!(harness.query_by_label("Max Frontal Distance").is_none());
    assert!(control_disabled(&harness, "Edge Protection"), "the section shows greyed");
    assert!(greyed_because(&harness, "Skew Correction needs a distance-based cage: a custom cage file sets the ray directions itself."));
    harness.get_by_label("Load Cage");
}

#[test]
fn a_loaded_cage_can_be_removed_while_the_cage_does_not_apply() {
    let mut harness = harness(None);
    harness.state_mut().ui.dock.focus(Panel::CommonSettings);
    let session = &mut harness.state_mut().session;
    session.add_high_poly_bytes("High.obj", b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n".to_vec()).unwrap();
    let mesh = session.mesh.clone();
    session.doc.bake_meshes.cage =
        Some(texturecraft_engine::BakeMesh { name: "Cage.obj".into(), folder: None, bytes: Default::default(), mesh, base_color: Vec::new(), fingerprint: 0 });
    let settings = &mut session.doc.project.texture_sets[0].bake;
    (settings.cage.kind, settings.high_poly.use_low_as_high) = (CageType::CustomFile, true);
    harness.run_steps(3);

    assert!(harness.get_by_label("Load Cage").accesskit_node().is_disabled(), "the cage does not apply");
    // The loaded file's row names its remove part after the file
    assert!(!harness.get_by_label("Remove Cage Cage.obj").accesskit_node().is_disabled());
    click(&mut harness, "Remove Cage Cage.obj");

    assert!(harness.state().session.doc.bake_meshes.cage.is_none());
}

#[test]
fn the_view_menu_picks_the_neutral_or_the_painted_material_in_bake_mode() {
    let mut harness = harness(None);

    // Mesh Map Settings in front would show its map's preview instead of the material
    harness.state_mut().ui.dock.focus(Panel::CommonSettings);
    harness.run_steps(2);

    assert!(harness.state().ui.bake_visualization.neutral_shown, "bake mode starts on the neutral material");

    // A split shows the 3D and the 2D view, each with the picker of the one view list
    harness.get_all_by_value("Neutral Material").next().unwrap().click();
    harness.run_steps(3);

    assert!(harness.query_by_label("UV checker").is_none(), "bake mode lists lighting and mesh maps only");
    harness.get_by_label("Material").click();
    harness.run_steps(3);

    assert!(!harness.state().ui.bake_visualization.neutral_shown);
    assert!(harness.query_all_by_value("Neutral Material").next().is_none(), "every picker follows the pick");
    harness.get_all_by_value("Material").next().unwrap();
}

#[test]
fn the_eye_greys_the_baking_meshes_and_holds_the_project_mesh() {
    let mut harness = harness(None);
    assert!(!control_disabled(&harness, "Mesh"), "the eye starts off");
    harness.get_by_label("Hide Baking Meshes").click();
    harness.run_steps(3);

    for greyed in ["Mesh", "Matching Error", "Cage Surface", "Cage Wireframe Opacity"] {
        assert!(control_disabled(&harness, greyed), "{greyed} is greyed");
    }
    assert!(harness.state().ui.bake_visualization.project_mesh.shown);

    // The header, not its "Reset Project Mesh (LP)" button further right
    let header = harness.get_all_by_label_contains("Project Mesh (LP)").min_by(|a, b| a.rect().left().total_cmp(&b.rect().left())).unwrap();
    header.click();
    harness.run_steps(3);
    assert!(control_disabled(&harness, "Project Mesh"), "the project mesh stays on");
    assert!(!control_disabled(&harness, "Roughness"), "the neutral material stays editable");
}

#[test]
fn picking_material_while_painting_keeps_bake_modes_neutral_material() {
    let mut harness = harness(None);
    harness.state_mut().ui.mode = Mode::Painting;
    harness.run_steps(3);

    // Painting mode shows the 3D and 2D views, each with a view menu; the 3D view's comes first
    harness.get_all_by_value("Material").next().unwrap().click();
    harness.run_steps(3);

    // The menu entry, not the dropdown that shows the same word
    let entry = harness.get_all_by_label("Material").find(|node| node.accesskit_node().role() != Role::ComboBox).unwrap();
    entry.click();
    harness.run_steps(3);

    assert!(harness.state().ui.bake_visualization.neutral_shown, "bake mode still opens on the neutral material");
}

#[test]
fn a_click_on_the_middle_of_an_out_of_date_row_selects_its_map_and_bakes_nothing() {
    use serde_json::json;
    use texturecraft_engine::execute;

    // Use two sets so the row shows all hover icons alongside the out-of-date clock
    let mut harness = harness(None);
    execute(&mut harness.state_mut().session, "bake.settings", &json!({ "dilation": 4 })).unwrap();
    harness.state_mut().ui.dock.focus(Panel::CommonSettings);
    harness.run_steps(3);
    harness.get_by_label("Out of date: Ambient Occlusion");

    select_map(&mut harness, "Ambient Occlusion");

    assert!(harness.state().bake_progress().is_none(), "the click landed on the row, not its Bake Only icon");
    assert!(harness.state().ui.dock.is_visible(Panel::MeshMapSettings), "selecting a map fronts its settings");
    harness.get_by_label("Attenuation");
}

#[test]
fn a_baked_maps_row_shows_out_of_date_once_its_settings_change() {
    use serde_json::json;
    use texturecraft_engine::execute;

    let mesh = texturecraft_engine::geom::primitives::builtin("plane").unwrap();
    let mut session = texturecraft_engine::Session::new_project("t", mesh, "builtin:plane", None, 128).unwrap();
    execute(&mut session, "bake.run", &json!({ "resolution": 64, "maps": ["position"], "dilation": 0 })).unwrap();
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 1200.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|context| TextureCraftApp::new(context, session));
    harness.state_mut().ui.mode = Mode::Baking;
    harness.run_steps(4);

    assert!(harness.query_by_label("Out of date: Position").is_none(), "just baked");

    execute(&mut harness.state_mut().session, "bake.settings", &json!({ "dilation": 4 })).unwrap();
    harness.run_steps(3);

    let description = harness.get_by_label("Out of date: Position").accesskit_node().description();
    assert!(description.is_some_and(|reasons| !reasons.is_empty()), "what changed is read without hovering");
    assert!(harness.query_by_label("Out of date: Normal").is_none(), "never baked: not out of date");
}

#[test]
fn dragging_secondary_rays_is_one_undo_step() {
    let mut harness = harness(Some(BakedMap::AmbientOcclusion));
    select_map(&mut harness, "Ambient Occlusion");
    let rays_before = harness.state().session.doc.project.texture_sets[0].bake.maps.ao.parameters.rays.rays;
    let history_steps = harness.state().session.history_labels().len();

    let track = harness.get_by_role_and_label(Role::Slider, "Secondary Rays").rect();
    let at = |share: f32| egui::pos2(track.left() + track.width() * share, track.center().y);

    harness.drag_at(at(0.2));
    harness.run_steps(crate::DRAG_STEP_FRAMES);
    for step in 1..=3 {
        harness.hover_at(at(0.2 + 0.15 * step as f32));
        harness.run_steps(crate::DRAG_STEP_FRAMES);
    }

    // The release moves too, and that last change still belongs to the drag
    harness.drop_at(at(0.8));
    harness.run_steps(crate::SETTLE_FRAMES);

    let session = &harness.state().session;
    assert_ne!(session.doc.project.texture_sets[0].bake.maps.ao.parameters.rays.rays, rays_before, "the drag changed the rays");
    assert_eq!(session.history_labels().len(), history_steps + 1, "{:?}", session.history_labels());
}

#[test]
fn cage_distance_reaches_five_units_on_a_180_unit_mesh() {
    let mut mesh = texturecraft_engine::geom::primitives::material_ball().unwrap();
    let (bounds_min, bounds_max) = mesh.bounds();
    let scale = 180.0 / (bounds_max - bounds_min).max_element();
    for position in &mut mesh.positions {
        *position *= scale;
    }

    let mut session = texturecraft_engine::Session::new_project("Large mesh", mesh, "builtin:material_ball", None, 128).unwrap();

    // The sets share their cage settings, so the option is off on all of them, as the panel's check leaves it
    for texture_set in &mut session.doc.project.texture_sets {
        texture_set.bake.cage.relative_to_bounding_box = false;
    }

    session.add_high_poly_bytes("High.obj", b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n".to_vec()).unwrap();
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 1500.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|context| TextureCraftApp::new(context, session));
    harness.state_mut().ui.mode = Mode::Baking;
    harness.run_steps(4);
    harness.state_mut().ui.dock.focus(Panel::CommonSettings);
    harness.run_steps(3);

    for label in ["Max Frontal Distance", "Max Rear Distance"] {
        harness.get_by_role_and_label(Role::SpinButton, label).scroll_to_me();
        harness.run_steps(3);
        type_slider_value(&mut harness, label, "5");
    }
    assert!(crate::notices(&harness).iter().all(|(_, error)| !*error), "no set refuses the distance");
    let cage = &harness.state().session.doc.project.texture_sets[0].bake.cage;
    assert_eq!((cage.max_frontal, cage.max_rear), (5.0, 5.0), "both distances reach 5 scene units on a 180-unit mesh");

    click(&mut harness, "Relative to Bounding Box");

    let frontal = harness.state().session.doc.project.texture_sets[0].bake.cage.max_frontal;
    assert!(frontal < 1.0, "relative to the bounding box the distance is a share of the mesh again, not {frontal}");
}

#[test]
fn high_poly_and_cage_show_command_has_no_default_key_and_toggles_both() {
    let mut harness = harness(None);
    let binding = texturecraft_ui_egui::keymap::bindings().iter().find(|binding| binding.id == "ui.bake.highPolyCage");
    assert!(binding.is_some_and(|binding| binding.default.is_none()), "the action is listed in the shortcuts without a key");
    harness.state_mut().ui.bake_visualization.project_mesh.shown = false;

    let context = harness.ctx.clone();
    texturecraft_ui_egui::menus::invoke(harness.state_mut(), &context, "ui.bake.highPolyCage");

    let toggles = harness.state().ui.bake_visualization;
    let hidden = toggles.visualization(0);
    assert!(!hidden.high_poly.shown && !hidden.cage_surface.shown && !hidden.cage_wire.shown);
    assert!(toggles.project_mesh.shown, "hiding both shows the project mesh, so the view never goes empty");
    texturecraft_ui_egui::menus::invoke(harness.state_mut(), &context, "ui.bake.highPolyCage");
    let shown = harness.state().ui.bake_visualization.visualization(0);
    assert!(shown.high_poly.shown && shown.cage_surface.shown);
}

#[test]
fn painting_the_cage_shows_only_the_selected_sets_meshes_until_it_stops() {
    let mut harness = harness(None);
    harness.state_mut().session.add_high_poly_bytes("High.obj", b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n".to_vec()).unwrap();
    harness.state_mut().ui.dock.focus(Panel::CommonSettings);
    harness.run_steps(3);
    assert!(!harness.state().ui.bake_visualization.selected_set_only);

    harness.get(by().label_contains("Paint Cage")).click();
    harness.run_steps(3);

    assert!(harness.state().ui.bake_paint_brush.on, "the cage brush is on");
    let selected = harness.state().session.ts();
    assert_eq!(harness.state().ui.bake_visualization.visualization(selected).only_set, Some(selected), "the other sets' cages don't cover it");
    harness.state_mut().ui.mode = Mode::Painting;
    harness.run_steps(3);
    assert!(!harness.state().ui.bake_visualization.selected_set_only, "the switch goes back once painting stops");
}

/// The top-bar view button whose label starts with `name` (its tooltip adds the shortcut), and whether it is enabled; a
/// view button reads as a combo box named by its current row
fn top_bar_button(harness: &Harness<'_, TextureCraftApp>, name: &str) -> Option<bool> {
    harness
        .get_all_by_role(Role::ComboBox)
        .find(|button| button.accesskit_node().label().is_some_and(|label| label.starts_with(name)))
        .map(|button| !button.accesskit_node().is_disabled())
}

#[test]
fn baking_keeps_the_view_layout_and_its_shortcuts_and_rendering_greys_the_layout() {
    use texturecraft_ui_egui::state::ViewLayout;

    // Frames past the tooltip delay
    const TOOLTIP_FRAMES: usize = 60;

    let mut harness = harness(Some(BakedMap::AmbientOcclusion));
    harness.state_mut().ui.layout = ViewLayout::Only3D;
    harness.run_steps(3);
    assert_eq!(top_bar_button(&harness, "3D view only"), Some(true), "Baking has the layout dropdown");
    assert!(top_bar_button(&harness, "Perspective").is_some(), "and the camera type");
    let bake_x = |harness: &Harness<'_, TextureCraftApp>| harness.get_by_label_contains("Return to Painting Mode").rect().center().x;
    let alone = bake_x(&harness);
    harness.key_press(egui::Key::F1);
    harness.run_steps(3);
    assert_eq!(harness.state().ui.layout, ViewLayout::Split, "F1 works in Baking");
    assert!(bake_x(&harness) < alone, "the Bake bar moves under the 3D half of the split");

    harness.state_mut().ui.mode = Mode::Rendering;
    harness.run_steps(4);
    assert_eq!(top_bar_button(&harness, "3D/2D views"), Some(false), "Rendering shows only the 3D view, so its layout is greyed");

    let reason = "Rendering mode shows the 3D view only";
    assert!(harness.query_by_label_contains(reason).is_none(), "no reason before hovering");
    let layout = harness.get_all_by_role(Role::ComboBox).find(|button| button.accesskit_node().label().is_some_and(|label| label.starts_with("3D/2D views")));
    let layout = layout.expect("the greyed layout dropdown").rect();
    harness.hover_at(layout.center());
    harness.run_steps(TOOLTIP_FRAMES);
    assert!(harness.query_by_label_contains(reason).is_some(), "hovering the greyed layout says why");
}
