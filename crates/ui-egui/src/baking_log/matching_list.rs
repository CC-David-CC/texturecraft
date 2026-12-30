//! The Baking Log's Matching by Name tab: which low poly part the latest bake paired with which high poly part

use craft::behavior::{ColumnKey, ColumnWidth, keyed};
use craft::theme::variant::Tone;
use craft::ui::contract::{ColumnSpec, SelectMode, ShowCollection as _};
use craft::ui::list::{CellStatus, List, ListRow};
use egui::Ui;
use texturecraft_engine::bake::{BakeLogMatching, NamePair};

use super::{BakingLogTab, list_name};
use crate::i18n::{tr, trf};

/// The low poly and the high poly part columns
const LOW: ColumnKey = ColumnKey::new("low");
const HIGH: ColumnKey = ColumnKey::new("high");

/// The two columns under their captions and a row per pair (only the parts with no partner, if `issues_only`)
pub(super) fn matching_list(ui: &mut Ui, matching: &BakeLogMatching, issues_only: bool) {
    let columns = vec![
        ColumnSpec::new(LOW, caption(tr("Low poly mesh ({suffix})"), &matching.low_suffix), ColumnWidth::fill(1.0)),
        ColumnSpec::new(HIGH, caption(tr("High poly mesh ({suffix})"), &matching.high_suffix), ColumnWidth::fill(1.0)),
    ];
    let shown: Vec<&NamePair> = matching.pairs.iter().filter(|pair| !issues_only || pair.unpaired()).collect();
    // A pair is named by its two parts, which a new bake keeps for the same pair
    let source = keyed(&shown, |pair: &&NamePair| (pair.low.clone(), pair.high.clone()));
    List::new(list_name(BakingLogTab::MatchingByName).to_owned())
        .select(SelectMode::None)
        .columns(columns)
        .show_items(ui, &source, &mut |_, item| pair_row(shown[item.at]).cells(item.cells()));
}

/// A column caption in capitals, with the set's `suffix` kept as typed
fn caption(template: &str, suffix: &str) -> String {
    template.split("{suffix}").map(str::to_uppercase).collect::<Vec<_>>().join(suffix)
}

/// A pair's row: the low poly part, then the high poly part; a side with no partner says "No match" in its column, and its tip tells why
fn pair_row(pair: &NamePair) -> ListRow<'static> {
    let no_match = tr("No match");
    let reason = match (&pair.low, &pair.high) {
        (Some(low), None) => Some(trf("No high poly part pairs with {part} by name, so it bakes from none.", &[("part", low)])),
        (None, Some(high)) => Some(trf("No low poly part pairs with {part} by name, so no texture set bakes from it.", &[("part", high)])),
        _ => None,
    };
    // PLAN: a status cell shows its word beside the warning glyph; the list has no glyph-only cell
    let missing = || {
        let status = CellStatus::new(Tone::Warn, no_match);
        match &reason {
            Some(reason) => status.tip(reason.clone()),
            None => status,
        }
    };
    // The label column holds the low part, so a pair with none carries the status in its place
    let mut row = ListRow::new(pair.low.clone().unwrap_or_else(|| no_match.to_owned()));
    match (&pair.low, &pair.high) {
        (None, _) => row = row.cell_status(LOW, missing()),
        (_, None) => row = row.cell_status(HIGH, missing()),
        _ => {}
    }
    if let Some(high) = &pair.high {
        row = row.cell(HIGH, high.clone());
    }
    row
}
