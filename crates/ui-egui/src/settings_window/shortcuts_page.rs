//! Settings ▸ Shortcuts: a short explanation and Edit Shortcuts…, which opens the framework's
//! shortcuts dialog nested over the Settings window. The dialog edits the draft's shortcuts, and the
//! draft holds the dialog's state, so closing the Settings window ends a recording with it.

// PLAN: `mod shortcuts_page;` in settings_window.rs and the `PreferencesModel` calls (`custom_page` → `show`, `nested`, `nested_open`) are chrome-w10's, as is the draft's `shortcuts: Option<DialogState>` field; `craft-menu` joins ui-egui's Cargo.toml dependencies with them.

use craft::keymap::{CommandDef, Trigger};
use craft::menu::shortcuts::{ClickCells, ConflictMode, DialogState, FixedRow, Options, Outcome, ShortcutsDialog};
use craft::ui::buttons::Button;
use craft::ui::contract::Show as _;

use egui::Ui;

use super::settings_draft::SettingsDraft;
use crate::i18n::{tr, trf};
use crate::keymap;

/// Draws the page. Returns whether it changed the draft this pass: Edit Shortcuts… opened the dialog.
pub(crate) fn show(ui: &mut Ui, draft: &mut SettingsDraft) -> bool {
    let opened = Button::new(tr("Edit Shortcuts...")).show(ui).clicked() && !nested_open(draft);
    if opened {
        open_on(draft);
    }
    opened
}

/// Shows the shortcuts dialog while it is open, and writes what it changed into the draft's shortcuts.
/// Called on every pass of the Settings window; the dialog takes only its own pass's input.
pub(crate) fn nested(ui: &mut Ui, draft: &mut SettingsDraft) {
    let Some(state) = draft.shortcuts.as_mut() else { return };
    let platform = craft::keymap::egui::platform(ui.ctx());
    let mut map = keymap::resolved(&draft.keymap, platform);
    let options = options(&draft.keymap, platform);
    let outcome = ShortcutsDialog::new(&mut map).options(&options).show(ui, state).outcome;
    let open = state.is_open();

    // Cancel has already put the dialog's keymap back as it was at open, so writing it back restores the draft
    if matches!(outcome, Some(Outcome::Changed | Outcome::Ok | Outcome::Cancel)) {
        keymap::stored_from(&map, &mut draft.keymap);
    }
    if !open {
        draft.shortcuts = None;
    }
}

/// Whether the shortcuts dialog is recording a key now: every key then belongs to the recorder, so no shortcut runs.
pub(crate) fn recording(draft: &SettingsDraft) -> bool {
    draft.shortcuts.as_ref().is_some_and(DialogState::is_recording)
}

/// Whether the shortcuts dialog is open over the Settings window.
pub(crate) fn nested_open(draft: &SettingsDraft) -> bool {
    draft.shortcuts.is_some()
}

/// Opens the shortcuts dialog over the Settings window; Help ▸ Shortcuts List and `ui.help.shortcuts`
/// open it this way too. An open dialog stays as it is.
pub(crate) fn open_on(draft: &mut SettingsDraft) {
    if draft.shortcuts.is_none() {
        draft.shortcuts = Some(DialogState::new());
    }
}

/// TextureCraft's dialog: the most alternatives per command the framework keeps, keys and mouse clicks edited in
/// their own columns, a recorded shortcut that another command holds is taken from it (as production does), a key
/// kept for a function to come is refused, and the gestures the views read from code are listed as fixed rows.
fn options(keymap: &keymap::Keymap, platform: craft::keymap::Platform) -> Options {
    Options::default().with(|o| {
        o.title = Some(tr("Keyboard Shortcuts").to_owned());
        o.conflicts = ConflictMode::Steal;
        o.clicks = ClickCells::Column;
        o.fixed = fixed_rows(keymap, platform);
        o.accept = Some(Box::new(|_: &CommandDef, binding: &craft::keymap::Binding| match binding.trigger.chord().and_then(keymap::reserved_by) {
            Some(row) => Err(trf("Reserved for {action}", &[("action", &tr(row.label))])),
            None => Ok(()),
        }));
    })
}

/// The rows the dialog lists without editing them: the gestures of the views that are not clicks (the wheel, the
/// hold keys' combinations, the path tool), and the reference's rows TextureCraft has no function for. A row on a key
/// carries its chord, so a command bound to the same key is pointed out.
fn fixed_rows(keymap: &keymap::Keymap, platform: craft::keymap::Platform) -> Vec<FixedRow> {
    let keyed = |group: &str, label: &str, keys: &str| {
        let row = FixedRow::new(tr(group), tr(label), keys);
        match keymap::parse(keys) {
            Some(chord) => row.chord(Trigger::single(chord)),
            None => row,
        }
    };

    let gestures = keymap::fixed_gestures(keymap, platform).into_iter().map(|(gesture, what)| FixedRow::new(tr("Viewport and brush (fixed)"), what, gesture));
    let unavailable = keymap::REFERENCE_ACTIONS.iter().chain(keymap::NOT_AVAILABLE_ACTIONS.iter().map(|(_, row)| row));
    let unavailable = unavailable.map(|row| keyed(row.group, row.label, row.default.unwrap_or("")));

    gestures.chain(unavailable).collect()
}
