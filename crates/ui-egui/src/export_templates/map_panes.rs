//! The Output templates tab's map panes: Input maps in their groups, then Mesh maps above Converted maps. Their rows
//! are dragged onto an output map's channels; a map an output reads carries a square of its colour.

use std::borrow::Cow;
use std::sync::LazyLock;

use craft::behavior::{ColumnKey, ColumnWidth, DisplayOrder, ItemSource};
use craft::theme::Srgba;
use craft::ui::contract::{ColumnSpec, ListDrag, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _, Sizing, TooltipSpec};
use craft::ui::display::{Divider, Text};
use craft::ui::layout_components::Stack;
use craft::ui::list::{HueTarget, List, ListRow};
use craft::ui::primitives::IconSpec;
use craft::ui::style::{DataColor, TypeRole};
use egui::{Color32, Ui};
use texturecraft_engine::formats::SourceRef;

use super::map_lists::{CONVERTED_MAPS, INPUT_MAPS, MESH_MAPS};
use super::same_source;
use crate::i18n::{n_, tr};
use crate::project_form::NOT_AVAILABLE;

/// The one column of a pane's rows: the map's name
const NAME: ColumnKey = ColumnKey::new("name");

/// How to use a map row, as its tooltip
const DRAG_TIP: &str = n_("Drop an input map onto a channel to assign it to that output.");

/// One row of a pane: a group's heading, or a map with what it reads (None: not available yet)
struct PaneRow {
    name: &'static str,
    source: Option<SourceRef>,
    heading: bool,
}

impl PaneRow {
    fn map(&(name, ref source): &(&'static str, Option<SourceRef>)) -> PaneRow {
        PaneRow { name, source: source.clone(), heading: false }
    }
}

/// The Input maps rows: each group's heading, then its maps. Position `at` is the row's key, so the drag payload
/// reads it from here without borrowing the pass: with groups `[Base: a, b]` and `[Coat: c]`, 0 is Base, 1 is `a`,
/// 2 is `b`, 3 is Coat and 4 is `c`.
static INPUT_ROWS: LazyLock<Vec<PaneRow>> = LazyLock::new(|| {
    let mut rows = Vec::new();
    for &(name, ref entries) in INPUT_MAPS.iter() {
        rows.push(PaneRow { name, source: None, heading: true });
        rows.extend(entries.iter().map(PaneRow::map));
    }
    rows
});

/// The Mesh maps rows
static MESH_ROWS: LazyLock<Vec<PaneRow>> = LazyLock::new(|| MESH_MAPS.iter().map(PaneRow::map).collect());

/// The Converted maps rows
static CONVERTED_ROWS: LazyLock<Vec<PaneRow>> = LazyLock::new(|| CONVERTED_MAPS.iter().map(PaneRow::map).collect());

/// A pane's rows as a collection's items, keyed by position; headings are sections the keys pass over
struct PaneItems(&'static [PaneRow]);

impl DisplayOrder<usize> for PaneItems {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn key(&self, at: usize) -> usize {
        at
    }

    fn index_of(&self, key: &usize) -> Option<usize> {
        (*key < self.0.len()).then_some(*key)
    }

    fn is_section(&self, at: usize) -> bool {
        self.0.get(at).is_some_and(|row| row.heading)
    }

    fn text(&self, at: usize) -> Option<Cow<'_, str>> {
        self.0.get(at).map(|row| Cow::Borrowed(tr(row.name)))
    }
}

impl ItemSource<usize> for PaneItems {}

/// The Input maps pane: its title over the input maps in their groups. `marked` is the sources the template reads,
/// made once per pass by the tab for both panes.
pub(super) fn input_maps(ui: &mut Ui, marked: &[(SourceRef, Srgba)]) {
    let _ = Stack::new().sizing(Sizing::FillHeight).show(ui, |ui, _| {
        title(ui, n_("Input maps"));
        pane(ui, n_("Input map list"), &INPUT_ROWS, marked);
    });
}

/// The side pane: Mesh maps above Converted maps, a divider between them.
pub(super) fn mesh_and_converted(ui: &mut Ui, marked: &[(SourceRef, Srgba)]) {
    let _ = Stack::new().sizing(Sizing::FillHeight).show(ui, |ui, _| {
        title(ui, n_("Mesh maps"));
        pane(ui, n_("Mesh map list"), &MESH_ROWS, marked);
        let _ = Divider::horizontal().show(ui);
        title(ui, n_("Converted maps"));
        pane(ui, n_("Converted map list"), &CONVERTED_ROWS, marked);
    });
}

/// A pane's title, in the strong body text
fn title(ui: &mut Ui, text: &'static str) {
    let _ = Text::new(tr(text)).role(TypeRole::BodyStrong).show(ui);
}

/// The rows of a pane named `label`: a map row drags what it reads, a used map shows a square of its colour, a missing
/// one reads muted and says why
fn pane(ui: &mut Ui, label: &'static str, rows: &'static [PaneRow], marked: &[(SourceRef, Srgba)]) {
    let items = PaneItems(rows);
    let columns = vec![ColumnSpec::new(NAME, tr(n_("Name")), ColumnWidth::fill(1.0))];
    let source_of = move |drag: &ListDrag<usize>| rows.get(drag.grabbed).and_then(|row| row.source.clone());
    let _ = List::<usize>::new(tr(label)).select(SelectMode::None).natural_height(true).header(false).columns(columns).drag_payload(source_of).show_items(
        ui,
        &items,
        &mut |key, icx| {
            let Some(row) = rows.get(*key) else { return ListRow::spacer() };
            if row.heading {
                return ListRow::new(tr(row.name)).section_heading();
            }

            let shown = ListRow::new(tr(row.name)).cells(icx.cells());
            let Some(source) = &row.source else {
                return shown.cell_muted(NAME).cell_tip(NAME, tr(NOT_AVAILABLE));
            };
            let shown = shown.tooltip(TooltipSpec::new(tr(DRAG_TIP)));
            match marked.iter().find(|(used, _)| same_source(used, source)) {
                Some((_, color)) => shown.icon(IconSpec::swatch(*color)).hue(DataColor::new(Color32::from(*color)), HueTarget::Icon),
                None => shown,
            }
        },
    );
}
