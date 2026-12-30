//! The Texture Sets list: one row per set, its UV tiles under it, in Painting mode under a bar of visibility,
//! description and solo controls, in Baking mode with each set's and tile's Include in Bake check

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;

use craft::behavior::{ColumnKey, ColumnWidth, DisplayOrder, EditEvent, IconId, ItemSource, Selection, SelectionChange};
use craft::ui::bars::{Bar, BarKind};
use craft::ui::buttons::{IconButton, ToggleButton};
use craft::ui::contract::{
    Bind, CollectionEvent, CollectionResponse, ColumnSpec, Entry, PopupKind, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _,
    ToggleColumn, TooltipSpec, Trigger, request_rename,
};
use craft::ui::display::{Elide, Shade, Text};
use craft::ui::list::{List, ListRow, RowEvent, RowInk, ToggleCell, ToggleState};
use craft::ui::menu::Menu;
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::pickers::{Select, SelectLook};
use craft::ui::primitives::IconSpec;
use craft::ui::runtime::env::Label;

use craft::theme::variant::Tone;
use craft::ui::contract::Politeness;
use craft::ui::runtime::focus::FocusRequest;
use craft::ui::text::TextField;
use egui::Ui;
use serde_json::json;

use crate::TextureCraftApp;
use crate::bake_mode::BakeSetSelection;
use crate::i18n::{tr, trf};
use crate::shader_settings::INSTANCE_NAME;

use crate::state::TextureSetView;

mod description_mode;
mod set_row;

pub(crate) use description_mode::DescriptionMode;
use set_row::{SetRow, TileFlags};

/// Which list the panel shows: the painting list, or the baking list with its Include in Bake checks
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SetListMode {
    /// Visibility, rename, description and size of each set and tile
    Painting,
    /// The painting rows' visibility and sizes, with each set and tile included in the bake or not
    Baking,
}

/// The eye column: whether the set shows in the viewports
const EYE: ColumnKey = ColumnKey::new("eye");
/// The Baking mode's check column: whether the set or tile is baked
const INCLUDE: ColumnKey = ColumnKey::new("include");
/// The name column, which a rename edits
const NAME: ColumnKey = ColumnKey::new("name");

/// The value a following tile's size `Select` holds: no resolution is 0, so no entry is picked and the face shows
/// the set's size muted, as the placeholder
const FOLLOWS_SET: u32 = 0;

/// One row of the list: a texture set, or one UV tile of a set
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum RowKey {
    /// The set at this index of the project
    Set(usize),
    /// The tile of this UDIM in the set at this index
    Tile(usize, u32),
}

impl RowKey {
    /// The set the row belongs to
    fn set(self) -> usize {
        match self {
            RowKey::Set(set) | RowKey::Tile(set, _) => set,
        }
    }
}

/// A row in display order: its key, its set and, for a tile row, the tile's place in the set's `tiles`
#[derive(Clone, Copy, Debug)]
struct Line {
    key: RowKey,
    set: usize,
    tile: Option<usize>,
}

/// The rows shown, in display order: each set, then its tiles while it is not folded
struct Lines<'a> {
    lines: Vec<Line>,
    /// Each key's position in `lines`, built once per pass
    index: HashMap<RowKey, usize>,
    rows: &'a [SetRow],
    folded: &'a std::collections::BTreeSet<usize>,
}

impl<'a> Lines<'a> {
    fn new(rows: &'a [SetRow], folded: &'a std::collections::BTreeSet<usize>) -> Self {
        let mut lines = Vec::new();
        for (set, row) in rows.iter().enumerate() {
            lines.push(Line { key: RowKey::Set(set), set, tile: None });
            if !folded.contains(&set) {
                lines.extend(row.tiles.iter().enumerate().map(|(slot, (udim, _))| Line { key: RowKey::Tile(set, *udim), set, tile: Some(slot) }));
            }
        }
        let index = lines.iter().enumerate().map(|(at, line)| (line.key, at)).collect();
        Lines { lines, index, rows, folded }
    }

    fn line(&self, key: &RowKey) -> Option<(usize, Line)> {
        self.index.get(key).and_then(|at| Some((*at, *self.lines.get(*at)?)))
    }
}

impl DisplayOrder<RowKey> for Lines<'_> {
    fn len(&self) -> usize {
        self.lines.len()
    }

    fn key(&self, at: usize) -> RowKey {
        self.lines[at].key
    }

    fn index_of(&self, key: &RowKey) -> Option<usize> {
        self.index.get(key).copied()
    }

    fn depth(&self, at: usize) -> usize {
        usize::from(self.lines.get(at).is_some_and(|line| line.tile.is_some()))
    }

    fn has_children(&self, at: usize) -> bool {
        self.lines.get(at).is_some_and(|line| line.tile.is_none() && self.rows.get(line.set).is_some_and(|row| !row.tiles.is_empty()))
    }

    fn open(&self, at: usize) -> bool {
        self.lines.get(at).is_some_and(|line| !self.folded.contains(&line.set))
    }

    fn text(&self, at: usize) -> Option<Cow<'_, str>> {
        let line = self.lines.get(at)?;
        let row = self.rows.get(line.set)?;
        match line.tile {
            None => Some(Cow::Borrowed(row.name.as_str())),
            Some(slot) => row.tiles.get(slot).map(|(udim, _)| Cow::Owned(tile_label(*udim))),
        }
    }
}

impl ItemSource<RowKey> for Lines<'_> {
    fn toggled(&self, at: usize, column: &ColumnKey) -> bool {
        let Some(line) = self.lines.get(at) else { return false };
        let Some(row) = self.rows.get(line.set) else { return false };
        match line.tile {
            None if *column == EYE => row.visible,
            None if *column == INCLUDE => row.include,
            Some(slot) if *column == INCLUDE => row.tile_flags.get(slot).is_some_and(|flags| flags.included),
            _ => false,
        }
    }
}

/// What a field of a row asked for in the pass it was shown, run once the list is drawn
enum Action {
    /// A set's size `Select` picked a width
    Resize(usize, u32),
    /// A tile's size `Select` picked a resolution
    TileResolution(usize, u32, u32),
    /// The description editor committed its text
    Description(usize, String),
    /// The description editor closed
    EndEditing,
}

/// A pick in a set row's context menu
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowMenu {
    ToggleVisible,
    EditName,
    ResetName,
    EditDescription,
}

/// Shows the Texture Sets list of the open project in `mode`; with no project open it lists nothing
pub(crate) fn show(app: &mut TextureCraftApp, ui: &mut Ui, mode: SetListMode) {
    if !app.session.project_open {
        return;
    }

    let owner = (app.session.project_id, app.session.mesh_id);
    app.ui.texture_sets.for_owner(owner);
    let rows = set_rows(app);
    let active = app.session.ts();
    forget_gone(&mut app.ui.texture_sets, &rows, active);

    toolbar(app, ui, mode, &rows, active);

    // The Baking list's Shift range: its sets show selected, and every bake settings panel edits them all
    let range = match mode {
        SetListMode::Baking => BakeSetSelection::range(app.ui.texture_sets.bake_selection, &app.session),
        SetListMode::Painting => None,
    };
    if let Some(range) = &range
        && let Some(row) = rows.get(active)
    {
        let count = range.clone().count().to_string();
        let status = trf("Editing {count} texture sets. Showing settings for {set}.", &[("count", &count), ("set", &row.name)]);
        Notice::new(Tone::Neutral, status).layout(NoticeLayout::Inline).announce(Politeness::Polite).show(ui);
    }
    let selection = match &range {
        Some(range) => {
            let anchor = BakeSetSelection::anchor(app.ui.texture_sets.bake_selection, &app.session);
            Selection::new(range.clone().map(RowKey::Set).collect(), Some(RowKey::Set(active)), Some(RowKey::Set(anchor)))
        }
        None => match app.ui.texture_sets.tile {
            Some((set, udim)) if set == active => Selection::single(RowKey::Tile(set, udim)),
            _ => Selection::single(RowKey::Set(active)),
        },
    };

    let view = app.ui.texture_sets.clone();
    app.ui.texture_sets.focus_editor = false;
    let actions = RefCell::new(Vec::new());
    let lines = Lines::new(&rows, &view.folded);
    let out = rows_list(ui, mode, &lines, &view, selection, owner, &actions);

    apply_events(app, mode, &rows, &out);
    for action in actions.into_inner() {
        match action {
            Action::Resize(ts, width) => {
                app.start_resize(ts, width);
            }
            Action::TileResolution(ts, tile, resolution) => {
                app.run("textureSet.tile.resolution", json!({"ts": ts, "tile": tile, "resolution": resolution}));
            }
            Action::Description(ts, text) => {
                if rows.get(ts).is_some_and(|row| text.trim() != row.description) {
                    app.run("textureSet.settings", json!({"ts": ts, "description": text.trim()}));
                }
            }
            Action::EndEditing => app.ui.texture_sets.editing = None,
        }
    }

    // The menu shows in every pass the list reports its request, so a row picked on a later frame still runs
    if mode == SetListMode::Painting
        && let Some(RowKey::Set(ts)) = out.menu.as_ref().map(|request| request.key)
        && let Some(row) = rows.get(ts)
    {
        let visibility = if row.visible { tr("Hide Texture Set") } else { tr("Show Texture Set") };
        let entries = [
            Entry::new(RowMenu::ToggleVisible, visibility).icon(IconSpec::svg(IconId::new(if row.visible { "eye_off" } else { "eye" }))),
            Entry::new(RowMenu::EditName, tr("Edit Name")).icon(IconSpec::svg(IconId::new("pencil"))),
            Entry::new(RowMenu::ResetName, tr("Reset Name to Original")).icon(IconSpec::svg(IconId::new("undo"))).enabled(row.renamed),
            Entry::new(RowMenu::EditDescription, tr("Edit Description")).icon(IconSpec::svg(IconId::new("note"))),
        ];
        match Menu::context(tr("Texture set"), &out.response).pick(ui, &entries).picked {
            Some(RowMenu::ToggleVisible) => {
                app.run("textureSet.visible", json!({"ts": ts}));
            }
            Some(RowMenu::EditName) => request_rename(ui.ctx(), out.response.id, &RowKey::Set(ts)),
            Some(RowMenu::ResetName) => {
                app.run("textureSet.rename", json!({"ts": ts, "reset": true}));
            }
            Some(RowMenu::EditDescription) => {
                app.ui.texture_sets.editing = Some(ts);
                app.ui.texture_sets.focus_editor = true;
            }
            None => {}
        }
    }

    // The hovered set is the one the viewports' set keys act on; a disabled list hovers none
    if ui.is_enabled()
        && let Some(key) = out.hovered
    {
        app.next_hovered_texture_set = Some((app.session.project_id, key.set()));
    }
}

/// The rows of the project's sets, read before drawing
fn set_rows(app: &TextureCraftApp) -> Vec<SetRow> {
    app.session
        .doc
        .project
        .texture_sets
        .iter()
        .enumerate()
        .map(|(index, set)| SetRow {
            name: set.name.clone(),
            description: set.description.clone(),
            renamed: app.session.original_set_name(index).is_some_and(|original| original != set.name),
            width: set.resolution,
            height: set.height(),
            visible: set.visible,
            tiles: set.uv_tiles.iter().map(|tile| (*tile, set.tile_resolution(*tile))).collect(),
            include: set.bake.common.is_enabled,
            tile_flags: set
                .uv_tiles
                .iter()
                .map(|tile| TileFlags { overridden: set.tile_resolutions.contains_key(tile), included: !set.bake_excluded_tiles.contains(tile) })
                .collect(),
        })
        .collect()
}

/// Drops view state that names what is gone: a picked tile stays picked only while its set is the active one and
/// still has it, and an edit only while its set exists
fn forget_gone(view: &mut TextureSetView, rows: &[SetRow], active: usize) {
    if view.tile.is_some_and(|(set, tile)| set != active || !rows.get(set).is_some_and(|row| row.tiles.iter().any(|(udim, _)| *udim == tile))) {
        view.tile = None;
    }
    if view.editing.is_some_and(|set| set >= rows.len()) {
        view.editing = None;
    }
}

/// The list's bar in both modes: the visibility menu and solo, then at the far end the descriptions menu in Painting
/// mode and the menu that checks sets for the bake in Baking mode
fn toolbar(app: &mut TextureCraftApp, ui: &mut Ui, mode: SetListMode, rows: &[SetRow], active: usize) {
    let visibility = [
        Entry::heading(tr("Visibility")),
        Entry::new("showAll", tr("Show All")).icon(IconSpec::svg(IconId::new("eye"))),
        Entry::new("hideAll", tr("Hide All")).icon(IconSpec::svg(IconId::new("eye_off"))),
        Entry::new("invert", tr("Invert Show/Hide")).icon(IconSpec::svg(IconId::new("swap_horizontal"))),
    ];
    let current = app.ui.texture_sets.descriptions;
    let mut descriptions = vec![Entry::heading(tr("Descriptions"))];
    descriptions.extend(
        [
            (DescriptionMode::HideEmpty, tr("Hide Empty Descriptions")),
            (DescriptionMode::ShowAll, tr("Show All Descriptions")),
            (DescriptionMode::HideAll, tr("Hide All Descriptions")),
        ]
        .map(|(mode, label)| Entry::new(mode, label).checked(mode == current)),
    );
    let checked = rows.iter().filter(|row| row.include).count();
    // Each item is one `bake.settings` call over every set, so it is one undo step and an agent can do the same
    let bake_checks = [
        Entry::heading(tr("Bake")),
        Entry::new("check", tr("Check All Texture Sets")).icon(IconSpec::svg(IconId::new("check"))).enabled(checked < rows.len()),
        Entry::new("uncheck", tr("Uncheck All Texture Sets")).icon(IconSpec::svg(IconId::new("square"))).enabled(checked > 0),
        Entry::new("invert", tr("Invert Checked Texture Sets")).icon(IconSpec::svg(IconId::new("swap_horizontal"))).enabled(!rows.is_empty()),
    ];
    let solo = rows.len() > 1 && rows.iter().enumerate().all(|(index, row)| row.visible == (index == active));
    let can_solo = rows.len() > 1;

    let mut shown_mode = None;
    let mut picked_mode = None;
    let mut picked_check = None;
    let mut run_solo = false;
    let bar = Bar::new(tr("Texture set tools"), BarKind::Tool).trailing(|ui, _| match mode {
        // The descriptions choice is the list's own look, so it stays in the UI, at the bar's far end
        SetListMode::Painting => {
            let button = IconButton::new(IconSpec::svg(IconId::new("list"))).label(tr("Texture set list settings")).popup(PopupKind::Menu).show(ui);
            if let Some(mode) = Menu::new(tr("Descriptions")).opened_by(&button.response, Trigger::Press).pick(ui, &descriptions).picked {
                picked_mode = Some(mode);
            }
        }
        SetListMode::Baking => {
            let button = IconButton::new(IconSpec::svg(IconId::new("list"))).label(tr("Texture sets to bake")).popup(PopupKind::Menu).show(ui);
            if let Some(check) = Menu::new(tr("Bake")).opened_by(&button.response, Trigger::Press).pick(ui, &bake_checks).picked {
                picked_check = Some(check);
            }
        }
    });
    bar.show(ui, |ui, _| {
        let button = IconButton::new(IconSpec::svg(IconId::new("eye"))).label(tr("Show or hide texture sets")).popup(PopupKind::Menu).show(ui);
        if let Some(mode) = Menu::new(tr("Visibility")).opened_by(&button.response, Trigger::Press).pick(ui, &visibility).picked {
            shown_mode = Some(mode);
        }

        // PLAN: production's glyph is number-circle-one, which the icon set lacks; the icon owner adds it and this takes its id
        let solo_button = ToggleButton::new(tr("Show only the selected texture set"), Bind::given(solo))
            .icon(IconSpec::svg(IconId::new("target")))
            .tooltip(TooltipSpec::new(tr("Show only the selected texture set")).disabled_text(tr("Only one texture set")))
            .icon_only()
            .enabled(can_solo)
            .show(ui);
        if solo_button.edit.events.committed().is_some() {
            run_solo = true;
        }
    });

    if let Some(mode) = shown_mode {
        app.run("textureSet.visibility", json!({ "mode": mode }));
    }
    if run_solo {
        app.run("textureSet.visibility", json!({ "mode": "solo" }));
    }
    if let Some(mode) = picked_mode {
        app.ui.texture_sets.descriptions = mode;
    }
    let check = match picked_check {
        Some("check") => Some(json!({"ts": "all", "enabled": true})),
        Some("uncheck") => Some(json!({"ts": "all", "enabled": false})),
        Some("invert") => Some(json!({"ts": "all", "invertEnabled": true})),
        _ => None,
    };
    if let Some(params) = check {
        app.run("bake.settings", params);
    }
}

/// The list itself: its columns, the selection, and one `ListRow` per line, its fields reporting into `actions`. The
/// Baking list takes Shift ranges of sets; the Painting list picks one row
fn rows_list(
    ui: &mut Ui,
    mode: SetListMode,
    lines: &Lines<'_>,
    view: &TextureSetView,
    selection: Selection<RowKey>,
    owner: (u64, u64),
    actions: &RefCell<Vec<Action>>,
) -> CollectionResponse<RowKey, RowEvent> {
    let rows = lines.rows;
    let mut columns = vec![ColumnSpec::toggle(EYE, Label::Empty, ToggleColumn::sweepable()).icon(IconId::new("eye"))];
    if mode == SetListMode::Baking {
        columns.push(ColumnSpec::toggle(INCLUDE, tr("Include in Bake"), ToggleColumn::sweepable()));
    }
    columns.push(ColumnSpec::new(NAME, Label::Empty, ColumnWidth::fill(1.0)));

    // A `Select` borrows its entries for as long as the row lives, so every line's entries are built before the rows
    let entries: Vec<Vec<Entry<u32>>> = lines
        .lines
        .iter()
        .map(|line| {
            let Some(row) = rows.get(line.set) else { return Vec::new() };
            match line.tile.and_then(|slot| Some((*row.tiles.get(slot)?, *row.tile_flags.get(slot)?))) {
                None => set_size_entries(mode, row),
                Some(((_, resolution), flags)) => tile_size_entries(mode, row, flags.overridden.then_some(resolution)),
            }
        })
        .collect();
    let shader = [Entry::new(0_u8, tr(INSTANCE_NAME))];

    let select_mode = match mode {
        SetListMode::Painting => SelectMode::Single,
        SetListMode::Baking => SelectMode::Multi,
    };
    let editing = view.editing;
    let focus_editor = view.focus_editor;

    let descriptions = view.descriptions;

    List::<RowKey>::new(tr("Texture sets"))
        .id_salt(("texture_set_list", owner))
        .select(select_mode)
        .selection(Bind::given(selection))
        // A Cmd/Ctrl click in the Baking list picks that set alone, as a plain click does: only Shift makes a range
        .command_click(mode == SetListMode::Baking)
        .tree(true)
        .header(false)
        .columns(columns)
        .rename(mode == SetListMode::Painting)
        .rename_column(NAME)
        .can_rename(|key: &RowKey| matches!(key, RowKey::Set(_)))
        .show_items(ui, lines, &mut |key, icx| {
            let Some((at, line)) = lines.line(key) else { return ListRow::spacer() };
            let Some(row) = rows.get(line.set) else { return ListRow::spacer() };
            let sizes: &[Entry<u32>] = entries.get(at).map(Vec::as_slice).unwrap_or_default();
            let ts = line.set;
            match line.tile.and_then(|slot| Some((*row.tiles.get(slot)?, *row.tile_flags.get(slot)?))) {
                None => {
                    let mut item = ListRow::new(row.name.clone())
                        .depth(0)
                        .cells(icx.cells())
                        .state(icx.row.clone())
                        .toggle(ToggleCell::eye(EYE, row.visible).name(tr("Show or hide the texture set")));
                    // Only a set with UV tiles is a group: its tiles fold under it
                    if !row.tiles.is_empty() {
                        item = item.group(!lines.folded.contains(&ts));
                    }
                    if mode == SetListMode::Baking {
                        item = item.toggle(ToggleCell::check(INCLUDE, ToggleState::of(row.include), tr("Include {row} in bake")));
                    } else {
                        let name = trf("Shader of {name}", &[("name", &row.name)]);
                        item = item.optional_field(Select::new(name, Bind::given(0_u8), &shader).look(SelectLook::Quiet), |_| {});
                    }
                    let size_name = trf("Size of {name}", &[("name", &row.name)]);
                    // Each size shows as wide as its face, as production's size menus did, so a row's longest entry
                    // ("Remove resolution override") never pushes the field over the row's checks
                    item = item.trailing_field(Select::new(size_name, Bind::given(row.width), sizes).look(SelectLook::Quiet), move |shown| {
                        if let Some(width) = shown.events.committed() {
                            actions.borrow_mut().push(Action::Resize(ts, *width));
                        }
                    });
                    if mode == SetListMode::Painting {
                        if editing == Some(ts) {
                            let name = trf("Description of {name}", &[("name", &row.name)]);
                            let mut field = TextField::new(name, Bind::given(row.description.clone()));
                            // The pick asked for the focus (L-146 #63): the field takes it in the first pass that shows it.
                            if focus_editor {
                                field = field.request_focus(FocusRequest::Take);
                            }
                            item = item.below(field, move |shown| {
                                if let Some(text) = shown.events.committed() {
                                    actions.borrow_mut().push(Action::Description(ts, text.clone()));
                                }
                                if shown.submitted || shown.escaped || shown.text_lost_focus || shown.events.ended().is_some() {
                                    actions.borrow_mut().push(Action::EndEditing);
                                }
                            });
                        } else if descriptions.shows(&row.description) {
                            let text = if row.description.trim().is_empty() {
                                Text::new(tr("No description")).shade(Shade::Faint)
                            } else {
                                Text::new(row.description.clone()).shade(Shade::Muted)
                            };
                            item = item.below(text.elide(Elide::End), |_| {});
                        }
                    }
                    if row.visible { item } else { item.ink(RowInk::Dimmed) }
                }
                Some(((udim, resolution), flags)) => {
                    let mut item = ListRow::new(tile_label(udim)).depth(1).cells(icx.cells()).state(icx.row.clone());
                    if mode == SetListMode::Baking {
                        item = item.toggle(ToggleCell::check(INCLUDE, ToggleState::of(flags.included), tr("Include {row} in bake")));
                    }
                    let name = trf("UV tile {tile} resolution", &[("tile", &udim)]);
                    // A following tile shows the set's size muted in Painting and an empty face in Baking, as each list always did
                    let select = if flags.overridden {
                        Select::new(name, Bind::given(resolution), sizes)
                    } else if mode == SetListMode::Baking {
                        Select::new(name, Bind::given(FOLLOWS_SET), sizes)
                    } else {
                        Select::new(name, Bind::given(FOLLOWS_SET), sizes).placeholder(size_text(mode, row.width, row.width))
                    }
                    .look(SelectLook::Quiet);
                    item.trailing_field(select, move |shown| {
                        if let Some(size) = shown.events.committed().filter(|size| **size != FOLLOWS_SET) {
                            actions.borrow_mut().push(Action::TileResolution(ts, udim, *size));
                        }
                    })
                }
            }
        })
}

/// Runs what the list reported: picks, eyes and checks, folds and renames
fn apply_events(app: &mut TextureCraftApp, mode: SetListMode, rows: &[SetRow], out: &CollectionResponse<RowKey, RowEvent>) {
    for event in &out.events {
        match event {
            CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } => {
                // A Shift pick reports its anchor first and its new end last; the sets between them are the range
                match (keys.first(), keys.last()) {
                    (Some(first), Some(last)) if mode == SetListMode::Baking && first.set() != last.set() => {
                        BakeSetSelection::select(app, first.set(), last.set());
                        app.ui.texture_sets.tile = None;
                    }
                    (_, Some(key)) => select(app, *key),
                    _ => {}
                }
            }
            CollectionEvent::Selection { change: SelectionChange::Toggle(key), .. } => select(app, *key),
            CollectionEvent::CommandClick { key, .. } => select(app, *key),
            // The project always has an active set: the list keeps it rather than showing none picked
            CollectionEvent::Selection { change: SelectionChange::Clear, .. } => {}
            CollectionEvent::Toggle(edit) => {
                let Some(cell) = edit.landed() else { continue };
                let Some(row) = rows.get(cell.key.set()) else { continue };
                match cell.key {
                    // The row snapshot is from before the pass, so an eye flips only when it differs from what it showed
                    RowKey::Set(ts) if cell.column == EYE && cell.on != row.visible => {
                        app.run("textureSet.visible", json!({"ts": ts}));
                    }
                    RowKey::Set(ts) if cell.column == INCLUDE && mode == SetListMode::Baking && cell.on != row.include => {
                        app.run("bake.settings", json!({"ts": ts, "enabled": cell.on}));
                    }
                    RowKey::Tile(ts, tile) if cell.column == INCLUDE && mode == SetListMode::Baking => {
                        let included =
                            row.tiles.iter().position(|(udim, _)| *udim == tile).and_then(|slot| row.tile_flags.get(slot)).map(|flags| flags.included);
                        if included.is_some_and(|included| included != cell.on) {
                            app.run("bake.tile.set", json!({"ts": ts, "tile": tile, "enabled": cell.on}));
                        }
                    }
                    _ => {}
                }
            }
            CollectionEvent::Open(change) => {
                if let RowKey::Set(ts) = change.key {
                    if change.open {
                        app.ui.texture_sets.folded.remove(&ts);
                    } else {
                        app.ui.texture_sets.folded.insert(ts);
                    }
                }
            }
            CollectionEvent::Rename(EditEvent::Commit { after, .. } | EditEvent::Set { after, .. }) => {
                if let RowKey::Set(ts) = after.key
                    && rows.get(ts).is_some_and(|row| after.name.trim() != row.name)
                {
                    app.run("textureSet.rename", json!({"ts": ts, "name": after.name}));
                }
            }
            _ => {}
        }
    }
}

/// Makes `key` the active set, and its tile the picked one for a tile row; a Baking range ends
fn select(app: &mut TextureCraftApp, key: RowKey) {
    app.ui.texture_sets.bake_selection = None;
    app.run("textureSet.select", json!({"ts": key.set()}));
    app.ui.texture_sets.tile = match key {
        RowKey::Set(_) => None,
        RowKey::Tile(set, udim) => Some((set, udim)),
    };
}

/// A size as the mode writes it: the Painting list writes a square size once, the Baking list always as width by height
fn size_text(mode: SetListMode, width: u32, height: u32) -> String {
    match mode {
        SetListMode::Painting if width == height => width.to_string(),
        _ => format!("{width}x{height}"),
    }
}

/// The name of a UV tile's row
fn tile_label(udim: u32) -> String {
    trf("UV tile {udim}", &[("udim", &udim)])
}

/// The sizes a set takes; a set that is not square shows its width by height on the closed face
fn set_size_entries(mode: SetListMode, row: &SetRow) -> Vec<Entry<u32>> {
    crate::texture_set_settings::resolutions()
        .into_iter()
        .map(|size| {
            let entry = Entry::new(size, size_text(mode, size, size));
            if size == row.width && row.height != row.width { entry.closed_label(size_text(mode, row.width, row.height)) } else { entry }
        })
        .collect()
}

/// The sizes a tile takes; an overridden tile (`overridden` holds its resolution) first offers to follow its set
/// again, and its closed face marks the override with `*`
fn tile_size_entries(mode: SetListMode, row: &SetRow, overridden: Option<u32>) -> Vec<Entry<u32>> {
    let mut entries = Vec::new();
    if overridden.is_some() {
        entries.push(Entry::new(row.width, tr("Remove resolution override")).stepped(false));
        entries.push(Entry::separator());
    }
    entries.extend(crate::texture_set_settings::resolutions().into_iter().map(|size| {
        let entry = Entry::new(size, size_text(mode, size, size));
        if overridden == Some(size) { entry.closed_label(format!("{}*", size_text(mode, size, size))) } else { entry }
    }));
    entries
}

#[cfg(test)]
mod tests {
    use egui::vec2;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable as _;
    use serde_json::json;
    use texturecraft_engine::core::project::{MAX_RESOLUTION, MIN_RESOLUTION};

    use crate::TextureCraftApp;

    fn harness(mesh: &str) -> Harness<'static, TextureCraftApp> {
        let mesh_ref = format!("builtin:{mesh}");
        let geometry = texturecraft_engine::geom::primitives::builtin(mesh).unwrap();
        let session = texturecraft_engine::Session::new_project("Texture set list", geometry, &mesh_ref, None, 128).unwrap();
        let mut harness = Harness::builder()
            // Tall enough that every row clears the panel under the list
            .with_size(vec2(1600.0, 2400.0))
            .with_context_setup(crate::framework::install_headless)
            .build_eframe(|context| TextureCraftApp::new(context, session));
        harness.run_steps(4);
        harness
    }

    #[test]
    fn a_width_change_cannot_distort_a_set_at_the_height_limit() {
        let mut harness = harness("material_ball");
        let app = harness.state_mut();

        for (width, height, picked_width) in [(256, 128, MIN_RESOLUTION), (128, 256, MAX_RESOLUTION)] {
            texturecraft_engine::execute(&mut app.session, "textureSet.resolution", &json!({"resolution": width, "height": height})).unwrap();

            app.start_resize(0, picked_width);

            assert!(app.resize.is_none(), "an unrepresentable height must not start a resize worker");
            assert_eq!(app.session.doc.project.texture_sets[0].size(), (width, height));
        }
    }

    #[test]
    fn a_description_held_in_the_editor_is_committed_to_its_own_set_when_another_row_is_picked() {
        let mut harness = harness("material_ball");
        let (first, second) = {
            let sets = &harness.state().session.doc.project.texture_sets;
            (sets[0].name.clone(), sets[1].name.clone())
        };
        // As the row menu's Edit Description opens it: the editor shows and takes the focus
        harness.state_mut().ui.texture_sets.editing = Some(1);
        harness.state_mut().ui.texture_sets.focus_editor = true;
        harness.run_steps(3);
        let editor = crate::i18n::trf("Description of {name}", &[("name", &second)]);
        harness.get_by_label(&editor).focus();
        harness.run_steps(2);
        harness.event(egui::Event::Text("held".into()));
        harness.run_steps(1);

        // The row itself: its cells carry the set's name too
        harness.get_by_role_and_label(egui::Role::TreeItem, &first).click();
        harness.run_steps(3);

        let sets = &harness.state().session.doc.project.texture_sets;
        assert!(sets[1].description.contains("held"), "the text held in {second}'s editor is committed to {second}");
        assert!(!sets[0].description.contains("held"));
    }

    #[test]
    fn a_rename_under_way_is_dropped_when_another_project_replaces_this_one() {
        let mut harness = harness("material_ball");
        let original = harness.state().session.doc.project.texture_sets[1].name.clone();
        harness.get_by_role_and_label(egui::Role::TreeItem, &original).focus();
        harness.run_steps(2);
        harness.key_press(egui::Key::F2);
        harness.run_steps(3);
        let renaming = harness.query_all_by(|node| node.role() == egui::Role::TextInput && node.value().as_deref() == Some(original.as_str())).next();
        assert!(renaming.is_some(), "F2 opened the row's rename field");
        harness.event(egui::Event::Text("z".into()));
        harness.run_steps(1);

        // Another project with the same texture sets takes this one's place mid-edit
        let geometry = texturecraft_engine::geom::primitives::builtin("material_ball").unwrap();
        harness.state_mut().session = texturecraft_engine::Session::new_project("Other", geometry, "builtin:material_ball", None, 128).unwrap();
        harness.run_steps(3);
        harness.key_press(egui::Key::Enter);
        harness.run_steps(3);

        assert_eq!(harness.state().session.doc.project.texture_sets[1].name, original, "the new project's set keeps its name");
    }
}
