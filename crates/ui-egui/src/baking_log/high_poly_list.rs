//! The Baking Log's High Poly Parameters tab: each texture set of the latest bake and the high poly files it loads

use std::collections::BTreeSet;

use craft::behavior::{DisplayOrder, ItemSource};
use craft::theme::variant::Tone;
use craft::ui::contract::{CollectionEvent, SelectMode, ShowCollection as _};
use craft::ui::list::{List, ListRow, RowInk};
use egui::Ui;
use texturecraft_engine::bake::{BakeHighState, BakeLogHigh};

use super::{BakingLogTab, StateLook, list_name};
use crate::i18n::tr;

/// A row of the tree: a texture set, or one of its files by the set and its name
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum HighKey {
    Set(usize),
    File(usize, String),
}

/// One shown row: a set with whether it is open and its name, or a file
enum HighRow<'a> {
    Set { texture_set: usize, name: &'a str, open: bool },
    File(&'a BakeLogHigh),
}

/// The tree's rows in display order: each set, and under an open one its files
struct HighRows<'a>(Vec<HighRow<'a>>);

impl DisplayOrder<HighKey> for HighRows<'_> {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn key(&self, at: usize) -> HighKey {
        match &self.0[at] {
            HighRow::Set { texture_set, .. } => HighKey::Set(*texture_set),
            HighRow::File(file) => HighKey::File(file.texture_set, file.file.clone()),
        }
    }

    fn depth(&self, at: usize) -> usize {
        usize::from(matches!(self.0[at], HighRow::File(_)))
    }

    fn has_children(&self, at: usize) -> bool {
        matches!(self.0[at], HighRow::Set { .. })
    }

    fn open(&self, at: usize) -> bool {
        matches!(self.0[at], HighRow::Set { open: true, .. })
    }
}

impl ItemSource<HighKey> for HighRows<'_> {}

/// A row per texture set that loads high polys, folding open onto a row per file (with an issue, if `issues_only`).
/// Sets in `folded` start closed; returns each set the user opened or closed this pass, with its new state.
pub(super) fn high_poly_list(ui: &mut Ui, highs: &[BakeLogHigh], issues_only: bool, folded: &BTreeSet<usize>) -> Vec<(usize, bool)> {
    let mut rows = Vec::new();
    let mut start = 0;
    while start < highs.len() {
        let set = highs[start].texture_set;
        let end = highs[start..].iter().position(|row| row.texture_set != set).map_or(highs.len(), |length| start + length);
        let files: Vec<&BakeLogHigh> = highs[start..end].iter().filter(|row| !issues_only || row.state.is_issue()).collect();
        start = end;

        let Some(first) = files.first() else { continue };
        let open = !folded.contains(&set);
        rows.push(HighRow::Set { texture_set: set, name: &first.set_name, open });
        if open {
            rows.extend(files.into_iter().map(HighRow::File));
        }
    }
    let rows = HighRows(rows);

    let out =
        List::new(list_name(BakingLogTab::HighPolyParameters).to_owned()).tree(true).select(SelectMode::None).show_items(
            ui,
            &rows,
            &mut |_, item| match &rows.0[item.at] {
                HighRow::Set { name, open, .. } => ListRow::new(name.to_string()).depth(0).group(*open),
                HighRow::File(file) => file_row(file).depth(1),
            },
        );
    out.events
        .into_iter()
        .filter_map(|event| match event {
            CollectionEvent::Open(change) => match change.key {
                HighKey::Set(set) => Some((set, change.open)),
                HighKey::File(..) => None,
            },
            _ => None,
        })
        .collect()
}

/// A high poly file's row under its texture set: its name and how loading it went; a file not loaded tells why in its description
fn file_row(row: &BakeLogHigh) -> ListRow<'static> {
    let look = |icon, tone, word, reason: Option<String>, ink| StateLook { icon, tone, word, reason, ink, strong: false };
    let state = match &row.state {
        BakeHighState::Waiting => look("circle_dashed", Tone::Neutral, tr("Waiting"), None, RowInk::Dimmed),
        BakeHighState::Loading => look("dots_three", Tone::Accent, tr("Loading"), None, RowInk::Normal),
        BakeHighState::Loaded => look("check", Tone::Neutral, tr("Loaded"), None, RowInk::Normal),
        BakeHighState::Failed(reason) => look("x_circle", Tone::Bad, tr("Not loaded"), Some(reason.clone()), RowInk::Normal),
        BakeHighState::Canceled => {
            look("warning", Tone::Warn, tr("Canceled"), Some(tr("The bake was canceled before this file was loaded.").to_owned()), RowInk::Normal)
        }
    };
    state.apply(ListRow::new(row.file.clone()))
}
