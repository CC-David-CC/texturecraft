//! The Baking Log panel: the latest bake under three tabs, read from the session's bake record

use std::cell::Cell;

use craft::behavior::{IconId, SelectionChange, keyed};
use craft::theme::variant::Tone;
use craft::ui::buttons::ToggleButton;
use craft::ui::contract::{Bind, CollectionEvent, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _};
use craft::ui::display::Badge;
use craft::ui::layout_components::Row;
use craft::ui::list::{List, ListRow, RowEvent, RowInk, TrailingFace, TrailingPart};
use craft::ui::primitives::IconSpec;
use craft::ui::runtime::env::Label;
use craft::ui::sections::Panel;
use craft::ui::style::Ink;
use craft::ui::tabs::{Tab, TabKind, TabStrip};
use egui::Ui;
use serde_json::json;
use texturecraft_engine::bake::{BakeLog, BakeLogMap, BakeLogMatching, BakeMapState};
use texturecraft_engine::core::BakedMap;

use crate::TextureCraftApp;
use crate::docking::Panel as DockPanel;
use crate::i18n::{baked_map_label, tr, trf};

mod baking_log_tab;
mod high_poly_list;
mod matching_list;

pub use baking_log_tab::BakingLogTab;

/// The open-settings arrow at an issue row's right end
const OPEN: TrailingPart = TrailingPart::new(0);

/// Shows the Baking Log panel: the tab strip with the issues filter, then the shown tab's list
pub(crate) fn body(app: &mut TextureCraftApp, ui: &mut Ui) {
    // The strip changes the tab and the filter before the body is laid out, in the same pass
    let tab = Cell::new(app.ui.baking_log_tab);
    let issues_only = Cell::new(app.ui.baking_log_issues_only);
    // Taken whenever the Baking Process tab shows, so a reveal the bake raised scrolls once and is not kept for later
    let reveal = if tab.get() == BakingLogTab::BakingProcess { app.ui.baking_log_reveal.take() } else { None };
    let log = &app.session.bake_log;
    let folded = &app.ui.baking_log_folded;
    let mut open_settings = None;
    let mut folds = Vec::new();

    // Each tab's body is one list, which scrolls its rows under the strip
    Panel::new(tr("Baking Log").to_owned())
        .collection_body()
        .strip(|ui, _| {
            Row::new().show(ui, |ui, _| {
                let strip = TabStrip::new(tr("Baking Log Tabs").to_owned()).kind(TabKind::Panel).shown(tab.get()).show_items(
                    ui,
                    &keyed(&BakingLogTab::ALL, |tab: &BakingLogTab| *tab),
                    &mut |key, _| {
                        // A tab whose work runs swaps its icon for the accent dots
                        let icon = if running(log, *key) { IconSpec::svg(IconId::new("dots_three")).ink(Ink::Accent) } else { key.icon() };
                        Tab::new(tr(key.name()).to_owned()).icon(icon)
                    },
                );
                let picked = strip.picked.or_else(|| {
                    strip.response.events.into_iter().find_map(|event| match event {
                        CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } => keys.last().copied(),
                        _ => None,
                    })
                });
                if let Some(picked) = picked {
                    tab.set(picked);
                }

                let issue_count = issue_count(log, tab.get());
                let mut on = issues_only.get();
                let ink = if issue_count > 0 { Ink::Tone(Tone::Warn) } else { Ink::Muted };
                ToggleButton::new(tr("Show only rows with an issue").to_owned(), Bind::bound(&mut on))
                    .icon(IconSpec::svg(IconId::new("warning")).ink(ink))
                    .icon_only()
                    .show(ui);
                issues_only.set(on);
                if issue_count > 0 {
                    Badge::count(issue_count as u32).show(ui);
                }
            });
        })
        .show(ui, |ui, _| {
            let (tab, issues_only) = (tab.get(), issues_only.get());
            if tab == BakingLogTab::MatchingByName && !log.maps.is_empty() && log.matching.is_none() {
                // PLAN: the framework's empty text is plain, so the setting and value are not set in SemiBold
                let sentence = trf("Set {setting} to {value} to pair parts by name.", &[("setting", &tr("Match")), ("value", &tr("By Mesh Name"))]);
                placeholder(ui, tab, sentence);
                return;
            }
            if issues_only && issue_count(log, tab) == 0 {
                placeholder(ui, tab, no_issues(tab));
                return;
            }
            match tab {
                BakingLogTab::BakingProcess => open_settings = baking_process(ui, &log.maps, issues_only, reveal),
                BakingLogTab::HighPolyParameters => folds = high_poly_list::high_poly_list(ui, &log.highs, issues_only, folded),
                BakingLogTab::MatchingByName => {
                    if let Some(matching) = &log.matching {
                        matching_list::matching_list(ui, matching, issues_only);
                    }
                }
            }
        });

    app.ui.baking_log_tab = tab.get();
    app.ui.baking_log_issues_only = issues_only.get();
    for (set, open) in folds {
        if open {
            app.ui.baking_log_folded.remove(&set);
        } else {
            app.ui.baking_log_folded.insert(set);
        }
    }
    if let Some((texture_set, map)) = open_settings {
        open_map_settings(app, texture_set, map);
    }
}

/// Points the Baking Process list at the map being baked, called after the bake poll moves the log: the next body scrolls to it once.
/// With no map baking the request stays as it was.
pub(crate) fn follow(app: &mut TextureCraftApp) {
    if let Some(row) = app.session.bake_log.maps.iter().find(|row| row.state == BakeMapState::Baking) {
        app.ui.baking_log_reveal = Some((row.texture_set, row.map));
    }
}

/// Show `map`'s settings of `texture_set` in Mesh Map Settings, as picking it in Mesh Map Bakers does
fn open_map_settings(app: &mut TextureCraftApp, texture_set: usize, map: BakedMap) {
    // A guard against a row naming a set the session no longer has
    if texture_set >= app.session.set_count() {
        return;
    }

    if texture_set != app.session.ts() {
        app.run("textureSet.select", json!({ "ts": texture_set }));
    }
    app.ui.selected_baked_map = Some(map);
    app.ui.dock.focus(DockPanel::MeshMapSettings);
}

/// How many rows of `tab` have an issue, for the issues filter's count
fn issue_count(log: &BakeLog, tab: BakingLogTab) -> usize {
    match tab {
        BakingLogTab::BakingProcess => log.maps.iter().filter(|row| row.state.is_issue()).count(),
        BakingLogTab::HighPolyParameters => log.highs.iter().filter(|row| row.state.is_issue()).count(),
        BakingLogTab::MatchingByName => log.matching.as_ref().map_or(0, BakeLogMatching::issue_count),
    }
}

/// Whether the work `tab` shows is still running: the bake's maps, or the loading of its high poly files
fn running(log: &BakeLog, tab: BakingLogTab) -> bool {
    match tab {
        BakingLogTab::BakingProcess => log.is_running(),
        BakingLogTab::HighPolyParameters => log.is_loading_high_polys(),
        BakingLogTab::MatchingByName => false,
    }
}

/// The name of the list `tab` shows
pub(super) fn list_name(tab: BakingLogTab) -> &'static str {
    match tab {
        BakingLogTab::BakingProcess => tr("Maps of the latest bake"),
        BakingLogTab::HighPolyParameters => tr("High poly files of the latest bake"),
        BakingLogTab::MatchingByName => tr("Matched parts of the latest bake"),
    }
}

/// What the issues filter leaves when `tab` has no issue: one line for that tab, and how to see every row
fn no_issues(tab: BakingLogTab) -> String {
    let message = match tab {
        BakingLogTab::BakingProcess => tr("Every map so far baked without a problem."),
        BakingLogTab::HighPolyParameters => tr("Every high poly file so far loaded."),
        BakingLogTab::MatchingByName => tr("Every part so far has its partner."),
    };
    format!("{message}\n{}", tr("Turn off the issues filter to see every row."))
}

/// A list of `tab` with no rows, which says `text` in its empty state
fn placeholder(ui: &mut Ui, tab: BakingLogTab, text: String) {
    const NONE: [usize; 0] = [];
    List::new(list_name(tab).to_owned())
        .select(SelectMode::None)
        .empty(text)
        .show_items(ui, &keyed(&NONE, |at: &usize| *at), &mut |_, _| ListRow::new(Label::Empty));
}

/// How a state shows in its row: the glyph and tone before the name, and the words a reader hears as the row's description
pub(super) struct StateLook {
    /// The glyph before the name
    pub(super) icon: &'static str,
    /// The tone of the glyph
    pub(super) tone: Tone,
    /// The state in a word
    pub(super) word: &'static str,
    /// Why the work did not finish, when it did not
    pub(super) reason: Option<String>,
    /// How strongly the name reads
    pub(super) ink: RowInk,
    /// The name in the strong weight: the work in progress
    pub(super) strong: bool,
}

impl StateLook {
    /// `row` with this look
    pub(super) fn apply(self, row: ListRow<'static>) -> ListRow<'static> {
        let description = match &self.reason {
            Some(reason) => format!("{}: {reason}", self.word),
            None => self.word.to_owned(),
        };
        // PLAN: assumed icon ids circle_dashed, dots_three, check, x_circle and warning in the craft icon set
        row.icon(IconSpec::svg(IconId::new(self.icon))).tone(self.tone).ink(self.ink).strong(self.strong).description(description)
    }
}

/// The look of a map's bake state
fn map_look(state: &BakeMapState) -> StateLook {
    let look = |icon, tone, word, reason: Option<String>, ink, strong| StateLook { icon, tone, word, reason, ink, strong };
    match state {
        BakeMapState::Waiting => look("circle_dashed", Tone::Neutral, tr("Waiting"), None, RowInk::Dimmed, false),
        BakeMapState::Baking => look("dots_three", Tone::Accent, tr("Baking"), None, RowInk::Normal, true),
        BakeMapState::Baked => look("check", Tone::Neutral, tr("Baked"), None, RowInk::Normal, false),
        BakeMapState::Failed(reason) => look("x_circle", Tone::Bad, tr("Not baked"), Some(reason.clone()), RowInk::Normal, false),
        BakeMapState::Canceled => {
            look("warning", Tone::Warn, tr("Canceled"), Some(tr("The bake was canceled before this map was kept.").to_owned()), RowInk::Normal, false)
        }
    }
}

/// One row per texture set and map (with an issue, if `issues_only`) in bake order; returns the map whose settings its arrow asked for.
///
/// `reveal` is the map being baked, which the bake raised once: the list scrolls so it and the map after it show. The
/// issues filter hides a map being baked, so it scrolls nothing then.
fn baking_process(ui: &mut Ui, maps: &[BakeLogMap], issues_only: bool, reveal: Option<(usize, BakedMap)>) -> Option<(usize, BakedMap)> {
    let shown: Vec<&BakeLogMap> = maps.iter().filter(|row| !issues_only || row.state.is_issue()).collect();
    let reveal = reveal.filter(|_| !issues_only).and_then(|(set, map)| {
        let named = |row: &BakeLogMap| row.texture_set == set && row.map == map;
        let at = shown.iter().position(|row| named(row) && row.state == BakeMapState::Baking).or_else(|| shown.iter().position(|row| named(row)))?;
        // The next map comes into view too, so the list shows what follows the map being baked
        Some((at + 1).min(shown.len().saturating_sub(1)))
    });

    let mut list = List::new(list_name(BakingLogTab::BakingProcess).to_owned()).select(SelectMode::None);
    if let Some(key) = reveal {
        list = list.reveal(key);
    }
    // Rows are keyed by their place in bake order: the same set and map can appear more than once in a bake request
    let order: Vec<usize> = (0..shown.len()).collect();
    let source = keyed(&order, |at: &usize| *at);
    let out = list.show_items(ui, &source, &mut |_, item| {
        let row = shown[item.at];
        let name = format!("{} {}", row.set_name, tr(baked_map_label(row.map)));
        let mut list_row = map_look(&row.state).apply(ListRow::new(name.clone()));
        if row.state.is_issue() {
            let arrow = TrailingFace::Icon(IconSpec::svg(IconId::new("open")));
            list_row = list_row.trailing_part_revealed(OPEN, arrow, trf("Open the {name} settings", &[("name", &name)]));
        }
        list_row
    });
    out.events.into_iter().find_map(|event| match event {
        CollectionEvent::Item(at, RowEvent::Trailing { part, .. }) if part == OPEN => shown.get(at).map(|row| (row.texture_set, row.map)),
        _ => None,
    })
}
