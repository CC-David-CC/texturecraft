//! The Output templates tab's Presets column: the template list under its header tools, and the
//! question the tab asks before deleting a template or dropping an unfinished edit.

use std::borrow::Cow;
use std::cell::Cell;
use std::collections::HashSet;

use craft::behavior::{EditEvent, IconId, Selection, SelectionChange, keyed};
use craft::ui::buttons::IconButton;
use craft::ui::contract::{Bind, CollectionEvent, LeastWidth, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _, Sizing};
use craft::ui::dialog::{PromptChoice, StandardPrompt};
use craft::ui::display::Divider;
use craft::ui::layout_components::Stack;
use craft::ui::list::{List, ListRow};
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::primitives::IconSpec;
use craft::ui::sections::{HeaderAction, Section};
use egui::Ui;

use super::{Ask, ListAction, perform, remove, unfinished};
use crate::TextureCraftApp;
use crate::export_window::template_label;
use crate::i18n::{tr, trf};

/// The id salt of the Presets `List`; `list_id` turns it into the list's `Props::id`.
pub(super) const LIST_ID: &str = "export_template_presets";

/// Why a built-in template's Rename, Remove and "−" do nothing.
const READ_ONLY: &str = crate::i18n::n_("Built-in templates are read-only: duplicate one to edit it");

/// The Presets list's id: the same in every pass and from a command, which has no `Ui` to salt with.
pub(super) fn list_id() -> egui::Id {
    egui::Id::unique(LIST_ID)
}

/// The Presets column: Duplicate, "−" and "+" with the template file menu in the header, the templates under it. A
/// right click on a row offers Rename, Duplicate and Remove, then the template files. Returns what the user asked for
/// in this pass; `tab` runs it after the column, so the unfinished-edit guard in `apply` sees every request.
pub(super) fn column(app: &mut TextureCraftApp, ui: &mut Ui) -> Option<ListAction> {
    let selected = app.ui.export.preset.clone();
    let builtins = texturecraft_engine::formats::builtin_preset_catalog();
    let names = crate::export_window::template_groups(app, builtins).1;
    let user: HashSet<&str> = app.session.export_presets.list.iter().map(|preset| preset.name.as_str()).collect();
    let selected_is_user = user.contains(selected.as_str());

    // The header buttons, the header menu and the list each ask for at most one action a pass; input reaches only
    // the pass that receives it, so a second pass in the frame asks for nothing
    let act: Cell<Option<ListAction>> = Cell::new(None);
    Stack::new().width(LeastWidth::DockColumn).sizing(Sizing::FillHeight).show(ui, |ui, _| {
        let header = Section::fixed(tr("Presets"))
            .controls(|ui, _| {
                let duplicate = IconButton::new(IconSpec::svg(IconId::new("copy"))).label(tr("Duplicate the selected template")).show(ui);
                if duplicate.clicked() {
                    act.set(Some(ListAction::Duplicate(selected.clone())));
                }
                let delete = IconButton::new(IconSpec::svg(IconId::new("minus"))).label(tr("Delete the selected template")).enabled(selected_is_user).show(ui);
                if delete.clicked() {
                    act.set(Some(ListAction::Remove(selected.clone())));
                }
                if IconButton::new(IconSpec::svg(IconId::new("plus"))).label(tr("New template")).show(ui).clicked() {
                    act.set(Some(ListAction::New));
                }
            })
            // PLAN: the sheet names this menu "Template actions"; the section's header menu takes the framework's
            // own menu word, so the name is the section's.
            .actions([HeaderAction::Menu])
            .menu(|ui, _| file_rows(ui, &act, true));
        header.show(ui, |ui, _| {
            let mut held = Selection::single(selected.clone());
            let list = List::<String>::new(tr("Presets"))
                .id(list_id())
                .select(SelectMode::Single)
                .rename(true)
                .can_rename(|name: &String| user.contains(name.as_str()))
                .selection(Bind::bound(&mut held))
                .natural_height(true);
            // The row's text is where type-ahead matches and the rename editor starts
            let session = &app.session;
            let items = keyed(&names, |name: &String| name.clone()).with_text(|name: &String| Cow::Owned(template_label(session, name).to_owned()));
            let out = list.show_items(ui, &items, &mut |name, _| {
                let glyph = if user.contains(name.as_str()) { "file-text" } else { "file-lock" };
                ListRow::new(template_label(&app.session, name).to_owned()).icon(IconSpec::svg(IconId::new(glyph)))
            });

            // The row whose menu is open, as the list keeps it while the menu stays open
            let mut target = out.menu.as_ref().map(|request| request.key.clone());
            for event in out.events {
                match event {
                    // One selection: a pick, a toggle onto another row or a set selects that template; nothing
                    // unselects the current one
                    CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } => {
                        if let Some(name) = keys.last().filter(|name| **name != selected) {
                            act.set(Some(ListAction::Select(name.clone())));
                        }
                    }
                    CollectionEvent::Selection { change: SelectionChange::Toggle(name), .. } if name != selected => {
                        act.set(Some(ListAction::Select(name)));
                    }
                    CollectionEvent::Selection { change: SelectionChange::Clear, .. } => {}
                    // Production renames a user template on a double click
                    CollectionEvent::Activate(name) if user.contains(name.as_str()) => act.set(Some(ListAction::StartRename(name))),
                    CollectionEvent::Rename(EditEvent::Commit { after, .. }) => act.set(Some(ListAction::Rename(after.name))),
                    CollectionEvent::ContextMenu(request) => target = Some(request.key),
                    _ => {}
                }
            }

            let Some(name) = target else { return };
            let is_user = user.contains(name.as_str());
            Menu::context(tr("Template"), &out.response).show(ui, |ui, _| {
                let rename = MenuItem::new(tr("Rename"));
                let rename = if is_user { rename } else { rename.disabled_reason(tr(READ_ONLY)) };
                if rename.show(ui).ran {
                    act.set(Some(ListAction::StartRename(name.clone())));
                }
                if MenuItem::new(tr("Duplicate")).show(ui).ran {
                    act.set(Some(ListAction::Duplicate(name.clone())));
                }
                let remove = MenuItem::new(tr("Remove"));
                let remove = if is_user { remove } else { remove.disabled_reason(tr(READ_ONLY)) };
                if remove.show(ui).ran {
                    act.set(Some(ListAction::Remove(name.clone())));
                }

                // TextureCraft's template files, after the reference's entries; Export acts on the selected template
                Divider::horizontal().show(ui);
                file_rows(ui, &act, name == selected);
            });
        });
    });
    act.take()
}

/// Import, and Export of the selected template when `with_export`.
fn file_rows(ui: &mut Ui, act: &Cell<Option<ListAction>>, with_export: bool) {
    if MenuItem::new(tr("Import a template (.json)")).show(ui).ran {
        act.set(Some(ListAction::Import));
    }
    if with_export && MenuItem::new(tr("Export the selected template (.json)")).show(ui).ran {
        act.set(Some(ListAction::Export));
    }
}

/// The open question, if any: Delete or Discard changes runs what was asked; Cancel, Keep editing, Escape and the close
/// box keep things as they are. `export_window::show` calls it after the tab body for every tab.
pub(crate) fn prompt(app: &mut TextureCraftApp, ui: &mut Ui) {
    let Some(question) = app.ui.export.ask.clone() else { return };

    // The edit was fixed while the question was open: nothing is dropped any more
    if matches!(question, Ask::Leave(_)) && unfinished(app).is_none() {
        app.ui.export.ask = None;
        return;
    }

    let (title, text, yes_label, no_label) = match &question {
        Ask::Delete(name) => (
            tr("Delete Template"),
            trf("Delete the template \"{name}\"? Its file is removed and this cannot be undone.", &[("name", name)]),
            tr("Delete"),
            tr("Cancel"),
        ),
        Ask::Leave(_) => (
            tr("Unfinished Template Edit"),
            trf(
                "The last edit of the template \"{name}\" is not saved: {error}. Switching away drops it.",
                &[("name", &app.ui.export.preset), ("error", &unfinished(app).unwrap_or_default())],
            ),
            tr("Discard changes"),
            tr("Keep editing"),
        ),
    };
    let shown = StandardPrompt::custom(text)
        .title(title.to_owned())
        .button(PromptChoice::Proceed, yes_label.to_owned())
        .button(PromptChoice::Cancel, no_label.to_owned())
        .show(ui);
    let Some(answer) = shown.answer else { return };

    app.ui.export.ask = None;
    if answer.choice == PromptChoice::Proceed {
        match question {
            Ask::Delete(name) => remove(app, name),
            Ask::Leave(act) => perform(app, ui.ctx(), act),
        }
    }
}
