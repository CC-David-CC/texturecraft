//! The shelf's type row: one icon per type, none picked shows every type; a type without matches is greyed and the row folds into one menu button when narrow

use craft::behavior::cursor::IconId;
use craft::ui::choice::{Segmented, SegmentedLayout};
use craft::ui::contract::{Bind, Entry, Show as _};
use egui::Ui;

use crate::i18n::{n_, tr};
use crate::project_form::NOT_AVAILABLE;
use crate::shelf::{TABS, Tab};

/// The icon of the button the row folds into
const FILTER_ICON: &str = "funnel";
/// The icon of the Fonts entry
const FONTS_ICON: &str = "text";
/// The entry after the types, greyed until fonts are assets
const FONTS: &str = n_("Fonts");
/// The value of the Fonts entry: past every type and past [`NO_TYPE`], so no pick can write it
const FONTS_VALUE: usize = TABS.len() + 1;

/// `app.ui.shelf_tab` while no type is picked: every type shows
pub(crate) const NO_TYPE: usize = TABS.len();

/// The picked type of a saved tab value: `None` for [`NO_TYPE`] (or anything past the types)
pub(crate) fn tab_at(tab: usize) -> Option<usize> {
    (tab < TABS.len()).then_some(tab)
}

/// The saved tab value of a picked type: [`NO_TYPE`] for none
pub(crate) fn index_of(picked: Option<usize>) -> usize {
    picked.unwrap_or(NO_TYPE)
}

/// The row; `counts[i]` is how many assets of `TABS[i]` match the search. A type without matches is disabled unless it is the picked one, so it can still be cleared
pub(crate) fn row(ui: &mut Ui, tab: &mut usize, counts: &[usize]) {
    let mut picked = tab_at(*tab);
    let mut entries: Vec<Entry<Option<usize>>> = TABS
        .iter()
        .enumerate()
        .map(|(index, (_, icon, label))| {
            let enabled = picked == Some(index) || counts.get(index).is_some_and(|count| *count > 0);
            Entry::new(Some(index), tr(label)).icon(IconId::new(icon)).enabled(enabled)
        })
        .collect();
    entries.push(Entry::new(Some(FONTS_VALUE), tr(FONTS)).icon(IconId::new(FONTS_ICON)).disabled_reason(tr(NOT_AVAILABLE)).menu_only(true));

    Segmented::optional(tr("Filter by type"), Bind::bound(&mut picked), &entries).layout(SegmentedLayout::fold(IconId::new(FILTER_ICON))).show(ui);
    *tab = index_of(picked);
}

/// Whether `tab` (an index into [`TABS`], or [`NO_TYPE`]) shows assets of type `kind`
pub(crate) fn shows(tab: usize, kind: Tab) -> bool {
    TABS.get(tab).is_none_or(|(shown, _, _)| *shown == kind)
}

#[cfg(test)]
mod tests {
    use craft::ui::primitives::has_icon;

    use super::{FILTER_ICON, FONTS_ICON, IconId, TABS};

    #[test]
    fn the_catalog_draws_every_asset_filter() {
        let tabs = TABS.iter().map(|(_, name, _)| *name);
        for name in tabs.chain([FILTER_ICON, FONTS_ICON]) {
            assert!(has_icon(&IconId::new(name)), "Missing asset filter icon {name:?}");
        }
    }
}
