//! The map preview: the selected map's settings show it on the model, small while a slider is dragged

use egui::{Event, Modifiers, PointerButton, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use texturecraft_engine::core::{BakeResolution, BakedMap};
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::docking::Panel;
use texturecraft_ui_egui::state::Mode;

/// How long a preview bake may take on a busy CI machine running every test at once
const PREVIEW_LIMIT: std::time::Duration = std::time::Duration::from_secs(60);

/// How long the tests let the worker run between frames while they wait
const WAIT_STEP: std::time::Duration = std::time::Duration::from_millis(10);

/// Bake mode on the sample with Ambient Occlusion's settings in front
fn harness() -> Harness<'static, TextureCraftApp> {
    harness_with_preview(BakeResolution::R256, None)
}

/// Set the fixture cost before any preview worker can start
fn harness_with_preview(size: BakeResolution, ao_rays: Option<u32>) -> Harness<'static, TextureCraftApp> {
    let mut session = texturecraft_engine::sample_session(256, 64).unwrap();
    let bake = &mut session.doc.project.texture_sets[0].bake;
    *bake = Default::default();
    bake.common.resolution = BakeResolution::R1024;
    if let Some(rays) = ao_rays {
        bake.maps.ao.parameters.rays.rays = rays;
    }

    // No earlier bake to start the preview from: its first picture is a preview bake at the chosen size
    session.doc.baked.clear();
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 1200.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|context| TextureCraftApp::new(context, session));
    harness.state_mut().ui.mode = Mode::Baking;
    harness.state_mut().ui.bake_visualization.map_preview_size = size;
    harness.run_steps(4);
    harness.get(egui_kittest::kittest::by().role(Role::ListItem).label("Ambient Occlusion")).click();
    harness.state_mut().ui.dock.focus(Panel::MeshMapSettings);
    harness.run_steps(3);
    harness
}

/// Run frames until `done` holds, letting the worker run between them; false when the preview limit passes first
fn run_until(harness: &mut Harness<'static, TextureCraftApp>, mut done: impl FnMut(&Harness<'static, TextureCraftApp>) -> bool) -> bool {
    let started = std::time::Instant::now();
    while started.elapsed() < PREVIEW_LIMIT {
        harness.run_steps(1);
        if done(harness) {
            return true;
        }

        std::thread::sleep(WAIT_STEP);
    }
    false
}

/// The size of the picture the preview shows for the first set
fn shown_size(harness: &Harness<'static, TextureCraftApp>) -> Option<u32> {
    harness.state().session.bake_preview_baked(0).and_then(|baked| baked.maps.contains_key(&BakedMap::AmbientOcclusion).then_some(baked.resolution))
}

/// The size of the picture the preview shows for the first set, once it is `wanted`
fn wait_for_preview(harness: &mut Harness<'static, TextureCraftApp>, wanted: impl Fn(u32) -> bool) -> Option<u32> {
    run_until(harness, |harness| shown_size(harness).is_some_and(&wanted)).then(|| shown_size(harness)).flatten()
}

#[test]
fn the_selected_map_shows_on_the_model_and_common_settings_hide_it_at_once() {
    let mut harness = harness();

    let shown = wait_for_preview(&mut harness, |_| true);
    assert!(shown.is_some(), "selecting a map's settings shows it");
    assert_eq!(harness.state().session.view, texturecraft_engine::ViewMode::MeshMap(BakedMap::AmbientOcclusion));

    harness.state_mut().ui.dock.focus(Panel::CommonSettings);
    harness.run_steps(1);

    assert!(!harness.state().session.bake_preview_active(), "no lingering picture");
    assert_ne!(harness.state().session.view, texturecraft_engine::ViewMode::MeshMap(BakedMap::AmbientOcclusion));
}

#[test]
fn a_dragged_slider_previews_smaller_than_the_picture_it_settles_on() {
    let mut harness = harness();
    let settled = wait_for_preview(&mut harness, |_| true).unwrap();
    let track = harness.get_by_role_and_label(Role::Slider, "Secondary Rays").rect();
    let (from, to) = (track.center(), track.left_center() + egui::vec2(track.width() * 0.1, 0.0));

    harness.hover_at(from);
    harness.run_steps(1);
    harness.event(Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    harness.run_steps(1);
    harness.hover_at(to);
    let dragged = wait_for_preview(&mut harness, |size| size < settled);
    harness.event(Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    let released = wait_for_preview(&mut harness, |size| size == settled);

    assert!(dragged.is_some(), "while dragging the preview bakes smaller");
    assert!(released.is_some(), "the release refines it to the chosen size");
}

#[test]
fn switching_the_preview_off_hides_it() {
    let mut harness = harness();
    wait_for_preview(&mut harness, |_| true);

    harness.state_mut().ui.bake_visualization.map_preview = false;
    harness.run_steps(1);

    assert!(!harness.state().session.bake_preview_active());
}

#[test]
fn disabling_live_preview_in_preferences_releases_the_picture_and_can_be_reenabled() {
    let mut harness = harness();

    for resolution in [BakeResolution::R256, BakeResolution::R128] {
        let state = harness.state_mut();
        state.ui.bake_visualization.map_preview_size = resolution;
        state.ui.prefs.live_preview_baking = true;

        assert!(wait_for_preview(&mut harness, |size| size == resolution.pixels()).is_some());
        let pixels = &harness.state().session.bake_preview_baked(0).unwrap().maps[&BakedMap::AmbientOcclusion];
        let picture = std::sync::Arc::downgrade(pixels);
        let bytes = pixels.len() * std::mem::size_of::<f32>();

        harness.state_mut().ui.prefs.live_preview_baking = false;
        harness.run_steps(3);

        let remaining_owners = picture.strong_count();
        eprintln!("preview resolution: {resolution:?}, published bytes: {bytes}, owners after disabling: {remaining_owners}");
        assert!(!harness.state().session.bake_preview_active());
        assert_eq!(remaining_owners, 0, "disabling the preview releases its image");
        assert_ne!(harness.state().session.view, texturecraft_engine::ViewMode::MeshMap(BakedMap::AmbientOcclusion));
    }
}

#[test]
fn pictures_keep_coming_while_the_slider_is_still_moving() {
    // Exercise real worker publication without a large bake occupying several frames
    // The ray cap keeps the adaptive preview from raising the fixture's cost as it runs
    let mut harness = harness_with_preview(BakeResolution::R64, Some(16));
    assert_eq!(wait_for_preview(&mut harness, |size| size == 64), Some(64), "the initial AO preview arrives");

    let track = harness.get_by_role_and_label(Role::Slider, "Spread Angle").rect();
    let from = track.left_center() + egui::vec2(track.width() * 0.1, 0.0);
    let to = track.left_center() + egui::vec2(track.width() * 0.4, 0.0);
    let picture = |harness: &Harness<'static, TextureCraftApp>| {
        harness.state().session.bake_preview_baked(0).and_then(|baked| baked.maps.get(&BakedMap::AmbientOcclusion).cloned())
    };
    let spread =
        |harness: &Harness<'static, TextureCraftApp>| harness.state().session.doc.project.texture_sets[0].bake.maps.ao.parameters.rays.spread.to_bits();

    harness.hover_at(from);
    harness.run_steps(1);
    harness.event(Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });

    // Holding the last picture keeps a new one from reusing its address
    let mut last = picture(&harness).expect("the initial AO picture");
    let mut pictures = 0;
    let mut position = to;
    let started = std::time::Instant::now();
    while pictures < 3 && started.elapsed() < PREVIEW_LIMIT * 3 {
        let before = spread(&harness);
        harness.hover_at(position);
        harness.run_steps(1);
        assert_ne!(spread(&harness), before, "each held drag move changes Spread Angle");
        position = if position == to { from } else { to };

        if let Some(now) = picture(&harness).filter(|now| !std::sync::Arc::ptr_eq(now, &last)) {
            pictures += 1;
            last = now;
        }

        // Give the worker time to run instead of spinning UI frames
        std::thread::sleep(WAIT_STEP);
    }

    assert_eq!(pictures, 3, "three new pictures arrive while the slider keeps moving");
}

#[test]
fn a_new_resolution_or_a_settings_change_from_anywhere_bakes_the_preview_again() {
    let mut harness = harness();
    let first = wait_for_preview(&mut harness, |_| true).unwrap();
    let picture = |harness: &Harness<'static, TextureCraftApp>| {
        harness.state().session.bake_preview_baked(0).and_then(|baked| baked.maps.get(&BakedMap::AmbientOcclusion).cloned())
    };

    harness.state_mut().ui.bake_visualization.map_preview_size = BakeResolution::R128;
    let resized = wait_for_preview(&mut harness, |size| size < first);
    assert!(resized.is_some(), "a smaller resolution bakes a smaller picture");

    // A change that doesn't come from the panel: a script, an undo or a synced set
    let before = picture(&harness);
    harness.state_mut().run("bake.settings", serde_json::json!({ "ts": 0, "patch": { "maps": { "ao": { "parameters": { "rays": { "rays": 8 } } } } } }));
    let changed = run_until(&mut harness, |harness| is_new(picture(harness), before.as_ref()));
    assert!(changed, "the settings change brings a new picture");

    // The same file loaded again: same name, new geometry
    for (index, bytes) in [b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n".as_slice(), b"v 0 0 0\nv 2 0 0\nv 0 2 0\nf 1 2 3\n".as_slice()].into_iter().enumerate() {
        let session = &mut harness.state_mut().session;
        if index > 0 {
            session.remove_high_poly(0).unwrap();
        }
        session.add_high_poly_bytes("High.obj", bytes.to_vec()).unwrap();
        let before = picture(&harness);
        let reloaded = run_until(&mut harness, |harness| is_new(picture(harness), before.as_ref()));
        assert!(reloaded, "high poly load {index} brings a new picture");
    }
}

/// True when the preview holds a picture other than `before`, which the caller keeps alive so its address can't be reused
fn is_new(now: Option<std::sync::Arc<Vec<f32>>>, before: Option<&std::sync::Arc<Vec<f32>>>) -> bool {
    now.is_some_and(|now| before.is_none_or(|before| !std::sync::Arc::ptr_eq(&now, before)))
}
