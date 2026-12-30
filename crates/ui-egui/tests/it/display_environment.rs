//! Display Settings > Environment: the environment picker with its drop slot, the slider ranges, the shadow gate, and the section greyed in mesh-map views.

use egui::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use serde_json::json;
use texturecraft_engine::core::project::DisplaySettings;
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::docking::Panel;
use texturecraft_ui_egui::shelf::Asset;

const SETTLE: usize = 3;

fn app() -> Harness<'static, TextureCraftApp> {
    let session = texturecraft_engine::sample_session(256, 64).unwrap();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1600.0, 1400.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    h.state_mut().ui.prefs.language = "en".into();
    h.run_steps(4);
    // Display Settings sits in the icon column: Window ▸ Views shows it in its flyout
    let ctx = h.ctx.clone();
    texturecraft_ui_egui::menus::invoke(h.state_mut(), &ctx, "ui.view.display");
    h.run_steps(4);
    h
}

fn display(h: &Harness<'_, TextureCraftApp>) -> DisplaySettings {
    h.state().session.doc.project.display.clone()
}

/// Focuses the slider field named `label` and presses `key` on it, as a keyboard user does
fn press(h: &mut Harness<'_, TextureCraftApp>, label: &str, key: egui::Key) {
    h.get_by_role_and_label(Role::Slider, label).scroll_to_me();
    h.run_steps(SETTLE);
    h.get_by_role_and_label(Role::Slider, label).focus();
    h.run_steps(2);
    h.key_press(key);
    h.run_steps(SETTLE);
}

/// The environment slot, which shows the environment's name
fn slot<'a>(h: &'a Harness<'_, TextureCraftApp>) -> egui_kittest::Node<'a> {
    h.get_all_by_label("Environment Map").next().expect("the environment slot")
}

/// Press at `from`, move to `to` in steps and release: a flyout's grip dragged out floats its panel there
fn float_by_grip(h: &mut Harness<'_, TextureCraftApp>, from: egui::Pos2, to: egui::Pos2) {
    h.hover_at(from);
    h.event(egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    h.run_steps(1);
    for step in 1..=SETTLE {
        h.event(egui::Event::PointerMoved(from + (to - from) * (step as f32 / SETTLE as f32)));
        h.run_steps(1);
    }
    h.event(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    h.run_steps(SETTLE);
}

#[test]
fn the_sliders_clamp_drags_to_their_supported_ranges() {
    let mut h = app();

    press(&mut h, "Environment Opacity", egui::Key::End);
    assert!(display(&h).env_opacity >= 1.0, "opacity ends at the top of its range");

    press(&mut h, "Environment Blur", egui::Key::End);
    assert!(display(&h).env_blur >= 1.0, "blur ends at the top of its range");

    press(&mut h, "Environment Exposure (EV)", egui::Key::End);
    let highest = display(&h).env_exposure;
    assert!(highest > 0.0, "exposure reaches its upper limit: {highest}");
    press(&mut h, "Environment Exposure (EV)", egui::Key::Home);
    let lowest = display(&h).env_exposure;
    assert!(lowest < 0.0 && lowest == -highest, "exposure reaches the opposite limit: {lowest} against {highest}");
}

#[test]
fn the_slot_shows_the_environment_name_and_the_picker_lists_thumbnails() {
    let mut h = app();
    slot(&h).scroll_to_me();
    h.run_steps(SETTLE);
    slot(&h).click();
    h.run_steps(SETTLE);

    for name in texturecraft_render::ibl::ENVIRONMENTS {
        assert!(h.query_all_by_label(name).next().is_some(), "{name} is offered");
    }
    h.get_by_label("Night").click();
    h.run_steps(SETTLE);
    assert_eq!(display(&h).environment, "Night");
    // The slot is a picker field: the environment it shows is the field's value
    assert_eq!(h.get_by_role_and_label(Role::ComboBox, "Environment Map").value().as_deref(), Some("Night"), "the slot now names it");
}

#[test]
fn an_image_dropped_on_the_slot_becomes_the_environment() {
    let mut h = app();
    let mut hdr = Vec::new();
    let img = image::Rgb32FImage::from_fn(8, 4, |_, y| image::Rgb([if y < 2 { 10.0 } else { 0.5 }; 3]));
    image::DynamicImage::ImageRgb32F(img).write_to(&mut std::io::Cursor::new(&mut hdr), image::ImageFormat::Hdr).unwrap();
    let name = h.state_mut().session.import_resource_bytes("sky.hdr", hdr).unwrap();
    h.run_steps(SETTLE);

    // A press in the Assets panel closes the flyout, as any press outside it does: the panel is dragged out by its
    // grip first, so it stays open beside the Assets panel through the drag
    let grip = h.get_by_role_and_label(Role::Tab, "Display Settings").rect().center();
    float_by_grip(&mut h, grip, egui::pos2(800.0, 500.0));
    assert!(h.state().ui.flyout.is_none() && h.state().ui.dock.is_visible(Panel::Display), "Display Settings floats");

    slot(&h).scroll_to_me();
    h.run_steps(SETTLE);
    let at = slot(&h).rect().center();
    crate::shelf_drop::drop_asset(&mut h, Asset::Texture(name.clone()), at);
    h.run_steps(SETTLE);

    assert_eq!(display(&h).environment, format!("resource:{name}"));
    assert_eq!(h.get_by_role_and_label(Role::ComboBox, "Environment Map").value().as_deref(), Some(name.as_str()), "the slot names the image");
}

#[test]
fn the_environment_section_is_greyed_while_a_mesh_map_shows() {
    let mut h = app();
    slot(&h).scroll_to_me();
    h.run_steps(SETTLE);
    assert!(!slot(&h).accesskit_node().is_disabled());

    h.state_mut().run("viewport.view", json!({"mode": "map:ambientOcclusion"}));
    h.run_steps(SETTLE);
    assert!(slot(&h).accesskit_node().is_disabled(), "the slot is greyed in a mesh-map mode");
    assert!(h.get_by_role_and_label(Role::CheckBox, "Cast shadows").accesskit_node().is_disabled(), "so is the rest of the section");

    h.state_mut().run("viewport.view", json!({"mode": "material"}));
    h.run_steps(SETTLE);
    assert!(!slot(&h).accesskit_node().is_disabled());
}

#[test]
fn the_shadow_quality_rows_work_only_while_shadows_are_on() {
    let mut h = app();
    assert!(!display(&h).shadows);
    h.get_by_role_and_label(Role::CheckBox, "Cast shadows").scroll_to_me();
    h.run_steps(SETTLE);
    assert!(h.get_by_role_and_label(Role::ComboBox, "Computation mode").accesskit_node().is_disabled(), "Computation mode waits for Shadows");
    assert!(h.get_by_role_and_label(Role::Slider, "Shadows opacity").accesskit_node().is_disabled(), "Shadows opacity waits for Shadows");

    h.get_by_role_and_label(Role::CheckBox, "Cast shadows").click();
    h.run_steps(SETTLE);
    assert!(display(&h).shadows);
    assert!(!h.get_by_role_and_label(Role::ComboBox, "Computation mode").accesskit_node().is_disabled());
    assert!(!h.get_by_role_and_label(Role::Slider, "Shadows opacity").accesskit_node().is_disabled());

    let before = display(&h).shadow_opacity;
    press(&mut h, "Shadows opacity", egui::Key::Home);
    assert!(display(&h).shadow_opacity < before, "the slider sets the opacity");
}
