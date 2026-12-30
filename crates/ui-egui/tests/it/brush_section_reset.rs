//! Each band of the Brush section has a reset that puts back only that band's settings, grouped as the reference groups them

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use texturecraft_engine::paint::{Alignment, BrushAlpha, BrushSettings, Symmetry};
use texturecraft_ui_egui::TextureCraftApp;

/// The default window; Properties shows only the top of the brush there, so lower bands are scrolled to
const WINDOW_SIZE: egui::Vec2 = egui::vec2(1600.0, 960.0);

/// Frames for the first layout and fonts to settle
const STARTUP_FRAMES: usize = 4;

/// Frames for a click to reach the brush settings and the panel
const SETTLE_FRAMES: usize = 3;

/// Puts one section's fields of the first brush back to the second's values
type SectionReset = fn(&mut BrushSettings, &BrushSettings);

/// Each band's title and its reset
const SECTIONS: [(&str, SectionReset); 5] = [
    ("Size", |brush, defaults| {
        (brush.size, brush.size_pressure, brush.min_size, brush.spacing) = (defaults.size, defaults.size_pressure, defaults.min_size, defaults.spacing)
    }),
    ("Opacity", |brush, defaults| (brush.flow, brush.opacity) = (defaults.flow, defaults.opacity)),
    ("Orientation", |brush, defaults| (brush.angle, brush.follow_path) = (defaults.angle, defaults.follow_path)),
    ("Jitter", |brush, defaults| {
        (brush.jitter_size, brush.jitter_angle, brush.jitter_flow, brush.jitter_position) =
            (defaults.jitter_size, defaults.jitter_angle, defaults.jitter_flow, defaults.jitter_position)
    }),
    ("Projection", |brush, defaults| {
        (brush.alignment, brush.backface_culling, brush.angle_fade, brush.screen_space, brush.depth) =
            (defaults.alignment, defaults.backface_culling, defaults.angle_fade, defaults.screen_space, defaults.depth)
    }),
];

/// A valid brush with every section field changed and a custom alpha that resets must preserve
fn changed_brush() -> BrushSettings {
    BrushSettings {
        size: 0.1,
        min_size: 0.5,
        size_pressure: false,
        screen_space: true,
        flow: 0.5,
        opacity: 0.6,
        spacing: 0.5,
        hardness: 0.9,
        angle: 45.0,
        follow_path: true,
        jitter_size: 0.5,
        jitter_angle: 0.4,
        jitter_flow: 0.3,
        jitter_position: 1.0,
        alignment: Alignment::Camera,
        backface_culling: false,
        angle_fade: (30.0, 60.0),
        depth: 2.0,
        lazy: 50.0,
        symmetry: Symmetry { x: true, y: true, z: true, radial: 4, axis: 2, ..Symmetry::default() },
        alpha: BrushAlpha::Star,
        ..BrushSettings::default()
    }
}

/// The app showing the brush in Properties, set to `brush`
fn app_with_brush(brush: BrushSettings) -> Harness<'static, TextureCraftApp> {
    let session = texturecraft_engine::sample_session(256, 64).unwrap();
    let mut harness = Harness::builder()
        .with_size(WINDOW_SIZE)
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));

    // The labels below are English; a first run would speak the system's language
    harness.state_mut().ui.prefs.language = "en".into();
    harness.state_mut().session.tool.brush = brush;
    harness.run_steps(STARTUP_FRAMES);

    harness
}

/// The band titled `title` in Properties: the rightmost, as the top bar has a Size too
fn band<'tree>(harness: &'tree Harness<'_, TextureCraftApp>, title: &str) -> egui_kittest::Node<'tree> {
    harness
        .query_all_by_role(egui::Role::Button)
        .filter(|node| node.accesskit_node().label().as_deref() == Some(title))
        .max_by(|a, b| a.rect().left().total_cmp(&b.rect().left()))
        .unwrap_or_else(|| panic!("no {title} band"))
}

/// The reset on the band titled `title`
fn reset_icon<'tree>(harness: &'tree Harness<'_, TextureCraftApp>, title: &str) -> egui_kittest::Node<'tree> {
    let band = band(harness, title).rect();
    harness
        .query_all_by_role(egui::Role::Button)
        .find(|node| node.accesskit_node().label().as_deref() == Some("Restore defaults") && node.rect().y_range().intersects(band.y_range()))
        .unwrap_or_else(|| panic!("no reset on the {title} band"))
}

/// Scrolls the band titled `title` into view: Properties shows only what is in view
fn show_band(harness: &mut Harness<'_, TextureCraftApp>, title: &str) {
    band(harness, title).scroll_to_me();
    harness.run_steps(SETTLE_FRAMES);
}

/// Scrolls the band titled `title` into view and clicks its reset
fn click_reset(harness: &mut Harness<'_, TextureCraftApp>, title: &str) {
    show_band(harness, title);

    reset_icon(harness, title).click();
    harness.run_steps(SETTLE_FRAMES);
}

#[test]
fn each_reset_puts_back_only_its_own_section() {
    let defaults = BrushSettings::default();

    for (title, reset_section) in SECTIONS {
        let mut harness = app_with_brush(changed_brush());
        show_band(&mut harness, title);
        assert!(!reset_icon(&harness, title).accesskit_node().is_disabled(), "the {title} reset is enabled once its section changed");
        let history = harness.state().session.history_labels();

        click_reset(&mut harness, title);

        let mut expected = changed_brush();
        reset_section(&mut expected, &defaults);
        assert_eq!(harness.state().session.tool.brush, expected, "resetting {title}");
        assert_eq!(harness.state().session.history_labels(), history, "resetting {title} adds no undo step");
    }
}

#[test]
fn at_the_defaults_the_reset_icons_are_inert() {
    let mut harness = app_with_brush(BrushSettings::default());

    for (title, _) in SECTIONS {
        show_band(&mut harness, title);
        assert!(reset_icon(&harness, title).accesskit_node().is_disabled(), "the {title} reset is disabled at the defaults");

        click_reset(&mut harness, title);

        assert_eq!(harness.state().session.tool.brush, BrushSettings::default(), "the {title} reset is inert");
    }
}
