//! Window ▸ Reset panel layout puts back only the panels; Reset UI asks before it resets the view too.

use craft::ui::dialog::StandardPrompt;
use craft::ui::shell::chrome_state;
use egui::{Key, Role, ViewportId};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::docking::Panel;
use texturecraft_ui_egui::state::{Mode, ViewLayout};

/// A 2D view zoom no reset gives
const CHANGED_ZOOM: f64 = 2.5;

/// An app with the Assets panel closed, a changed view split, zoom, wireframe and mode.
fn changed_app() -> Harness<'static, TextureCraftApp> {
    let session = texturecraft_engine::sample_session(256, 64).unwrap();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1600.0, 960.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    h.state_mut().ui.prefs.language = "en".into();
    h.run_steps(4);

    let ui = &mut h.state_mut().ui;
    ui.dock.close(Panel::Assets);
    ui.layout = ViewLayout::Only3D;
    ui.uv_view.zoom = CHANGED_ZOOM;
    ui.mesh_wireframe = true;
    ui.mode = Mode::Rendering;
    h.run_steps(2);
    h
}

/// An app on a fresh interface, as many frames in as [`changed_app`] and a reset leave theirs: the 2D pass keeps the
/// view it shows, so a fresh interface's 2D view is the fitted one the pane drew.
fn fresh_app() -> Harness<'static, TextureCraftApp> {
    let session = texturecraft_engine::sample_session(256, 64).unwrap();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1600.0, 960.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    h.run_steps(4);
    h
}

fn invoke(h: &mut Harness<'_, TextureCraftApp>, id: &str) {
    let ctx = h.ctx.clone();
    texturecraft_ui_egui::menus::invoke(h.state_mut(), &ctx, id);
    h.run_steps(2);
}

fn prompt_open(h: &Harness<'_, TextureCraftApp>) -> bool {
    h.state().framework_dialogs.is_open::<StandardPrompt>()
}

fn view_kept(h: &Harness<'_, TextureCraftApp>) -> bool {
    let ui = &h.state().ui;
    ui.layout == ViewLayout::Only3D && ui.uv_view.zoom == CHANGED_ZOOM && ui.mesh_wireframe && ui.mode == Mode::Rendering
}

fn everything_reset(h: &Harness<'_, TextureCraftApp>) {
    let ui = &h.state().ui;
    assert!(ui.dock.is_open(Panel::Assets));
    assert_eq!((ui.layout, ui.mesh_wireframe, ui.mode), (ViewLayout::Split, false, Mode::Painting));
    assert_ne!(ui.uv_view.zoom, CHANGED_ZOOM);
    assert_eq!(ui.uv_view, fresh_app().state().ui.uv_view, "the 2D view is the one a fresh interface shows");
    assert_eq!(ui.prefs.language, texturecraft_ui_egui::i18n::SYSTEM_LANGUAGE);
}

#[test]
fn reset_panel_layout_restores_the_panels_and_keeps_the_view() {
    let mut h = changed_app();
    assert!(!h.state().ui.dock.is_open(Panel::Assets));
    invoke(&mut h, "ui.resetPanelLayout");
    assert!(h.state().ui.dock.is_open(Panel::Assets), "the closed panel is back");
    assert!(view_kept(&h), "view split, zoom, wireframe and mode stay");
    assert!(!prompt_open(&h), "no question for the panel reset");
}

#[test]
fn reset_ui_ok_resets_everything_as_before() {
    let mut h = changed_app();

    invoke(&mut h, "ui.resetUi");
    h.get_by_role_and_label(Role::Button, "Reset").click();
    // The 2D view frames its texture in the frame after the reset
    h.run_steps(4);

    assert!(!prompt_open(&h));
    everything_reset(&h);
}

#[test]
fn the_menu_invoke_command_asks_first_like_a_click() {
    let mut h = changed_app();
    let ctx = h.ctx.clone();
    let reply = texturecraft_ui_egui::control::handle(h.state_mut(), &ctx, "ui.menu.invoke", &serde_json::json!({"id": "ui.resetUi"}));
    h.run_steps(2);
    assert!(reply.get("error").is_none(), "{reply}");
    assert!(prompt_open(&h), "the question is open");
    assert!(!h.state().ui.dock.is_open(Panel::Assets), "nothing is reset before the answer");
    assert!(view_kept(&h));
}

#[test]
fn the_ui_reset_control_command_resets_without_asking() {
    let mut h = changed_app();
    let ctx = h.ctx.clone();

    let reply = texturecraft_ui_egui::control::handle(h.state_mut(), &ctx, "ui.reset", &serde_json::Value::Null);
    h.run_steps(2);

    assert!(reply.get("error").is_none(), "{reply}");
    assert!(!prompt_open(&h), "no question for a script");
    everything_reset(&h);
}

#[test]
fn escape_cancels_the_question_even_when_a_shortcut_binds_it() {
    let mut h = changed_app();
    h.state_mut().ui.keymap.insert("window.toggle_panels".into(), "Escape".into());
    h.run_steps(2);
    invoke(&mut h, "ui.resetUi");
    assert!(prompt_open(&h));
    h.key_press(Key::Escape);
    h.run_steps(2);
    assert!(!prompt_open(&h), "Escape closed the question");
    let chrome = chrome_state(&h.ctx, ViewportId::ROOT);
    assert!(!chrome.chrome_hidden && !chrome.panels_hidden, "and did not run the command bound to it");
    assert!(view_kept(&h) && !h.state().ui.dock.is_open(Panel::Assets));
}
