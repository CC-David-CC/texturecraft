//! A list of loaded files under its label, one row per file with its remove part, and the add button beside the list.
//! The files are engine state: the list reports each add and remove for the host to run as a command

use std::borrow::Cow;
use std::collections::HashMap;

use craft::behavior::{DisplayOrder, IconId, ItemSource};
use craft::ui::buttons::IconButton;
use craft::ui::contract::{CollectionEvent, FieldLayout, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _, Sizing};
use craft::ui::form::Field;
use craft::ui::list::{List, ListRow, RowEvent, RowInk, TrailingFace, TrailingPart};
use craft::ui::primitives::IconSpec;
use craft::ui::runtime::env::Label;
use egui::Ui;

/// A row's remove part
const REMOVE: TrailingPart = TrailingPart::new(0);

/// One file's row
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FileRow<'a> {
    /// The file's name, the row's label
    pub(crate) name: &'a str,
    /// The folder it was loaded from, the row's detail line
    pub(crate) folder: Option<&'a str>,
    /// The file is still loading: the row is dimmed and cannot be removed yet
    pub(crate) loading: bool,
}

/// The add button beside the list
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileListAdd<'a> {
    /// Its icon, from the icon catalog
    pub(crate) icon: IconId,
    /// Its name and tooltip
    pub(crate) label: &'a str,
    /// Whether it can be pressed now
    pub(crate) enabled: bool,
}

/// What the list was asked this pass
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct FileListResponse {
    /// The add button was pressed
    pub(crate) add: bool,
    /// The remove part of the file at this index of the rows was pressed
    pub(crate) removed: Option<usize>,
}

/// The rows as the list's item source, keyed by the file (its folder and name), so a press that spans frames stays on
/// its file when rows come or go. Equal files get distinct keys by their order among equals
struct Rows<'r, 'a> {
    rows: &'r [FileRow<'a>],
    keys: Vec<String>,
    at: HashMap<String, usize>,
}

impl<'r, 'a> Rows<'r, 'a> {
    fn new(rows: &'r [FileRow<'a>]) -> Self {
        let mut seen: HashMap<String, usize> = HashMap::new();
        let mut keys = Vec::with_capacity(rows.len());
        let mut at = HashMap::with_capacity(rows.len());
        for (index, row) in rows.iter().enumerate() {
            let base = format!("{}\u{1f}{}", row.folder.unwrap_or(""), row.name);
            let count = seen.entry(base.clone()).or_insert(0);
            let key = if *count == 0 { base } else { format!("{base}\u{1f}{count}") };
            *count += 1;
            at.insert(key.clone(), index);
            keys.push(key);
        }
        Self { rows, keys, at }
    }
}

impl DisplayOrder<String> for Rows<'_, '_> {
    fn len(&self) -> usize {
        self.rows.len()
    }

    fn key(&self, at: usize) -> String {
        self.keys[at].clone()
    }

    fn index_of(&self, key: &String) -> Option<usize> {
        self.at.get(key).copied()
    }

    fn text(&self, at: usize) -> Option<Cow<'_, str>> {
        self.rows.get(at).map(|row| Cow::Borrowed(row.name))
    }
}

impl ItemSource<String> for Rows<'_, '_> {}

/// The list `label` over `rows`, at least `min_rows` rows tall and as tall as its rows, with `add` beside it
/// (disabled while `add.enabled` is false or the ui is disabled). Each row shows a cube, the file's name
/// and its folder, both end-elided with the full path as the row's tooltip, and a remove part named `remove_label`
/// with the file's name; a loading row is dimmed and has none. The add and the remove asked for this pass
pub(crate) fn file_list(
    ui: &mut Ui,
    label: impl Into<Label>,
    rows: &[FileRow<'_>],
    min_rows: u16,
    add: FileListAdd<'_>,
    remove_label: impl Into<Label>,
) -> FileListResponse {
    let label: Label = label.into();
    let remove_label: Label = remove_label.into();
    let can_add = add.enabled && ui.is_enabled();
    let add_label = Label::from(add.label.to_owned());
    // The list spans the row beside the add button, empty too, and is as tall as its rows, never scrolling, as a
    // property row's file list
    let tall = u16::try_from(rows.len()).unwrap_or(u16::MAX).max(min_rows);
    let source = Rows::new(rows);
    let mut added = false;
    let shown = Field::new(label.clone())
        .layout(FieldLayout::Above)
        .trailing(|ui, _| {
            let button = IconButton::new(add.icon.clone()).label(add_label.clone()).tooltip(add_label.clone()).enabled(can_add).show(ui);
            added |= can_add && button.clicked();
        })
        .show(ui, |ui, _| {
            List::<String>::new(label.clone())
                .select(SelectMode::None)
                .sizing(Sizing::FillWidth)
                .min_rows(min_rows)
                .max_rows(tall)
                .show_items(ui, &source, &mut |key, _| {
                    source.index_of(key).and_then(|at| rows.get(at)).map_or_else(ListRow::spacer, |row| file_row(row, &remove_label))
                })
                .events
        });

    let mut answer = FileListResponse { add: added, removed: None };
    for event in shown.inner.into_iter().flatten() {
        if let CollectionEvent::Item(key, RowEvent::Trailing { part, .. }) = event
            && part == REMOVE
            && let Some(at) = source.index_of(&key)
            && rows.get(at).is_some_and(|row| !row.loading)
        {
            answer.removed = Some(at);
        }
    }
    answer
}

/// The list row of `row`: its remove part is named `remove_label` and the file's name, so each row's part has its own
/// name
fn file_row(row: &FileRow<'_>, remove_label: &Label) -> ListRow<'static> {
    let full = match row.folder {
        Some(folder) => format!("{}\n{folder}", row.name),
        None => row.name.to_owned(),
    };
    let mut item = ListRow::new(row.name.to_owned()).icon(IconSpec::svg(IconId::new("cube"))).tooltip(full);
    if let Some(folder) = row.folder {
        item = item.detail(folder.to_owned());
    }
    if row.loading {
        return item.ink(RowInk::Dimmed);
    }
    let name = format!("{} {}", remove_label.as_str(), row.name);
    item.trailing_part(REMOVE, TrailingFace::Icon(IconSpec::svg(IconId::new("close"))), name)
}
