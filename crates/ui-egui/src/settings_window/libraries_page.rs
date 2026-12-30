//! Edit › Settings › Libraries: the library locations, the built-in ones first, and the Name and Path rows that add
//! one while no project is open.

use std::cell::Cell;

use craft::behavior::{IconId, keyed};
use craft::ui::buttons::IconButton;
use craft::ui::choice::{Radio, RadioGroup};
use craft::ui::contract::{Bind, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _, Sizing, TooltipSpec, clicked};
use craft::ui::display::{Elide, Text};
use craft::ui::form::{Field, FieldGroup};
use craft::ui::list::{List, ListRow};
use craft::ui::patterns::form_dialogs::{BrowseLook, PathRow};
use craft::ui::text::TextField;
use egui::Ui;

use super::{DEFAULT_LIBRARY_NOTE, PROJECT_OPEN_NOTE, SettingsDraft};
use crate::i18n::{tr, trf};
use crate::project_form::NOT_AVAILABLE;
use crate::state::LibraryLocation;

/// What a press on the page asks of the draft, applied once after the pass's real run.
enum Change {
    /// Add the Name and Path fields as a location and clear them.
    Add,
    /// Remove the added location of this name (names are unique: `SettingsDraft::can_add_library`).
    Remove(String),
}

/// What the Libraries page reports to the Settings window.
pub(crate) struct LibrariesOutput {
    /// The page changed the draft.
    pub changed: bool,
    /// Browse of the Path row was pressed: the window asks for the folder through its own route (`ask_file` bound to
    /// the draft), so an answer that arrives after the window was cancelled and reopened cannot land in the new draft.
    #[cfg(not(target_arch = "wasm32"))]
    pub browse: bool,
}

/// The Libraries page.
pub(crate) fn show(ui: &mut Ui, draft: &mut SettingsDraft, project_open: bool) -> LibrariesOutput {
    let before = (draft.library_name.clone(), draft.library_path.clone(), draft.prefs.libraries.clone());
    // The browser has no folders to add
    let can_change = !project_open && !cfg!(target_arch = "wasm32");

    let mut browse = false;
    let mut group = FieldGroup::new(tr("LIBRARY LOCATIONS")).show(ui, |ui, _| {
        // With a project open the locations cannot change: the add rows are gone and the note says why
        if project_open {
            Text::new(tr(PROJECT_OPEN_NOTE)).show(ui);
            None
        } else {
            add_rows(ui, draft, can_change, &mut browse)
        }
    });
    let added = group.settle(|_, change| change.take()).flatten();
    let removed = locations(ui, &draft.prefs.libraries, can_change);

    for change in [added, removed].into_iter().flatten() {
        match change {
            // The fields may have changed after the press in the same pass: the add rule is checked on what is added
            Change::Add if draft.can_add_library() => {
                draft.prefs.libraries.push(LibraryLocation { name: draft.library_name.trim().to_owned(), path: draft.library_path.trim().to_owned() });
                draft.library_name.clear();
                draft.library_path.clear();
            }
            Change::Add => {}
            Change::Remove(name) => draft.prefs.libraries.retain(|location| location.name != name),
        }
    }
    LibrariesOutput {
        changed: before != (draft.library_name.clone(), draft.library_path.clone(), draft.prefs.libraries.clone()),
        #[cfg(not(target_arch = "wasm32"))]
        browse,
    }
}

/// The Name and Path fields and the add button; `Some(Change::Add)` from the run the button is pressed in. `browse` is
/// set when Browse was pressed.
fn add_rows(ui: &mut Ui, draft: &mut SettingsDraft, can_change: bool, browse: &mut bool) -> Option<Change> {
    Field::new(tr("Name")).enabled(can_change).show(ui, |ui, _| {
        TextField::new(tr("Name"), Bind::bound(&mut draft.library_name)).show(ui);
    });

    Field::new(tr("Path")).enabled(can_change).show(ui, |ui, _| {
        let row = PathRow::new(tr("Path"), Bind::bound(&mut draft.library_path)).button(tr("Choose the folder")).browse_look(BrowseLook::Icon);
        #[cfg(target_arch = "wasm32")]
        let row = row.browse_reason(tr(NOT_AVAILABLE));
        *browse |= row.show(ui).browse;
    });

    let can_add = can_change && draft.can_add_library();
    let mut add = IconButton::new(IconId::new("plus")).label(tr("Add the location")).enabled(can_add);
    if cfg!(target_arch = "wasm32") {
        add = add.tooltip(TooltipSpec::new(tr("Add the location")).disabled_text(tr(NOT_AVAILABLE)));
    }
    (clicked(&add.show(ui)) && can_add).then_some(Change::Add)
}

/// The locations, built-ins first; `Some(Change::Remove)` on the pass a Remove button is pressed.
fn locations(ui: &mut Ui, added: &[LibraryLocation], can_change: bool) -> Option<Change> {
    let built_in = built_in_locations();
    let rows: Vec<(String, String)> = built_in.iter().cloned().chain(added.iter().map(|location| (location.name.clone(), location.path.clone()))).collect();
    // Keys are positions in `rows`, which lives for this pass only: a press is turned into the location's name below
    let keys: Vec<usize> = (0..rows.len()).collect();
    let source = keyed(&keys, |at| *at);
    let removed: Cell<Option<usize>> = Cell::new(None);
    // New assets are saved to the user's assets, which is always the default: another default needs the asset model
    // to choose, so the group holds row 0 and its one radio is inert.
    let mut default_row = 0_usize;
    RadioGroup::new(tr("Default library"), Bind::bound(&mut default_row)).show(ui, |ui, _| {
        List::<usize>::new(tr("Locations")).select(SelectMode::None).sizing(Sizing::Content).natural_height(true).show_items(ui, &source, &mut |at, _| {
            let at = *at;
            let (name, path) = rows.get(at).cloned().unwrap_or_default();
            let is_built_in = at < built_in.len();
            let removed = &removed;
            // A cut path shows whole in the text's own tooltip
            let mut row = ListRow::new(name.clone()).trailing_field(Text::new(path).elide(Elide::Path).italic(), |_| {});
            // Every row has the radio; only row 0 (the user's assets) is the default and enabled, and it is inert
            if !cfg!(target_arch = "wasm32") {
                let default = Radio::new(at).label(tr("Default")).enabled(at == 0).tooltip(TooltipSpec::new(tr("Default")).disabled_text(tr(NOT_AVAILABLE)));
                row = row.trailing_field(default, |_| {});
            }
            let reason = match (is_built_in, at) {
                (true, 0) => Some(tr(DEFAULT_LIBRARY_NOTE)),
                (true, _) => Some(tr(NOT_AVAILABLE)),
                (false, _) => None,
            };
            let label = trf("Remove {name}", &[("name", &name)]);
            let mut remove = IconButton::new(IconId::new("minus")).label(label.clone()).id_salt(("remove", at)).enabled(can_change && !is_built_in);
            if let Some(reason) = reason {
                remove = remove.tooltip(TooltipSpec::new(label).disabled_text(reason));
            }
            row.trailing_field(remove, move |pressed| {
                if clicked(&pressed) {
                    removed.set(Some(at));
                }
            })
        });
    });
    removed.get().filter(|at| *at >= built_in.len()).and_then(|at| rows.get(at)).map(|(name, _)| Change::Remove(name.clone()))
}

/// The built-in library locations as (name, path): the user's assets in the data folder, the
/// assets built into TextureCraft, and the font folders text alphas read.
pub fn built_in_locations() -> Vec<(String, String)> {
    let starter = ("starter_assets".to_owned(), tr("(built in)").to_owned());
    #[cfg(target_arch = "wasm32")]
    {
        vec![starter]
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let (system, user) = texturecraft_engine::formats::fonts::font_folders();
        let joined = |dirs: Vec<std::path::PathBuf>| dirs.iter().map(|dir| dir.display().to_string()).collect::<Vec<_>>().join("; ");
        vec![
            ("your_assets".to_owned(), crate::data_dir().display().to_string()),
            starter,
            ("system_fonts".to_owned(), joined(system)),
            ("user_fonts".to_owned(), joined(user)),
        ]
    }
}
