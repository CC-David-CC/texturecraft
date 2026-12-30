//! A shelf tile's hover preview at a high display scale stays within the renderer's limit

use std::time::{Duration, Instant};

use craft::ui::contract::tooltip::DELAY;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use texturecraft_engine::materials::{MATERIALS, SmartMaterial};
use texturecraft_ui_egui::TextureCraftApp;

/// The shelf's Smart masks tab
const MASKS_TAB: usize = 2;
/// Popup image size in logical points, independent of display scale
const BIG_PREVIEW_SIZE: f32 = 256.0;
/// Simulated seconds per frame
const STEP_SECONDS: f32 = 0.25;
/// Real time the worker gets to render
const WORKER_TIMEOUT: Duration = Duration::from_secs(60);

/// Open the shelf and find the first two labels (the grid is sorted by name) unique to shelf tiles
fn materials_shelf(step_seconds: f32, pixels_per_point: f32) -> (Harness<'static, TextureCraftApp>, Vec<&'static SmartMaterial>) {
    let session = texturecraft_engine::sample_session(256, 64).unwrap();
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 960.0))
        .with_step_dt(step_seconds)
        .with_pixels_per_point(pixels_per_point)
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    harness.state_mut().ui.shelf_tab = 0;
    harness.run_steps(4);

    let mut plain: Vec<_> = MATERIALS.iter().filter(|material| !material.smart).collect();
    plain.sort_by_key(|material| material.label.to_lowercase());
    let unique: Vec<_> = plain.into_iter().filter(|material| harness.query_all_by_label(material.label).count() == 1).take(2).collect();
    assert_eq!(unique.len(), 2, "two materials with unique names");
    (harness, unique)
}

/// Largest drawn texture in pixels, excluding fonts and images below `min_side` points on either side (a wide strip is not a big preview)
fn largest_drawn_texture(h: &Harness<'_, TextureCraftApp>, min_side: f32) -> Option<[usize; 2]> {
    let textures = h.ctx.tex_manager();
    let textures = textures.read();
    h.output()
        .shapes
        .iter()
        .filter(|clipped| clipped.shape.texture_id() != egui::TextureId::default() && clipped.shape.visual_bounding_rect().size().min_elem() >= min_side)
        .filter_map(|clipped| textures.meta(clipped.shape.texture_id()).map(|meta| meta.size))
        .max()
}

#[test]
fn high_dpi_smart_mask_hover_stays_within_the_renderer_limit() {
    use texturecraft_engine::smart_masks::SMART_MASKS;

    check_high_dpi_orb_hover(MASKS_TAB, SMART_MASKS[0].label);
}

// Coverage instrumentation makes the 512px software-rendered preview substantially slower.
fn high_dpi_worker_timeout() -> Duration {
    if std::env::var_os("LLVM_PROFILE_FILE").is_some() || std::env::var("RUSTFLAGS").is_ok_and(|f| f.contains("instrument-coverage")) {
        Duration::from_secs(600)
    } else {
        WORKER_TIMEOUT
    }
}

fn check_high_dpi_orb_hover(shelf_tab: usize, label: &str) {
    use texturecraft_engine::orb_preview::MAX_PREVIEW_SIZE_PX;

    let (mut harness, _) = materials_shelf(STEP_SECONDS, 3.0);
    harness.state_mut().ui.shelf_tab = shelf_tab;
    harness.run_steps(4);
    assert_eq!(harness.ctx.pixels_per_point(), 3.0, "the test uses the native 300% display scale");
    harness.get_by_role_and_label(egui::Role::ListItem, label).hover();

    // The pointer rests past the tooltip delay, then the preview renders
    harness.run_steps((DELAY / f64::from(STEP_SECONDS)).ceil() as usize + 1);
    let started = Instant::now();
    while largest_drawn_texture(&harness, BIG_PREVIEW_SIZE).is_none_or(|size| size[0].max(size[1]) < MAX_PREVIEW_SIZE_PX)
        && started.elapsed() < high_dpi_worker_timeout()
    {
        harness.run_steps(1);
        std::thread::sleep(Duration::from_millis(20));
    }
    let largest = largest_drawn_texture(&harness, BIG_PREVIEW_SIZE).expect("the tip draws a preview");
    assert!(largest[0].max(largest[1]) <= MAX_PREVIEW_SIZE_PX, "the tip uses a bounded big preview at 300% scale: {largest:?}");
}

#[test]
fn a_tiles_hover_tip_names_the_tile_under_its_preview() {
    let (mut harness, materials) = materials_shelf(STEP_SECONDS, 1.0);
    let label = materials[0].label;
    assert_eq!(harness.query_all_by_label(label).count(), 1, "before the hover only the tile shows the name");

    harness.get_by_role_and_label(egui::Role::ListItem, label).hover();
    harness.run_steps((DELAY / f64::from(STEP_SECONDS)).ceil() as usize + 1);
    assert!(harness.query_all_by_label(label).count() > 1, "the tip shows the name beside the tile's own");
}
