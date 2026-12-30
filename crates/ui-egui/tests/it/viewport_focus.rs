//! The 3D and 2D views as canvases: Tab on one hides and shows the UI, and the keys of the viewport work with a view
//! focused as with nothing focused.

use craft::ui::dialog::StandardPrompt;
use craft::ui::shell::chrome_state;
use egui::{Event, Key, Modifiers, PointerButton, Pos2, Role, ViewportId};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use serde_json::json;
use texturecraft_engine::{Session, Tool, execute};
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::state::ViewLayout;

type AppHarness = Harness<'static, TextureCraftApp>;

/// The accessible names of the two views
const VIEW_3D: &str = "3D view";
const VIEW_2D: &str = "2D view";

fn harness(session: Session, layout: ViewLayout) -> AppHarness {
    let mut h = Harness::builder()
        .with_size(egui::vec2(1600.0, 960.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    h.state_mut().ui.prefs.language = "en".into();
    h.state_mut().ui.layout = layout;
    h.run_steps(4);
    h
}

fn sample() -> Session {
    texturecraft_engine::sample_session(256, 64).unwrap()
}

fn view_focused(h: &AppHarness, view: &str) -> bool {
    h.get_by_role_and_label(Role::Canvas, view).accesskit_node().is_focused()
}

/// Focus the canvas named `view`
fn focus(h: &mut AppHarness, view: &str) {
    h.get_by_role_and_label(Role::Canvas, view).focus();
    h.run_steps(2);
    assert!(view_focused(h, view), "{view} takes the focus");
}

fn press(h: &mut AppHarness, modifiers: Modifiers, key: Key) {
    h.key_press_modifiers(modifiers, key);
    h.run_steps(3);
}

fn hidden(h: &AppHarness) -> bool {
    chrome_state(&h.ctx, ViewportId::ROOT).chrome_hidden
}

#[test]
fn every_drawn_view_holds_the_focus_and_toggles_the_ui_with_and_without_a_project() {
    for layout in [ViewLayout::Only3D, ViewLayout::Only2D, ViewLayout::Split] {
        for project in [true, false] {
            let probe = harness(if project { sample() } else { Session::closed().unwrap() }, layout);
            let shown: Vec<&str> = [VIEW_3D, VIEW_2D].into_iter().filter(|view| probe.query_by_role_and_label(Role::Canvas, view).is_some()).collect();
            drop(probe);
            assert!(!shown.is_empty(), "{layout:?}, project {project}: the layout shows a view");

            for view in shown {
                let mut h = harness(if project { sample() } else { Session::closed().unwrap() }, layout);
                for focus_view in [false, true] {
                    if focus_view {
                        focus(&mut h, view);
                    }
                    for shown_next in [false, true] {
                        press(&mut h, Modifiers::NONE, Key::Tab);
                        assert_eq!(hidden(&h), !shown_next, "{view}, project {project}, focused {focus_view}");
                        if focus_view {
                            assert!(view_focused(&h, view), "{view} keeps the focus, project {project}");
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn shortcuts_run_with_a_view_focused() {
    for view in [VIEW_3D, VIEW_2D] {
        let mut h = harness(sample(), ViewLayout::Split);
        let name = h.state().session.doc.project.layers[&h.state().session.selected_layer().unwrap()].name.clone();
        // The row and its name both carry the layer's name; either point is over the Layers panel
        let row = h.get_all_by_label(&name).next().expect("the selected layer's row").rect().center();
        focus(&mut h, view);
        let layers = |h: &AppHarness| h.state().session.doc.project.layers.len();
        let before = layers(&h);
        h.event(Event::Copy);
        h.run_steps(3);
        assert!(h.state().session.clipboard.is_some(), "Ctrl+C copies the layer");
        h.event(Event::Paste("Layer".into()));
        h.run_steps(3);
        assert!(layers(&h) > before, "Ctrl+V pastes it");
        press(&mut h, Modifiers::COMMAND, Key::Z);
        assert_eq!(layers(&h), before, "Ctrl+Z takes it back");

        let size = h.state().session.tool.brush.size;
        press(&mut h, Modifiers::NONE, Key::CloseBracket);
        assert!(h.state().session.tool.brush.size > size, "] grows the brush");

        h.hover_at(row);
        h.run_steps(1);
        let selected = h.state().session.selected_layers();
        press(&mut h, Modifiers::COMMAND, Key::A);
        assert_eq!(h.state().session.selected_layers(), selected, "Select all layers has no default shortcut");
        h.state_mut().ui.keymap.insert("ui.selectAllLayers".into(), "Ctrl+A".into());
        h.run_steps(2);
        press(&mut h, Modifiers::COMMAND, Key::A);
        let session = &h.state().session;
        let every_row = texturecraft_engine::layer_selection::stack_rows(&session.doc.project, 0, true);
        assert_eq!(session.selected_layers().len(), every_row.len(), "Ctrl+A over the Layers panel selects every row");
        assert!(view_focused(&h, view));
    }
}

#[test]
fn the_path_keys_work_with_the_view_focused() {
    let mut session = sample();
    execute(&mut session, "layer.add.paint", &json!(null)).unwrap();
    execute(&mut session, "tool.select", &json!({"tool": "path"})).unwrap();
    let mut h = harness(session, ViewLayout::Only2D);
    let place = |h: &mut AppHarness| {
        execute(&mut h.state_mut().session, "tool.path", &json!({"uvPoints": [[0.2, 0.5], [0.5, 0.5], [0.8, 0.5]], "commit": false})).unwrap();
        h.run_steps(3);
    };
    let points = |h: &AppHarness| h.state().session.tool.path.points.len();
    focus(&mut h, VIEW_2D);

    place(&mut h);
    press(&mut h, Modifiers::NONE, Key::Backspace);
    assert_eq!(points(&h), 2, "Backspace removes one point");
    let (effect, index) = h.state().session.tool.path.editing.unwrap();
    press(&mut h, Modifiers::NONE, Key::Enter);
    assert!(points(&h) == 0 && h.state().session.paths(effect).is_some_and(|paths| paths.get(index).is_some()), "Enter applies the path");

    place(&mut h);
    assert_eq!(points(&h), 3);
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert_eq!(points(&h), 0, "Escape cancels the next one");
    assert!(view_focused(&h, VIEW_2D));
}

#[test]
fn path_keys_wait_behind_a_dialog() {
    let mut session = sample();
    execute(&mut session, "layer.add.paint", &json!(null)).unwrap();
    execute(&mut session, "tool.select", &json!({"tool": "path"})).unwrap();
    execute(&mut session, "tool.path", &json!({"uvPoints": [[0.2, 0.5], [0.5, 0.5], [0.8, 0.5]], "commit": false})).unwrap();
    let mut h = harness(session, ViewLayout::Only2D);
    focus(&mut h, VIEW_2D);
    let ctx = h.ctx.clone();
    texturecraft_ui_egui::menus::invoke(h.state_mut(), &ctx, "ui.about");
    h.run_steps(3);

    for key in [Key::Backspace, Key::Enter] {
        press(&mut h, Modifiers::NONE, key);
        assert_eq!(h.state().session.tool.path.points.len(), 3, "{key:?} leaves the path untouched behind About");
    }
}

#[test]
fn held_keys_work_with_the_view_focused() {
    let mut session = sample();
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(4, 4, image::Rgba([255, 255, 255, 255])).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
    let image = session.import_resource_bytes("logo.png", png).unwrap();
    execute(&mut session, "tool.stencil", &json!({"image": image})).unwrap();
    session.tool.tool = Tool::Projection;
    let mut h = harness(session, ViewLayout::Only3D);
    focus(&mut h, VIEW_3D);

    let scale = |h: &AppHarness| h.state().session.tool.stencil.as_ref().unwrap().scale;
    let (before, yaw) = (scale(&h), h.state().session.camera.yaw);
    hold_and_right_drag(&mut h, Key::S);
    assert_ne!(scale(&h), before, "S + right drag scales the stencil");
    assert_eq!(h.state().session.camera.yaw, yaw, "instead of turning the camera");
    assert!(view_focused(&h, VIEW_3D));

    let previous = scale(&h);
    h.state_mut().ui.keymap.insert("ui.hold.stencil".into(), "K".into());
    hold_and_right_drag(&mut h, Key::S);
    assert_eq!(scale(&h), previous, "the old key is released");
    hold_and_right_drag(&mut h, Key::K);
    assert_ne!(scale(&h), previous, "the new key acts on the stencil");

    let previous = scale(&h);
    let rotation = h.state().session.tool.stencil.as_ref().unwrap().rotation;
    h.state_mut().ui.keymap.insert("mouse.stencil.scale".into(), String::new());
    h.state_mut().ui.keymap.insert("mouse.stencil.snap".into(), "K+RMB".into());
    hold_and_right_drag(&mut h, Key::K);
    assert_eq!(scale(&h), previous);
    assert_ne!(h.state().session.tool.stencil.as_ref().unwrap().rotation, rotation, "snap uses its new button");
}

fn hold_and_right_drag(h: &mut AppHarness, key: Key) {
    let from = h.state().viewport_rect.center();
    let button = |h: &mut AppHarness, pos: Pos2, pressed| {
        h.event(Event::PointerButton { pos, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
    };
    h.event(Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.hover_at(from);
    button(h, from, true);
    h.run_steps(2);
    for step in 1..=4 {
        h.hover_at(from + egui::vec2(15.0 * step as f32, 0.0));
        h.run_steps(1);
    }
    button(h, from + egui::vec2(60.0, 0.0), false);
    h.event(Event::Key { key, physical_key: Some(key), pressed: false, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(3);
}

#[test]
fn escape_and_enter_answer_a_question_with_a_view_focused() {
    for (key, reset) in [(Key::Escape, false), (Key::Enter, true)] {
        // The question opens over the focused view, which takes no focus while it waits
        let mut h = harness(sample(), ViewLayout::Only3D);
        // The view holds the focus when the question opens over it
        focus(&mut h, VIEW_3D);
        let ctx = h.ctx.clone();
        texturecraft_ui_egui::menus::invoke(h.state_mut(), &ctx, "ui.resetUi");
        h.run_steps(3);
        assert!(h.state().framework_dialogs.is_open::<StandardPrompt>(), "the question is open");
        press(&mut h, Modifiers::NONE, key);
        assert!(!h.state().framework_dialogs.is_open::<StandardPrompt>(), "{key:?} answers the question");
        assert_eq!(h.state().ui.layout == ViewLayout::Split, reset, "only Enter resets the layout");
    }
}

#[test]
fn a_viewport_button_can_share_an_application_action_with_a_key() {
    let mut h = harness(sample(), ViewLayout::Only3D);
    h.state_mut().ui.keymap.insert("ui.hideUi".into(), "F7\nShift+LMB".into());
    h.run_steps(3);
    focus(&mut h, VIEW_3D);
    let pos = h.state().viewport_rect.center();
    h.hover_at(pos);
    h.run_steps(2);
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::SHIFT });
        h.run_steps(2);
    }
    assert!(hidden(&h), "the pointer press runs the command once");
    press(&mut h, Modifiers::NONE, Key::F7);
    assert!(!hidden(&h), "the keyboard alternative is still bound");
}
