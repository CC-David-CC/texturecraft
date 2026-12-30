//! Shift ranges of texture sets in Bake Mode: every bake settings panel edits the whole range in one undo step, mixed
//! values show as mixed, and sets outside the range keep their own settings

use egui::{Event, Key, Modifiers, PointerButton, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use texturecraft_engine::core::{BakeResolution, BakeSettings, BakedMap};
use texturecraft_engine::{Session, execute, formats::MeshFile};
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::docking::Panel;
use texturecraft_ui_egui::state::Mode;

const OBJS: &str = "v 0 0 0\nv 1 0 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 0 1\n\
usemtl Leather\nf 1/1 2/2 3/3\nusemtl Metal\nf 1/1 2/2 3/3\nusemtl Glass\nf 1/1 2/2 3/3\nusemtl Rubber\nf 1/1 2/2 3/3\n";

fn four_sets() -> Harness<'static, TextureCraftApp> {
    let mut session = Session::from_mesh_bytes("bake-sets.obj", OBJS.as_bytes(), 128, "Bake sets").unwrap();
    assert_eq!(session.set_count(), 4);
    for (index, set) in session.doc.project.texture_sets.iter_mut().enumerate() {
        set.bake.common.is_enabled = index % 2 == 0;
        set.bake.common.apply_diffusion = index == 2;
        set.bake.maps.select(if index == 2 { &[BakedMap::AmbientOcclusion][..] } else { &[][..] }.iter().copied());
        set.bake.maps.ao.parameters.rays.rays = [16, 24, 32, 48][index];
        set.bake.maps.ao.parameters.ground_plane.offset = index as f32 * 0.1;
    }

    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 1500.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|context| TextureCraftApp::new(context, session));

    // Isolate settings edits from background preview jobs
    harness.state_mut().ui.prefs.live_preview_baking = false;
    harness.state_mut().ui.mode = Mode::Baking;
    harness.run_steps(4);
    harness.state_mut().ui.dock.focus(Panel::MeshMapBakers);
    harness.run_steps(3);

    harness
}

fn name(harness: &Harness<'_, TextureCraftApp>, index: usize) -> String {
    harness.state().session.doc.project.texture_sets[index].name.clone()
}

/// Whether the Texture Sets list shows set `index` selected
fn row_selected(harness: &Harness<'_, TextureCraftApp>, index: usize) -> bool {
    harness.get_by_role_and_label(Role::TreeItem, &name(harness, index)).accesskit_node().is_selected() == Some(true)
}

/// Clicks set `index`'s row in the Texture Sets list with `modifiers` held, as a pointer does
fn select(harness: &mut Harness<'_, TextureCraftApp>, index: usize, modifiers: Modifiers) {
    let position = harness.get_by_role_and_label(Role::TreeItem, &name(harness, index)).rect().center();
    harness.event(Event::ModifiersChanged(modifiers));
    harness.hover_at(position);
    for pressed in [true, false] {
        harness.event(Event::PointerButton { pos: position, button: PointerButton::Primary, pressed, modifiers });
        harness.run_steps(2);
    }
    harness.event(Event::ModifiersChanged(Modifiers::NONE));
    harness.run_steps(3);
}

fn click(harness: &mut Harness<'_, TextureCraftApp>, role: Role, name: &str) {
    harness.get_by_role_and_label(role, name).click();
    harness.run_steps(3);
}

fn click_label(harness: &mut Harness<'_, TextureCraftApp>, label: &str) {
    harness.get_by_label(label).click();
    harness.run_steps(3);
}

/// Shows `map`'s parameters in Mesh Map Settings, as a click on its row in Mesh Map Bakers does
fn show_map(harness: &mut Harness<'_, TextureCraftApp>, map: &str) {
    click(harness, Role::ListItem, map);
}

/// Picks `option` in the drop-down labelled `label`
fn pick(harness: &mut Harness<'_, TextureCraftApp>, label: &str, option: &str) {
    click(harness, Role::ComboBox, label);
    click(harness, Role::ListBoxOption, option);
}

/// Puts `text` in the number field of the slider labelled `label`, committing it with Enter when `commit`
fn type_value(harness: &mut Harness<'_, TextureCraftApp>, label: &str, text: &str, commit: bool) {
    harness.get_by_role_and_label(Role::SpinButton, label).click();
    harness.run_steps(2);
    harness.key_press_modifiers(Modifiers::COMMAND, Key::A);
    harness.event(Event::Text(text.into()));
    harness.run_steps(1);
    if commit {
        harness.key_press(Key::Enter);
        harness.run_steps(3);
    }
}

fn settings(harness: &Harness<'_, TextureCraftApp>) -> Vec<BakeSettings> {
    harness.state().session.doc.project.texture_sets.iter().map(|set| set.bake.clone()).collect()
}

#[test]
fn shift_click_checks_a_mixed_map_and_check_all_changes_only_the_range() {
    let mut harness = four_sets();
    let before = settings(&harness);

    select(&mut harness, 0, Modifiers::NONE);
    select(&mut harness, 2, Modifiers::SHIFT);

    for index in 0..4 {
        assert_eq!(row_selected(&harness, index), index < 3, "texture set {index}");
    }
    let map = harness.get_by_role_and_label(Role::CheckBox, "Include Ambient Occlusion");
    assert_eq!(map.accesskit_node().toggled(), Some(egui::accesskit::Toggled::Mixed));
    assert_eq!(settings(&harness), before, "selecting rows does not change Include in Bake or any other setting");

    click(&mut harness, Role::CheckBox, "Include Ambient Occlusion");
    let mut expected = before.clone();
    for set in &mut expected[..3] {
        set.maps.ao.is_enabled = true;
    }
    assert_eq!(settings(&harness), expected);

    click(&mut harness, Role::CheckBox, "Check All");
    for set in &mut expected[..3] {
        set.maps.select(BakedMap::ALL);
    }
    assert_eq!(settings(&harness), expected);

    select(&mut harness, 1, Modifiers::COMMAND);
    assert_eq!(
        ((0..4).map(|index| row_selected(&harness, index)).collect::<Vec<_>>(), harness.state().session.ts()),
        ([false, true, false, false].to_vec(), 1),
        "a Cmd/Ctrl click picks the clicked set alone, as a plain click does"
    );
}

#[test]
fn inverting_mixed_map_checks_flips_each_selected_sets_own_checks() {
    let mut harness = four_sets();
    select(&mut harness, 0, Modifiers::NONE);
    select(&mut harness, 2, Modifiers::SHIFT);
    let before = settings(&harness);

    click(&mut harness, Role::Button, "Mesh Map Bakers Menu");
    click_label(&mut harness, "Invert Checked Mesh Maps");

    let mut expected = before.clone();
    for set in &mut expected[..3] {
        let unchecked = BakedMap::ALL.into_iter().filter(|map| !set.maps.is_enabled(*map)).collect::<Vec<_>>();
        set.maps.select(unchecked);
    }
    assert_eq!(settings(&harness), expected);

    harness.state_mut().session.undo().unwrap();

    assert_eq!(settings(&harness), before);
}

#[test]
fn loading_a_preset_replaces_only_the_range_and_keeps_inclusion_and_sync() {
    let mut harness = four_sets();
    let mut preset = BakeSettings::default();
    preset.common.dilation = 7;
    preset.maps.select([BakedMap::Height]);
    harness.state_mut().ui.save_bake_preset("Height only", &preset);
    harness.state_mut().session.doc.project.texture_sets[1].bake.sync.common = false;
    select(&mut harness, 2, Modifiers::NONE);
    select(&mut harness, 0, Modifiers::SHIFT);
    let before = settings(&harness);

    click(&mut harness, Role::Button, "Presets");
    click_label(&mut harness, "Height only");

    let mut expected = before.clone();
    for set in &mut expected[..3] {
        preset.common.is_enabled = set.common.is_enabled;
        preset.sync.clone_from(&set.sync);
        set.clone_from(&preset);
    }
    assert_eq!(settings(&harness), expected);

    harness.state_mut().session.undo().unwrap();

    assert_eq!(settings(&harness), before);
}

#[test]
fn apply_to_all_copies_retained_settings_after_reimport_and_keeps_inclusion() {
    let mut harness = four_sets();
    let session = &mut harness.state_mut().session;
    let larger = OBJS.replace("v 1 0 0", "v 180 0 0").replace("v 0 1 0", "v 0 180 0");
    session.reimport_mesh(Some(MeshFile { name: "large.obj".into(), bytes: larger.into_bytes(), warnings: Vec::new() }), false).unwrap();
    let patch = json!({"maps": {"curvature": {"parameters": {"mesh": {"relative_to_bounding_box": false, "sampling_radius": 50.0}}}}});
    execute(session, "bake.settings", &json!({"ts": 0, "exactTargets": true, "patch": patch})).unwrap();
    session.reimport_mesh(Some(MeshFile { name: "small.obj".into(), bytes: OBJS.as_bytes().to_vec(), warnings: Vec::new() }), false).unwrap();
    session.doc.project.texture_sets[1].bake.sync.common = false;
    assert!(session.bake_distance_limits().sampling_radius(false) < 50.0);
    let patch = json!({"maps": {"curvature": {"parameters": {"mesh": {"sampling_radius": 49.0}}}}});
    assert!(execute(session, "bake.settings", &json!({"ts": 0, "exactTargets": true, "patch": patch})).is_err());
    harness.run_steps(3);
    select(&mut harness, 0, Modifiers::NONE);
    let before = settings(&harness);
    assert_eq!(before[0].maps.curvature.parameters.mesh.sampling_radius, 50.0);

    click(&mut harness, Role::Button, "Presets");
    click(&mut harness, Role::Button, "Apply to All Texture Sets");

    let mut expected = before.clone();
    for set in &mut expected {
        let inclusion = set.common.is_enabled;
        let sync = set.sync.clone();
        set.clone_from(&before[0]);
        set.common.is_enabled = inclusion;
        set.sync = sync;
    }
    assert_eq!(settings(&harness), expected, "the retained radius and map settings reach every set");
    harness.state_mut().session.undo().unwrap();
    assert_eq!(settings(&harness), before);
}

#[test]
fn the_keyboard_range_assigns_mixed_common_settings_in_one_undo_step() {
    let mut harness = four_sets();
    select(&mut harness, 0, Modifiers::NONE);
    for index in 1..=2 {
        harness.key_press_modifiers(Modifiers::SHIFT, Key::ArrowDown);
        harness.run_steps(3);
        assert_eq!(harness.state().session.ts(), index, "Shift+Down moves the range's active end");
    }
    for index in 0..4 {
        assert_eq!(row_selected(&harness, index), index < 3, "texture set {index}");
    }

    harness.state_mut().ui.dock.focus(Panel::CommonSettings);
    harness.run_steps(3);
    let before = settings(&harness);
    let history = harness.state().session.history_labels().len();

    click(&mut harness, Role::CheckBox, "Apply Diffusion");

    let mut expected = before.clone();
    for set in &mut expected[..3] {
        set.common.apply_diffusion = true;
    }
    assert_eq!(settings(&harness), expected, "even a sync partner outside the range keeps its own settings");
    assert_eq!(harness.state().session.history_labels().len(), history + 1);

    harness.state_mut().session.undo().unwrap();

    assert_eq!(settings(&harness), before);
}

fn unlock_output_size() -> (Vec<BakeSettings>, Vec<BakeSettings>) {
    use BakeResolution::{R512, R1024, R2048, R4096};

    let mut harness = four_sets();
    let sizes = [(R2048, None), (R512, Some(R4096)), (R1024, None), (R2048, None)];
    for (set, (width, height)) in harness.state_mut().session.doc.project.texture_sets.iter_mut().zip(sizes) {
        set.bake.common.resolution = width;
        set.bake.common.resolution_height = height;
    }

    select(&mut harness, 0, Modifiers::NONE);
    select(&mut harness, 2, Modifiers::SHIFT);
    harness.state_mut().ui.dock.focus(Panel::CommonSettings);
    harness.run_steps(3);
    let before = settings(&harness);

    click_label(&mut harness, "Lock Output Size");

    (before, settings(&harness))
}

#[test]
fn unlocking_output_size_gives_each_linked_set_its_own_width_as_height() {
    let (before, after) = unlock_output_size();

    let mut expected = before.clone();
    for index in [0, 2] {
        expected[index].common.resolution_height = Some(before[index].common.resolution);
        assert_eq!(after[index], expected[index]);
    }
    assert_eq!(after[3], before[3]);
}

#[test]
fn unlocking_output_size_preserves_the_height_of_an_unlinked_peer() {
    let (before, after) = unlock_output_size();

    assert_eq!(after[1], before[1]);
}

/// The field shows the range's ray counts as mixed, so the active set's value is taken by typing it
#[test]
fn a_map_parameter_can_take_the_active_value_and_restore_defaults_only_in_the_range() {
    let mut harness = four_sets();
    select(&mut harness, 0, Modifiers::NONE);
    select(&mut harness, 2, Modifiers::SHIFT);
    show_map(&mut harness, "Ambient Occlusion");
    let before = settings(&harness);
    let mut expected = before.clone();

    let active = before[2].maps.ao.parameters.rays.rays;
    type_value(&mut harness, "Secondary Rays", &active.to_string(), true);

    for set in &mut expected[..3] {
        set.maps.ao.parameters.rays.rays = active;
    }
    assert_eq!(settings(&harness), expected);

    click_label(&mut harness, "Restore Defaults");
    for set in &mut expected[..3] {
        set.maps.ao.parameters = Default::default();
    }
    assert_eq!(settings(&harness), expected);
}

#[test]
fn shift_clicking_another_set_discards_a_pending_bake_value() {
    let mut harness = four_sets();
    select(&mut harness, 0, Modifiers::NONE);
    show_map(&mut harness, "Ambient Occlusion");
    let before = settings(&harness);
    let history = harness.state().session.history_labels().len();

    type_value(&mut harness, "Secondary Rays", "64", false);
    assert!(harness.get_all_by_role(Role::SpinButton).any(|field| field.is_focused() && field.accesskit_node().value().as_deref() == Some("64")));

    select(&mut harness, 2, Modifiers::SHIFT);

    assert!(row_selected(&harness, 2));
    assert_eq!(settings(&harness), before, "the pending value did not edit any texture set");
    assert_eq!(harness.state().session.history_labels().len(), history);

    type_value(&mut harness, "Secondary Rays", "96", true);

    let mut expected = before;
    for set in &mut expected[..3] {
        set.maps.ao.parameters.rays.rays = 96;
    }
    assert_eq!(settings(&harness), expected, "a new edit applies to the new range");
}

#[test]
fn enabling_relative_ray_distance_preserves_the_distances_that_fit() {
    let mut harness = four_sets();
    for (set, (distance, relative)) in
        harness.state_mut().session.doc.project.texture_sets.iter_mut().zip([(3.0, false), (0.25, false), (0.5, true), (2.0, false)])
    {
        set.bake.maps.ao.parameters.rays.max_distance = distance;
        set.bake.maps.ao.parameters.rays.relative_to_bounding_box = relative;
    }

    select(&mut harness, 0, Modifiers::NONE);
    select(&mut harness, 2, Modifiers::SHIFT);
    show_map(&mut harness, "Ambient Occlusion");
    let mut expected = settings(&harness);

    click(&mut harness, Role::CheckBox, "Relative to Bounding Box");

    for set in &mut expected[..3] {
        let rays = &mut set.maps.ao.parameters.rays;
        rays.relative_to_bounding_box = true;
        rays.max_distance = rays.max_distance.min(1.0);
    }
    assert_eq!(settings(&harness), expected);
}

#[test]
fn disabling_relative_curvature_radius_preserves_the_radii_that_fit() {
    let mut harness = four_sets();
    for (set, radius) in harness.state_mut().session.doc.project.texture_sets.iter_mut().zip([0.3, 5.0, 3.0, 2.0]) {
        set.bake.maps.curvature.parameters.mesh.sampling_radius = radius;
    }

    select(&mut harness, 0, Modifiers::NONE);
    select(&mut harness, 2, Modifiers::SHIFT);
    show_map(&mut harness, "Curvature");
    let mut expected = settings(&harness);

    click(&mut harness, Role::CheckBox, "Relative to Bounding Box");

    let limit = texturecraft_engine::bake::BakeDistanceLimits::of(&harness.state().session.mesh).sampling_radius(false);
    for set in &mut expected[..3] {
        let mesh = &mut set.maps.curvature.parameters.mesh;
        mesh.relative_to_bounding_box = false;
        mesh.sampling_radius = mesh.sampling_radius.min(limit);
    }
    assert_eq!(settings(&harness), expected);
}

#[test]
fn choosing_one_axis_preserves_existing_axes_and_assigns_x_to_all_axis_sets() {
    use texturecraft_engine::core::PositionAxis::{All, X, Y, Z};

    let mut harness = four_sets();
    for (set, axis) in harness.state_mut().session.doc.project.texture_sets.iter_mut().zip([Y, All, Z, All]) {
        set.bake.maps.position.parameters.axis = axis;
    }

    select(&mut harness, 0, Modifiers::NONE);
    select(&mut harness, 2, Modifiers::SHIFT);
    show_map(&mut harness, "Position");
    let axes = |h: &Harness<'_, TextureCraftApp>| settings(h).into_iter().map(|s| s.maps.position.parameters.axis).collect::<Vec<_>>();

    pick(&mut harness, "Mode", "One Axis");

    assert_eq!(axes(&harness), [Y, X, Z, All]);

    pick(&mut harness, "Mode", "One Axis");

    assert_eq!(axes(&harness), [Y, X, Z, All]);

    pick(&mut harness, "Axis", "Z");

    assert_eq!(axes(&harness), [Z, Z, Z, All]);

    pick(&mut harness, "Mode", "All Axis");

    assert_eq!(axes(&harness), [All; 4]);
}

/// A mixed field has no number to confirm untouched, so the rounding shows on typed edits only
#[test]
fn confirming_a_mixed_rounded_slider_preserves_the_active_value_and_rounds_edits() {
    let mut harness = four_sets();
    for (set, spread) in harness.state_mut().session.doc.project.texture_sets.iter_mut().zip([30.0, 20.0, 12.4, 17.0]) {
        set.bake.maps.ao.parameters.rays.spread = spread;
    }

    select(&mut harness, 0, Modifiers::NONE);
    select(&mut harness, 2, Modifiers::SHIFT);
    show_map(&mut harness, "Ambient Occlusion");
    let spreads = |h: &Harness<'_, TextureCraftApp>| settings(h).into_iter().map(|s| s.maps.ao.parameters.rays.spread).collect::<Vec<_>>();
    let before = spreads(&harness);

    harness.get_by_role_and_label(Role::SpinButton, "Spread Angle").click();
    harness.run_steps(2);
    harness.key_press(Key::Enter);
    harness.run_steps(3);

    assert_eq!(spreads(&harness), before, "confirming the untouched mixed field changes no set");

    type_value(&mut harness, "Spread Angle", "12", true);

    assert_eq!(spreads(&harness), [12.0, 12.0, 12.0, 17.0]);

    type_value(&mut harness, "Spread Angle", "23.6", true);

    assert_eq!(spreads(&harness), [24.0, 24.0, 24.0, 17.0]);
}

#[test]
fn confirming_a_legacy_ray_count_does_not_replace_it_with_the_slider_limit() {
    use serde_json::json;

    const LEGACY_RAY_COUNT: u32 = 300;

    let mut harness = four_sets();
    let mut preset = settings(&harness)[2].clone();
    preset.maps.ao.parameters.rays.rays = LEGACY_RAY_COUNT;
    assert!(harness.state_mut().run("bake.settings", json!({"ts": 2, "exactTargets": true, "model": preset, "preset": true})).is_some());
    select(&mut harness, 0, Modifiers::NONE);
    select(&mut harness, 2, Modifiers::SHIFT);
    show_map(&mut harness, "Ambient Occlusion");
    let before = settings(&harness);

    harness.get_by_role_and_label(Role::SpinButton, "Secondary Rays").click();
    harness.run_steps(2);
    harness.key_press(Key::Enter);
    harness.run_steps(3);

    assert_eq!(settings(&harness), before, "an unsupported assignment preserves the active preset and the other ray counts");

    type_value(&mut harness, "Secondary Rays", "128", true);

    let mut expected = before;
    for set in &mut expected[..3] {
        set.maps.ao.parameters.rays.rays = 128;
    }
    assert_eq!(settings(&harness), expected, "an explicit supported edit still assigns the value throughout the range");
}

#[test]
fn the_set_list_bar_checks_and_shows_sets_with_one_undo_step_each() {
    let mut harness = four_sets();
    let checked = |harness: &Harness<'_, TextureCraftApp>| settings(harness).iter().map(|set| set.common.is_enabled).collect::<Vec<_>>();
    let before = checked(&harness);
    let steps = harness.state().session.history_labels().len();

    click(&mut harness, Role::Button, "Texture sets to bake");
    click(&mut harness, Role::MenuItem, "Invert Checked Texture Sets");
    let inverted = checked(&harness);
    assert!(before.iter().zip(&inverted).all(|(was, now)| was != now), "{before:?} -> {inverted:?}");
    assert_eq!(harness.state().session.history_labels().len(), steps + 1, "one undo step for every set");

    click(&mut harness, Role::Button, "Texture sets to bake");
    click(&mut harness, Role::MenuItem, "Check All Texture Sets");
    assert!(checked(&harness).iter().all(|on| *on));
    click(&mut harness, Role::Button, "Texture sets to bake");
    assert!(harness.get_by_role_and_label(Role::MenuItem, "Check All Texture Sets").accesskit_node().is_disabled(), "nothing left to check");
    harness.key_press(Key::Escape);
    harness.run_steps(3);

    select(&mut harness, 1, Modifiers::NONE);
    click(&mut harness, Role::Button, "Show only the selected texture set");
    let visible = harness.state().session.doc.project.texture_sets.iter().map(|set| set.visible).collect::<Vec<_>>();
    assert!(visible.iter().enumerate().all(|(index, shown)| *shown == (index == 1)), "{visible:?}");
    click(&mut harness, Role::Button, "Show or hide texture sets");
    click(&mut harness, Role::MenuItem, "Show All");
    assert!(harness.state().session.doc.project.texture_sets.iter().all(|set| set.visible));
}
