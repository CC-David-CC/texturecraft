//! Key presses reach the runtime's key stage with TextureCraft's catalog and stored shortcuts, and
//! run the commands bound to them.

use egui::{Event, Key, Modifiers, OutputCommand};
use egui_kittest::Harness;
use serde_json::json;
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::docking::Panel;
use texturecraft_ui_egui::state::ViewLayout;

type Shell = Harness<'static, TextureCraftApp>;

/// What a row of [`keys_fire_their_catalog_commands`] expects once its keys ran.
type Fired = Box<dyn Fn(&Shell) -> bool>;

fn harness() -> Shell {
    let session = texturecraft_engine::sample_session(256, 64).unwrap();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1600.0, 960.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    h.run_steps(4);
    h
}

fn press(key: Key, modifiers: Modifiers, repeat: bool) -> Event {
    Event::Key { key, physical_key: None, pressed: true, repeat, modifiers }
}

fn layer_count(h: &Shell) -> usize {
    h.state().session.doc.project.layers.len()
}

fn camera_angles(h: &Shell) -> (f32, f32) {
    (h.state().session.camera.yaw, h.state().session.camera.pitch)
}

/// A key row: the command, how the shell runs it, the key events that fire it
type KeyRow = (&'static str, fn(&mut Shell) -> Fired, Vec<Event>);

#[test]
fn keys_fire_their_catalog_commands() {
    let rows: [KeyRow; 3] = [
        (
            "a stored F7 runs layer.add.fill, which has no default key",
            |h: &mut Shell| -> Fired {
                h.state_mut().ui.keymap.insert("layer.add.fill".into(), "F7".into());
                let before = layer_count(h);
                Box::new(move |h: &Shell| layer_count(h) == before + 1)
            },
            vec![press(Key::F7, Modifiers::NONE, false)],
        ),
        (
            "a pasted image is the paste shortcut",
            |h: &mut Shell| -> Fired {
                h.event(Event::Copy);
                h.run_steps(3);
                assert!(h.state().session.clipboard.is_some(), "Copy copied the layer");
                let before = layer_count(h);
                Box::new(move |h: &Shell| layer_count(h) > before)
            },
            vec![Event::PasteImage(std::sync::Arc::new(egui::ColorImage::filled([1, 1], egui::Color32::WHITE)))],
        ),
        (
            "a stored Shift+Period (>) selects the next camera",
            |h: &mut Shell| -> Fired {
                h.state_mut().ui.keymap.insert("camera.next".into(), "Shift+Period".into());
                let session = &mut h.state_mut().session;
                texturecraft_engine::execute(session, "camera.add", &json!({"name": "A"})).unwrap();
                let first = (session.camera.yaw, session.camera.pitch);
                texturecraft_engine::execute(session, "camera.snapRotate.left", &json!({})).unwrap();
                texturecraft_engine::execute(session, "camera.add", &json!({"name": "B"})).unwrap();
                assert_ne!(camera_angles(h), first, "the second camera looks elsewhere");

                // The last saved camera is shown: the next one is the first
                Box::new(move |h: &Shell| camera_angles(h) == first)
            },
            vec![press(Key::Period, Modifiers::SHIFT, false)],
        ),
    ];

    for (row, setup, events) in rows {
        let mut h = harness();
        let fired = setup(&mut h);
        h.run_steps(2);
        assert!(!fired(&h), "{row}: nothing ran it before its key");
        for event in events {
            h.event(event);
        }
        // The camera glides to the view it was sent to
        h.run_steps(8);
        assert!(fired(&h), "{row}");
    }
}

#[test]
fn a_held_key_runs_its_command_again() {
    let mut h = harness();
    let size = |h: &Shell| h.state().session.tool.brush.size;

    // Leave room to grow under the largest brush
    h.state_mut().session.tool.brush.size *= 0.5;
    h.run_steps(2);
    let before = size(&h);

    h.event(press(Key::CloseBracket, Modifiers::NONE, false));
    h.run_steps(2);
    let pressed = size(&h);
    assert!(pressed > before, "] grows the brush");

    h.event(press(Key::CloseBracket, Modifiers::NONE, true));
    h.run_steps(2);
    assert!(size(&h) > pressed, "the held key's repeat grows it again");
}

#[test]
fn browser_capture_follows_bake_changes_in_the_stored_keymap() {
    use texturecraft_ui_egui::keymap::{Keymap, captured, sync_captured};

    let mut keymap = Keymap::from([("edit.undo".into(), String::new())]);
    let bake_modifiers = Modifiers::COMMAND | Modifiers::SHIFT;

    sync_captured(&keymap);
    assert!(captured(bake_modifiers, Key::B));

    keymap.insert("ui.mode.bake".into(), String::new());
    sync_captured(&keymap);
    assert!(!captured(bake_modifiers, Key::B));

    // Keys are admitted in sorted order. Fill the resolver after Bake but before Frame.
    for index in 0..craft::keymap::MAX_COMMANDS {
        keymap.insert(format!("unused.{index}"), String::new());
    }
    keymap.insert("viewport.frame".into(), "Ctrl+Shift+B".into());
    sync_captured(&keymap);

    assert!(!captured(bake_modifiers, Key::B), "an ignored binding leaves the browser shortcut free");

    sync_captured(&Keymap::new());
    assert!(captured(bake_modifiers, Key::B), "reset restores capture");
}

#[test]
fn a_custom_ctrl_shift_z_redoes_the_undone_step() {
    let mut harness = harness();
    texturecraft_engine::execute(&mut harness.state_mut().session, "layer.add.fill", &serde_json::Value::Null).unwrap();
    let labels_after_add = harness.state().session.history_labels();

    harness.state_mut().session.undo().unwrap();
    harness.run_steps(2);

    assert_ne!(harness.state().session.history_labels(), labels_after_add, "the step is undone");

    harness.event(press(Key::Z, Modifiers::COMMAND | Modifiers::SHIFT, false));
    harness.run_steps(2);

    assert_ne!(harness.state().session.history_labels(), labels_after_add, "Shift+Z isn't a default redo binding");
    harness.state_mut().ui.keymap.insert("edit.redo".into(), "Ctrl+Shift+Z".into());
    harness.run_steps(2);
    harness.event(press(Key::Z, Modifiers::COMMAND | Modifiers::SHIFT, false));
    harness.run_steps(2);

    assert_eq!(harness.state().session.history_labels(), labels_after_add);
}

#[test]
fn a_shortcut_stored_in_the_settings_replaces_the_default() {
    let mut h = harness();
    assert_ne!(h.state().ui.layout, ViewLayout::Only3D);
    h.state_mut().ui.keymap.insert("ui.layout.3d".into(), "Ctrl+Shift+H".into());
    h.run_steps(2);
    h.event(press(Key::F2, Modifiers::NONE, false));
    h.run_steps(2);
    assert_ne!(h.state().ui.layout, ViewLayout::Only3D, "the default no longer runs it");
    h.event(press(Key::H, Modifiers::COMMAND | Modifiers::SHIFT, false));
    h.run_steps(2);
    assert_eq!(h.state().ui.layout, ViewLayout::Only3D);
}

#[test]
fn copy_with_a_log_line_selected_puts_its_text_on_the_clipboard() {
    let mut h = harness();
    h.state_mut().session.log.push("a line to copy".into());
    h.run_steps(4);
    crate::show_rail_panel(&mut h, "ui.view.log", Panel::Log);
    let line = crate::log_rows(&h, "[TextureCraft] a line to copy")[0].rect();
    crate::log_rows(&h, "[TextureCraft] a line to copy")[0].click();
    h.run_steps(2);
    h.hover_at(line.center());
    h.step();
    h.event(Event::Copy);
    h.step();
    let last_copied = h.output().platform_output.commands.iter().rev().find_map(|c| match c {
        OutputCommand::CopyText(text) => Some(text.clone()),
        _ => None,
    });
    assert_eq!(last_copied.as_deref(), Some("[TextureCraft] a line to copy"), "the selected line is the last text copied");
}

#[test]
fn ctrl_shift_v_pastes_the_copied_layer_as_an_instance_only_when_one_is_copied() {
    let mut h = harness();
    h.state_mut().ui.keymap.insert("layer.pasteInstance".into(), "Ctrl+Shift+V".into());
    h.run_steps(2);
    let paste_instance = Modifiers::COMMAND | Modifiers::SHIFT;
    let layers_before = h.state().session.doc.project.layers.len();

    h.event(press(Key::V, paste_instance, false));
    h.run_steps(2);

    assert_eq!(h.state().session.doc.project.layers.len(), layers_before, "nothing is copied, so the key does nothing");

    texturecraft_engine::execute(&mut h.state_mut().session, "layer.copy", &serde_json::Value::Null).unwrap();
    h.run_steps(2);
    h.event(press(Key::V, paste_instance, false));
    h.run_steps(2);

    let session = &h.state().session;
    assert_eq!(session.doc.project.layers.len(), layers_before + 1);
    assert!(
        session.selected_layer().is_some_and(|layer| session.doc.project.layer(layer).is_ok_and(|layer| layer.instance_source().is_some())),
        "the new layer is an instance"
    );
}

/// The clipboard event the desktop sends for Shift+Insert (a Paste) and Shift+Delete (a Cut) with
/// only Shift held stands for that press, as in main's `clipboard_chord`: with nothing bound to it
/// Shift+Insert pastes the copied layer (a plain copy, not an instance), and a stored shortcut on
/// Shift+Insert or Shift+Delete runs its own command.
#[test]
fn shift_insert_and_shift_delete_clipboard_events_run_the_chord_they_stand_for() {
    let shift_paste = || [Event::ModifiersChanged(Modifiers::SHIFT), Event::Paste("text".into())];

    let mut h = harness();
    texturecraft_engine::execute(&mut h.state_mut().session, "layer.copy", &serde_json::Value::Null).unwrap();
    h.run_steps(2);
    let before = layer_count(&h);
    for event in shift_paste() {
        h.event(event);
    }
    h.run_steps(3);
    let session = &h.state().session;
    assert!(layer_count(&h) > before, "Shift+Insert pasted the copied layer");
    assert!(
        session.selected_layer().is_some_and(|layer| session.doc.project.layer(layer).is_ok_and(|layer| layer.instance_source().is_none())),
        "Shift+Insert is Paste, not Paste as instance"
    );

    for (stored, events) in [("Shift+Insert", shift_paste().to_vec()), ("Shift+Delete", vec![Event::ModifiersChanged(Modifiers::SHIFT), Event::Cut])] {
        let mut h = harness();
        h.state_mut().ui.keymap.insert("ui.layout.3d".into(), stored.into());
        h.run_steps(2);
        assert_ne!(h.state().ui.layout, ViewLayout::Only3D, "{stored}: not run before its press");
        for event in events {
            h.event(event);
        }
        h.run_steps(3);
        assert_eq!(h.state().ui.layout, ViewLayout::Only3D, "{stored}: the clipboard event ran the command bound to its press");
    }
}

#[test]
fn mask_shortcuts_start_invert_and_clear_a_temporary_mask() {
    let mut h = harness();
    h.key_press(Key::U);
    h.run_steps(2);
    assert!(h.state().session.quick_mask.editing);
    h.key_press(Key::I);
    h.run_steps(2);
    assert!(h.state().session.quick_mask.inverted);
    h.key_press(Key::Y);
    h.run_steps(2);
    let mask = &h.state().session.quick_mask;
    assert!(!mask.enabled && !mask.editing && !mask.inverted && mask.masks.is_empty());
}

#[test]
fn the_clone_and_brush_keys_select_the_source_mode_and_honor_rebinding() {
    let mut h = harness();
    texturecraft_engine::execute(&mut h.state_mut().session, "layer.add.paint", &serde_json::Value::Null).unwrap();
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Num6);
    h.run_steps(2);
    assert!(!h.state().session.tool.clone_aligned);
    h.key_press(Key::Num6);
    h.run_steps(2);
    assert!(h.state().session.tool.clone_aligned);
    let size = h.state().session.tool.brush.size;
    h.key_press(Key::OpenBracket);
    h.run_steps(2);
    let smaller = h.state().session.tool.brush.size;
    assert!(smaller < size);
    h.state_mut().ui.keymap.insert("ui.brush.larger".into(), "F7".into());
    h.run_steps(2);
    h.key_press(Key::CloseBracket);
    h.run_steps(2);
    assert_eq!(h.state().session.tool.brush.size, smaller);
    h.key_press(Key::F7);
    h.run_steps(2);
    assert!(h.state().session.tool.brush.size > smaller);
}
