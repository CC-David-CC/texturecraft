//! Named panel arrangements retained for shortcuts and automation.
//!
//! A named layout holds the painting and the baking dock (which panels are shown, where, and
//! how big). Switching to one touches nothing else: not the mode, the zoom, the wireframes, the
//! windows or the shelf. The layouts persist with `UiState`, so they work in the browser too.

use craft::ui::contract::{Bind, Show as _, ShowContainer as _};
use craft::ui::dialog::{DialogId, DialogResult, PromptChoice, PromptKind, StackDialog as _, StandardPrompt, dialog_id};
use craft::ui::form::Field;
use craft::ui::patterns::form_dialogs::{FormDialog, HostedListManager, ListManagerAction, ListManagerEntry, ListManagerWords};
use craft::ui::runtime::env::Env;
use craft::ui::runtime::words::CommonWords;
use craft::ui::text::TextField;

use crate::TextureCraftApp;
use crate::i18n::{tr, trf};
pub use crate::layout_dialog::LayoutDialog;
pub use crate::name_error::NameError;
pub use crate::named_layout::NamedLayout;
use crate::state::UiState;

impl UiState {
    fn named_layout_index(&self, name: &str) -> Option<usize> {
        self.named_layouts.iter().position(|layout| layout.name == name)
    }

    /// Whether a layout of this name (surrounding spaces ignored) is saved
    pub fn has_named_layout(&self, name: &str) -> bool {
        self.named_layout_index(name.trim()).is_some()
    }

    /// Save the current panel arrangement under `name`, replacing a layout of that name; false for an empty name
    pub fn save_named_layout(&mut self, name: &str) -> bool {
        let name = name.trim();
        if name.is_empty() {
            return false;
        }

        let (painting, baking) = if self.dock_is_baking {
            (&self.inactive_mode_dock, &self.dock)
        } else if self.dock_is_rendering {
            (self.inactive_render_dock.as_ref().unwrap_or(&self.dock), &self.inactive_mode_dock)
        } else {
            (&self.dock, &self.inactive_mode_dock)
        };
        let layout = NamedLayout { name: name.to_string(), painting: painting.clone(), baking: baking.clone() };
        match self.named_layout_index(name) {
            Some(index) => self.named_layouts[index] = layout,
            None => self.named_layouts.push(layout),
        }
        true
    }

    /// Switch to the saved layout's panels; the mode and every other setting stay. False when there is none of that name.
    pub fn apply_named_layout(&mut self, name: &str) -> bool {
        let Some(layout) = self.named_layout_index(name).map(|index| self.named_layouts[index].clone()) else { return false };

        let (current, other) = if self.dock_is_baking { (layout.baking, layout.painting) } else { (layout.painting, layout.baking) };
        self.dock = current;
        self.inactive_mode_dock = other;

        // A flyout open against the rail shows a panel of the old arrangement
        self.flyout = None;
        true
    }

    /// Give a saved layout another name
    pub fn rename_named_layout(&mut self, from: &str, to: &str) -> Result<(), NameError> {
        let to = to.trim();
        if to.is_empty() {
            return Err(NameError::Empty);
        }

        if to != from && self.named_layout_index(to).is_some() {
            return Err(NameError::Taken);
        }

        if let Some(index) = self.named_layout_index(from) {
            self.named_layouts[index].name = to.to_string();
        }
        Ok(())
    }

    pub fn delete_named_layout(&mut self, name: &str) {
        self.named_layouts.retain(|layout| layout.name != name);
    }
}

/// The command key of the Manage Layouts list: the host knows the list's dialog by it
const MANAGE_KEY: &str = "ui.layout.manage";
/// The instances of the two questions, which keep their answers apart from the app's other prompts
const REPLACE_INSTANCE: &str = "layout-replace";
const DELETE_INSTANCE: &str = "layout-delete";

fn manage_id() -> DialogId {
    dialog_id(MANAGE_KEY)
}

/// The id the replace question has on the host, from the prompt's own instance scheme
fn replace_id() -> DialogId {
    StandardPrompt::new(PromptKind::Custom).instance(REPLACE_INSTANCE).id()
}

/// The id the delete question has on the host, from the prompt's own instance scheme
fn delete_id() -> DialogId {
    StandardPrompt::confirm_delete(Vec::<String>::new(), 0).instance(DELETE_INSTANCE).id()
}

/// The save, replace and manage dialogs of `app.ui.layout_dialog`. The Save form is shown here; the replace question,
/// the list and its delete question live on `app.framework_dialogs`, which this matches to the state on every pass:
/// answers first, then what the state names is opened and what it no longer names is closed (a reset or a loaded
/// layout file clears the state from outside, `UiState::adopt_layout`). Each step reads the host's records, not the
/// frame's input, so a second pass of a frame finds the host already matched and changes nothing.
pub(crate) fn show(app: &mut TextureCraftApp, ui: &mut egui::Ui) {
    take_answers(app);
    if let Some(LayoutDialog::Save(name)) = app.ui.layout_dialog.clone() {
        save_dialog(app, ui, name);
    }
    match_host(app, ui);
}

/// Applies what the hosted dialogs answered since the last pass. An answer for a state that has moved on (a question
/// closed by a reset) is dropped.
fn take_answers(app: &mut TextureCraftApp) {
    let replaced = app.framework_dialogs.take_by_id::<StandardPrompt>(replace_id());
    if let (Some(answer), Some(LayoutDialog::Replace(name))) = (replaced, app.ui.layout_dialog.clone()) {
        app.ui.layout_dialog = match answer {
            DialogResult::Ok(answer) if answer.choice == PromptChoice::Proceed => {
                save_and_tell(app, &name);
                None
            }
            // Cancel closes both dialogs
            _ => None,
        };
    }

    let mut changed = false;
    if let Some(DialogResult::Ok(mut answer)) = app.framework_dialogs.take_by_id::<StandardPrompt>(delete_id())
        && answer.choice == PromptChoice::Proceed
        && let Some(name) = answer.take_tag::<String>()
    {
        app.ui.delete_named_layout(&name);
        changed = true;
    }

    // The list closes only by Cancel: its rename and Delete keep it open
    if app.framework_dialogs.take_by_id::<HostedListManager>(manage_id()).is_some() && app.ui.layout_dialog == Some(LayoutDialog::Manage) {
        app.ui.layout_dialog = None;
    }

    let choice = app.framework_dialogs.get_mut_by_id::<HostedListManager>(manage_id()).and_then(HostedListManager::take_choice);
    if let Some(choice) = choice
        && let Some(from) = choice.entry.clone()
    {
        if choice.is_rename() {
            // The list refuses a name another layout has before it reports the rename
            changed |= app.ui.rename_named_layout(&from, &choice.name).is_ok();
        } else {
            // The list's one action is Delete, which asks first
            let question = StandardPrompt::confirm_delete([from.clone()], 1).instance(DELETE_INSTANCE).tag(from);
            app.framework_dialogs.open_child(question, manage_id());
        }
    }

    if changed {
        let entries = layout_entries(&app.ui);
        if let Some(list) = app.framework_dialogs.get_mut_by_id::<HostedListManager>(manage_id()) {
            list.set_entries(entries);
        }
    }
}

/// Opens the hosted dialog the state names when the host has none open with its id, and closes the ones of this
/// module it no longer names. The delete question is the list's child and closes with it.
fn match_host(app: &mut TextureCraftApp, ui: &egui::Ui) {
    let replace_open = app.framework_dialogs.get_by_id::<StandardPrompt>(replace_id()).is_some();
    let manage_open = app.framework_dialogs.get_by_id::<HostedListManager>(manage_id()).is_some();
    match &app.ui.layout_dialog {
        Some(LayoutDialog::Replace(name)) if !replace_open => {
            let question = replace_question(ui, name);
            app.framework_dialogs.open(question);
        }
        Some(LayoutDialog::Manage) if !manage_open => {
            let list = manage_list(ui, &app.ui);
            app.framework_dialogs.open(list);
        }
        _ => {}
    }
    if replace_open && !matches!(app.ui.layout_dialog, Some(LayoutDialog::Replace(_))) {
        app.framework_dialogs.close_by_id(replace_id());
    }
    if manage_open && app.ui.layout_dialog != Some(LayoutDialog::Manage) {
        app.framework_dialogs.close_by_id(manage_id());
    }
}

/// The name form. OK stays disabled while the name is blank; a taken name asks before replacing.
fn save_dialog(app: &mut TextureCraftApp, ui: &mut egui::Ui, mut name: String) {
    let label = tr("Name of the layout");
    let mut open = true;
    let shown = FormDialog::new(tr("Save Layout"), Bind::bound(&mut name)).ok_label(tr("Save")).opened(Bind::bound(&mut open)).show(ui, |ui, _, value| {
        Field::new(label).show(ui, |ui, _| {
            TextField::new(label, Bind::bound(&mut *value)).show(ui);
        });
        !value.trim().is_empty()
    });

    app.ui.layout_dialog = match shown.accepted {
        Some(accepted) => {
            let name = accepted.trim().to_owned();
            if app.ui.has_named_layout(&name) {
                Some(LayoutDialog::Replace(name))
            } else {
                save_and_tell(app, &name);
                None
            }
        }
        None if shown.closed.is_some() => None,
        None => Some(LayoutDialog::Save(name)),
    };
}

fn save_and_tell(app: &mut TextureCraftApp, name: &str) {
    app.ui.save_named_layout(name);
    app.toast(trf("Saved layout {name}", &[("name", &name)]), false);
}

fn replace_question(ui: &egui::Ui, name: &str) -> StandardPrompt {
    let common = Env::of(ui).words::<CommonWords>();
    StandardPrompt::custom(trf("A layout named {name} already exists. Replace it?", &[("name", &name)]))
        .title(tr("Replace Layout"))
        .button(PromptChoice::Proceed, tr("Replace"))
        .button(PromptChoice::Cancel, common.cancel.clone())
        .instance(REPLACE_INSTANCE)
}

/// The saved layouts as list entries; a layout's name is its id, unique in the store
fn layout_entries(ui: &UiState) -> Vec<ListManagerEntry> {
    ui.named_layouts.iter().map(|layout| ListManagerEntry::new(layout.name.clone(), layout.name.clone())).collect()
}

fn manage_list(ui: &egui::Ui, layouts: &UiState) -> HostedListManager {
    let words = Env::of(ui).words::<ListManagerWords>();
    HostedListManager::new(MANAGE_KEY, tr("Manage Layouts"), tr("Name of the layout"), vec![ListManagerAction::delete(&words)])
        .renames(0)
        .empty(tr("No saved layouts"))
        .entries(layout_entries(layouts))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::docking::Panel;
    use crate::state::{Mode, ViewLayout};
    use crate::uv_view::SavedUvView;

    fn closed(panel: Panel) -> UiState {
        let mut ui = UiState::default();
        ui.dock.close(panel);
        ui
    }

    #[test]
    fn switching_restores_the_panels_and_keeps_zoom_mode_and_wireframes() {
        let mut ui = closed(Panel::Assets);
        assert!(ui.save_named_layout("Sparse"));

        ui.dock.focus(Panel::Assets);
        ui.dock.close(Panel::Layers);
        ui.uv_view = SavedUvView { center: [256.0, 128.0], zoom: 3.0, ..ui.uv_view };
        ui.mesh_wireframe = true;
        ui.layout = ViewLayout::Only3D;
        ui.split_ratio = 0.2;
        ui.shelf_filter = "rust".into();
        let before = ui.clone();

        assert!(ui.apply_named_layout("Sparse"));

        assert!(!ui.dock.is_open(Panel::Assets) && ui.dock.is_open(Panel::Layers));
        let expected = UiState { dock: ui.dock.clone(), inactive_mode_dock: ui.inactive_mode_dock.clone(), ..before };
        assert_eq!(ui, expected, "only the docks changed");
    }

    #[test]
    fn both_mode_docks_are_saved_and_the_current_mode_stays() {
        let mut ui = UiState::default();
        ui.dock.close(Panel::Assets);
        ui.save_named_layout("Both");

        // Saved while painting, applied while baking: each dock lands in its own slot
        let mut baking = UiState { mode: Mode::Baking, dock_is_baking: true, ..UiState::default() };
        baking.inactive_mode_dock = UiState::default().dock;
        baking.named_layouts = ui.named_layouts.clone();
        baking.apply_named_layout("Both");

        assert_eq!(baking.mode, Mode::Baking);
        assert!(baking.dock_is_baking);
        assert!(baking.dock.is_open(Panel::MeshMapBakers) && !baking.dock.is_open(Panel::Layers), "the baking dock is the saved baking dock");
        assert!(
            baking.inactive_mode_dock.is_open(Panel::Layers) && !baking.inactive_mode_dock.is_open(Panel::Assets),
            "the painting dock is the saved painting dock"
        );
    }

    #[test]
    fn saving_under_a_taken_name_replaces_it_and_an_empty_name_saves_nothing() {
        let mut ui = UiState::default();
        assert!(!ui.save_named_layout("   "));
        ui.save_named_layout(" Mine ");
        ui.dock.close(Panel::Assets);
        ui.save_named_layout("Mine");

        assert_eq!(ui.named_layouts.len(), 1);
        assert_eq!(ui.named_layouts[0].name, "Mine");
        assert!(!ui.named_layouts[0].painting.is_open(Panel::Assets));
        assert!(ui.has_named_layout("Mine ") && !ui.apply_named_layout("Other"));
    }

    #[test]
    fn rename_and_delete() {
        let mut ui = UiState::default();
        ui.save_named_layout("A");
        ui.save_named_layout("B");

        assert_eq!(ui.rename_named_layout("A", "B"), Err(NameError::Taken));
        assert_eq!(ui.rename_named_layout("A", "  "), Err(NameError::Empty));
        assert_eq!(ui.rename_named_layout("A", "A"), Ok(()));
        assert_eq!(ui.rename_named_layout("A", " C "), Ok(()));
        let names: Vec<_> = ui.named_layouts.iter().map(|layout| layout.name.as_str()).collect();
        assert_eq!(names, ["C", "B"], "a renamed layout keeps its place");

        ui.delete_named_layout("C");
        assert_eq!(ui.named_layouts.len(), 1);
        assert!(!ui.apply_named_layout("C"));
    }

    #[test]
    fn named_layouts_persist_and_older_saved_state_loads_without_them() {
        let mut ui = closed(Panel::Assets);
        ui.save_named_layout("Sparse");
        let back: UiState = serde_json::from_str(&serde_json::to_string(&ui).unwrap()).unwrap();
        assert_eq!(back.named_layouts, ui.named_layouts);

        let mut old = serde_json::to_value(UiState::default()).unwrap();
        assert!(old.as_object_mut().unwrap().remove("named_layouts").is_some());
        let loaded: UiState = serde_json::from_value(old).unwrap();
        assert!(loaded.named_layouts.is_empty());
    }

    #[test]
    fn reset_and_loading_a_layout_file_keep_the_named_layouts() {
        let mut ui = UiState::default();
        ui.save_named_layout("Mine");
        ui.adopt_layout(UiState::default());
        assert!(ui.has_named_layout("Mine"));
    }
}
