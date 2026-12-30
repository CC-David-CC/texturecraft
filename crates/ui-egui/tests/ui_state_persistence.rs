//! App save/restart coverage

use eframe::App as _;
use egui_kittest::Harness;
use texturecraft_ui_egui::{TextureCraftApp, docking::Panel, state::Mode};

#[path = "../src/ui_state_store/memory_storage.rs"]
mod memory_storage;
use memory_storage::MemoryStorage;

fn app(storage: &MemoryStorage) -> Harness<'static, TextureCraftApp> {
    let session = texturecraft_engine::sample_session(256, 64).unwrap();
    // Existing viewport controls lack accessible names; these tests check persistence
    let builder = Harness::builder().with_size(egui::vec2(1600.0, 960.0)).with_accessibility_check(false);
    builder.with_context_setup(texturecraft_ui_egui::framework::install_headless).build_eframe(|context| {
        let mut creation = eframe::CreationContext::_new_kittest(context.egui_ctx.clone());
        creation.storage = Some(storage);
        TextureCraftApp::new(&creation, session)
    })
}

fn customize(harness: &mut Harness<'_, TextureCraftApp>) {
    harness.state_mut().ui.dock.close(Panel::Assets);
    harness.state_mut().ui.split_ratio = 0.35;
    harness.state_mut().ui.mode = Mode::Baking;
    harness.run_steps(3);
    harness.state_mut().ui.dock.close(Panel::MeshMapBakers);
    harness.state_mut().ui.mode = Mode::Painting;
    harness.run_steps(3);
}

/// The notice cards on screen as `(text, is_error, is_sticky)`. This binary cannot use the helper of `tests/it`.
/// The notice centre puts a posted notice's text in the card's title and leaves the message empty.
fn cards(harness: &Harness<'_, TextureCraftApp>) -> Vec<(String, bool, bool)> {
    craft::ui::runtime::toast::snapshot(&harness.ctx)
        .into_iter()
        .map(|(_, card)| {
            let toast = &card.toast;
            let text = toast.title.as_ref().map(|title| title.as_str()).filter(|text| !text.is_empty()).unwrap_or_else(|| toast.message.as_str());
            (text.to_string(), toast.tone == craft::theme::variant::Tone::Bad, toast.timeout.is_none())
        })
        .collect()
}

#[test]
fn app_save_restores_both_customized_modes() {
    let mut storage = MemoryStorage::default();
    let mut original = app(&storage);
    customize(&mut original);
    original.state_mut().save(&mut storage);
    let mut restarted = app(&storage);
    restarted.run_steps(3);
    assert_eq!(restarted.state().ui.dock, original.state().ui.dock);
    assert_eq!(restarted.state().ui.split_ratio, 0.35);

    for harness in [&mut original, &mut restarted] {
        harness.state_mut().ui.mode = Mode::Baking;
        harness.run_steps(3);
    }
    assert_eq!(restarted.state().ui.dock, original.state().ui.dock);
    assert!(!restarted.state().ui.dock.is_open(Panel::MeshMapBakers));
}

#[test]
fn failed_backups_show_one_persistent_warning_and_keep_the_original() {
    let mut storage = MemoryStorage::default();
    storage.values.insert("ui.json".into(), "not json".into());
    for index in 1..=10 {
        let key = if index == 1 { "ui.unreadable.json".into() } else { format!("ui.unreadable-{index}.json") };
        storage.values.insert(key, "previous backup".into());
    }
    let mut harness = app(&storage);
    harness.state_mut().save(&mut storage);
    harness.state_mut().save(&mut storage);
    harness.run_steps(2);
    assert_eq!(storage.values["ui.json"], "not json");
    let warnings = cards(&harness);
    assert_eq!(warnings.len(), 1);
    let (text, error, sticky) = &warnings[0];
    assert!(*error && *sticky);
    assert!(text.contains("Saving is disabled"));
    assert!(harness.state().session.log.iter().any(|line| line == text));
}
