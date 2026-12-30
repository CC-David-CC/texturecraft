//! The texture set list on the SETTINGS tab: its menu (check, uncheck or invert every set), then
//! Global settings and one row per texture set, each with its export tick.

use craft::behavior::{ColumnKey, ColumnWidth, DisplayOrder, IconId, ItemSource, Selection, SelectionChange};
use craft::ui::buttons::{IconButton, PopupMark};
use craft::ui::contract::{
    Bind, CollectionEvent, ColumnSpec, PopupKind, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _, SpaceAction, ToggleColumn,
    Trigger,
};
use craft::ui::list::{List, ListRow, RowInk, ToggleCell, ToggleState};
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::runtime::env::Label;
use egui::Ui;

use crate::TextureCraftApp;
use crate::i18n::{tr, trf};
use crate::state::SetExport;

/// The column of the export ticks
const CHECK: ColumnKey = ColumnKey::new("include");
/// The column of the names, which the list takes its width from
const NAME: ColumnKey = ColumnKey::new("name");

/// A row of the set list
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum SetRow {
    /// Global settings: the page every set inherits from, with no tick
    Global,
    /// The line between Global settings and the sets; a list row needs a key of its own
    Rule,
    /// The texture set at this index
    Set(usize),
}

/// The rows in display order, with the ticks' states
struct Rows<'a> {
    rows: &'a [SetRow],
    skip: &'a [usize],
}

impl DisplayOrder<SetRow> for Rows<'_> {
    fn len(&self) -> usize {
        self.rows.len()
    }

    fn key(&self, at: usize) -> SetRow {
        self.rows.get(at).copied().unwrap_or(SetRow::Rule)
    }

    fn is_section(&self, at: usize) -> bool {
        self.rows.get(at) == Some(&SetRow::Rule)
    }
}

impl ItemSource<SetRow> for Rows<'_> {
    fn toggled(&self, at: usize, _: &ColumnKey) -> bool {
        matches!(self.rows.get(at), Some(SetRow::Set(i)) if !self.skip.contains(i))
    }

    fn toggle_enabled(&self, at: usize, _: &ColumnKey) -> bool {
        matches!(self.rows.get(at), Some(SetRow::Set(_)))
    }
}

/// Includes set `i` in the export or leaves it out; a set already so stays as it is
fn include(skip: &mut Vec<usize>, i: usize, on: bool) {
    if on {
        skip.retain(|x| *x != i);
    } else if !skip.contains(&i) {
        skip.push(i);
    }
}

/// The set list's menu: Check all, Uncheck all, Invert all over the texture sets
fn checks_menu(app: &mut TextureCraftApp, ui: &mut Ui) {
    let opener = IconButton::new(IconId::new("menu"))
        .label(tr("Texture set list menu"))
        .tooltip(tr("Texture set list menu"))
        .popup(PopupKind::Menu)
        .popup_mark(PopupMark::Menu)
        .show(ui);
    let sets = app.session.set_count();
    let mut ran = None;
    Menu::new(tr("Texture set list menu")).opened_by(&opener.response, Trigger::Click).show(ui, |ui, _| {
        for (at, row) in [tr("Check all"), tr("Uncheck all"), tr("Invert all")].into_iter().enumerate() {
            if MenuItem::new(row).show(ui).ran {
                ran = Some(at);
            }
        }
    });
    let export = &mut app.ui.export;
    match ran {
        Some(0) => export.skip.clear(),
        Some(1) => export.skip = (0..sets).collect(),
        Some(2) => {
            let skipped = std::mem::take(&mut export.skip);
            export.skip = (0..sets).filter(|i| !skipped.contains(i)).collect();
        }
        _ => {}
    }
}

/// The texture set list: its menu, then Global settings and a row per texture set. A set's tick
/// includes it in the export or leaves it out and changes nothing else; picking a row opens its
/// page and leaves the ticks alone. An excluded set reads muted, and "*" marks a set with overrides.
pub(super) fn show(app: &mut TextureCraftApp, ui: &mut Ui) {
    checks_menu(app, ui);

    let count = app.session.set_count();
    let mut rows = vec![SetRow::Global, SetRow::Rule];
    rows.extend((0..count).map(SetRow::Set));
    let names: Vec<String> = (0..count).map(|i| app.session.doc.project.texture_sets.get(i).map(|t| t.name.clone()).unwrap_or_default()).collect();
    let export = &app.ui.export;
    let shown = export.page.filter(|i| *i < count).map_or(SetRow::Global, SetRow::Set);
    let source = Rows { rows: &rows, skip: &export.skip };
    let columns = vec![ColumnSpec::toggle(CHECK, Label::Empty, ToggleColumn::sweepable()), ColumnSpec::new(NAME, Label::Empty, ColumnWidth::Content)];

    let out = List::<SetRow>::new(tr("Texture sets"))
        .select(SelectMode::Single)
        .natural_height(true)
        .allow_empty(false)
        .header(false)
        .space(SpaceAction::ToggleCell)
        .columns(columns)
        .selection(Bind::given(Selection::single(shown)))
        .show_items(ui, &source, &mut |key, icx| match *key {
            SetRow::Rule => ListRow::separator(),
            SetRow::Global => ListRow::new(tr("Global settings")).cells(icx.cells()),
            SetRow::Set(i) => {
                let name = names.get(i).cloned().unwrap_or_default();
                let on = !export.skip.contains(&i);
                let tick = trf("Include {set}", &[("set", &name)]);
                let mut row = ListRow::new(name).cells(icx.cells()).toggle(ToggleCell::check(CHECK, ToggleState::of(on), tick));
                if !on {
                    row = row.ink(RowInk::Muted);
                }
                if export.sets.get(&i).is_some_and(SetExport::any) {
                    row = row.trailing_named("*", tr("Override(s) active"));
                }
                row
            }
        });

    // A pick names the page; Global settings is no page
    let page_of = |row: &SetRow| match row {
        SetRow::Global => Some(None),
        SetRow::Set(i) => Some(Some(*i)),
        SetRow::Rule => None,
    };
    let mut page = None;
    let mut ticks = Vec::new();
    for event in &out.events {
        match event {
            CollectionEvent::Toggle(edit) => {
                if let Some(toggle) = edit.landed()
                    && let SetRow::Set(i) = toggle.key
                {
                    ticks.push((i, toggle.on));
                }
            }
            CollectionEvent::Selection { change, .. } => match change {
                SelectionChange::Set(keys) => page = keys.last().and_then(page_of).or(page),
                SelectionChange::Toggle(key) => page = page_of(key).or(page),
                SelectionChange::Clear => page = Some(None),
                _ => {}
            },
            _ => {}
        }
    }

    let export = &mut app.ui.export;
    for (i, on) in ticks {
        include(&mut export.skip, i, on);
    }
    if let Some(page) = page {
        export.page = page;
    }
}
