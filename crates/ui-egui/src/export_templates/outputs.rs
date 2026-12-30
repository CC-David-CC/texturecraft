//! The selected template's output maps: the "Current preset" line, the Create buttons, the cards as a `List` with
//! Alt+arrow reorder, the count line, and the block that applies the cards' edits to the template.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use craft::behavior::{ColumnKey, ColumnWidth, EditEvent, IconId, keyed};
use craft::theme::variant::Tone;
use craft::ui::buttons::{Button, IconButton};
use craft::ui::contract::{
    Bind, BodyCx, CollectionEvent, ColumnSpec, DragScope, Entry, Inner, Props as _, ReorderKeys, ReorderRule, SelectMode, Show as _, ShowCollection as _,
    ShowContainer as _, Sizing, TooltipSpec, Trigger,
};
use craft::ui::display::{Elide, Icon, Shade, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::list::{List, ListRow};
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::notices::Notice;
use craft::ui::pickers::{Select, SelectLook};
use craft::ui::primitives::IconSpec;
use craft::ui::style::TypeRole;
use craft::ui::text::TextField;
use egui::Ui;
use texturecraft_engine::formats::export::FILE_TOKENS;
use texturecraft_engine::formats::{FileFormat, MapSpec};

use super::swatches::{self, StripCx};
use super::{CREATE, MAP_FILE_TYPES, MapAction, NEW_MAP_PREFIX, PendingDrop, REFERENCE_TOKENS, commit, new_map, planned_text, selected, unique_file};
use crate::TextureCraftApp;
use crate::export_window::{depth_label, depth_options, template_label};
use crate::i18n::{tr, trf};
use crate::project_form::NOT_AVAILABLE;

/// The card columns: file name, the "$" variables button, the channel swatches, file type over bit depth, then
/// duplicate over remove
const FILE: ColumnKey = ColumnKey::new("file");
const TOKENS: ColumnKey = ColumnKey::new("tokens");
const SWATCHES: ColumnKey = ColumnKey::new("swatches");
const TYPE: ColumnKey = ColumnKey::new("type");
const ACTIONS: ColumnKey = ColumnKey::new("actions");

/// A file type cell's picks in one pass: the format's extension and the bit depth
type FileTypePicks = (Option<String>, Option<(u8, bool)>);

/// What the cards did in one pass
#[derive(Default)]
struct CardEdits {
    /// Add, move, duplicate or remove an output map
    action: Option<MapAction>,
    /// A card changed its map in place
    changed: bool,
    /// The output map whose pictures a swatch's tip shows
    wanted: Option<usize>,
}

/// The Output templates tab's middle column, editable for a user template (its draft) and read-only for a built-in
/// one. The plan and pictures come from `app.export_previews`, which `previews::update` makes before the UI.
pub(super) fn show(app: &mut TextureCraftApp, ui: &mut Ui) {
    let _ = Stack::new().sizing(Sizing::Fill).show(ui, |ui, _| column(app, ui));
}

/// The column's parts, one under another
fn column(app: &mut TextureCraftApp, ui: &mut Ui) {
    let editable = app.ui.export.draft.is_some();
    let Some(mut preset) = app.ui.export.draft.clone().or_else(|| selected(app)) else {
        let _ = Text::new(tr("Select an output template")).shade(Shade::Muted).show(ui);
        return;
    };

    header(app, ui, editable);
    let mut action = create_buttons(ui, editable);

    let map_count = preset.maps.len();
    let mut split = app.ui.export.draft_split.clone();
    split.resize(map_count, false);
    // The cards' keys: an id per map that moves with it, so a reorder keeps each card's lead and open menu
    let mut ids = app.ui.export.draft_ids.clone();
    if ids.len() != map_count {
        ids = (0..map_count as u64).collect();
    }
    // Each pass takes the waiting drop and writes it back below, so a second pass of the frame sees what the first
    // left and applies only its own input; a drop for a map that is gone is dropped.
    let pending = if editable { app.ui.export.pending_drop.take().filter(|drop| drop.map < map_count) } else { None };
    let maps = std::mem::take(&mut preset.maps);
    let (cards, maps, mut split, mut pending) = cards(ui, app, maps, split, pending, &ids, editable);
    preset.maps = maps;
    if cards.action.is_some() {
        action = cards.action;
    }

    // The hovered output's pictures are made in the next frame's logic phase: ask for that frame while they are missing,
    // so a still pointer over an open tip gets them
    if let Some(index) = cards.wanted {
        if app.export_previews.waits_for(index) {
            ui.ctx().request_repaint();
        }
        app.export_previews.wanted = Some(index);
    }

    // Count only maps that have sources in the current set; an edit that cannot be saved says why there
    match &app.export_previews.plan {
        Ok(plan) => {
            let exported = plan.iter().flatten().count();
            let _ = Text::new(trf("{n} output maps will be exported", &[("n", &exported)])).show(ui);
        }
        Err(error) => {
            let _ = Notice::new(Tone::Bad, trf("Not saved: {error}", &[("error", error)])).show(ui);
        }
    }
    if !editable {
        return;
    }

    // Where each map came from in the saved template, moved along with the maps
    let mut origin = app.ui.export.draft_maps.clone();
    if origin.len() != map_count {
        origin = (0..map_count).map(Some).collect();
    }
    let acted = match action {
        Some(MapAction::Add(layout, split_rgb, file)) => {
            let file = unique_file(&preset.maps, &format!("{NEW_MAP_PREFIX}{file}"));
            preset.maps.push(new_map(layout, &file));
            origin.push(None);
            split.push(split_rgb);
            ids.push(next_id(&ids));
            true
        }
        Some(MapAction::Move { from, to }) if from < map_count && to < map_count && from != to => {
            let map = preset.maps.remove(from);
            preset.maps.insert(to, map);
            let map_origin = origin.remove(from);
            origin.insert(to, map_origin);
            let map_split = split.remove(from);
            split.insert(to, map_split);
            let map_id = ids.remove(from);
            ids.insert(to, map_id);
            true
        }
        Some(MapAction::Duplicate(index)) if index < map_count => {
            let copy = preset.maps.get(index).cloned();
            let copy_split = split.get(index).copied().unwrap_or(false);
            if let Some(copy) = copy {
                preset.maps.insert(index + 1, copy);
                origin.insert(index + 1, None);
                split.insert(index + 1, copy_split);
                ids.insert(index + 1, next_id(&ids));
            }
            true
        }
        Some(MapAction::Remove(index)) if index < map_count => {
            preset.maps.remove(index);
            origin.remove(index);
            split.remove(index);
            ids.remove(index);
            true
        }
        _ => false,
    };

    // Indices changed under a waiting drop: it is dropped
    if acted {
        pending = None;
    }

    app.ui.export.draft_split = split;
    app.ui.export.draft_ids = ids;
    app.ui.export.pending_drop = pending;

    if acted || cards.changed {
        commit(app, preset, origin);
    }
}

/// An id no card of `ids` has
fn next_id(ids: &[u64]) -> u64 {
    ids.iter().max().map_or(0, |max| max + 1)
}

/// "Current preset:" in the strong weight, the template's name, and a lock on a built-in one
fn header(app: &TextureCraftApp, ui: &mut Ui, editable: bool) {
    let name = template_label(&app.session, &app.ui.export.preset).to_owned();
    let _ = Row::new().show(ui, |ui, _| {
        let _ = Text::new(tr("Current preset:")).role(TypeRole::BodyStrong).show(ui);
        let _ = Text::new(name.clone()).show(ui);
        if !editable {
            let tip = TooltipSpec::new(tr("Built-in templates are read-only: duplicate one to edit it"));
            let _ = Icon::new(IconSpec::svg(IconId::new("lock"))).label(tr("Read-only template")).tooltip(tip).show(ui);
        }
    });
}

/// The "Output maps" title, then "Create:" and a button per layout; the pressed one's new map
fn create_buttons(ui: &mut Ui, editable: bool) -> Option<MapAction> {
    let mut action = None;
    let _ = Row::new().show(ui, |ui, _| {
        let _ = Text::new(tr("Output maps")).role(TypeRole::BodyStrong).show(ui);
        let _ = Text::new(tr("Create:")).show(ui);
        for (label, layout, split, file) in CREATE {
            if Button::new(tr(label)).enabled(editable).show(ui).clicked() {
                action = Some(MapAction::Add(layout, split, file));
            }
        }
    });
    action
}

/// The cards of `maps`, one row each, editable when `editable`. Returns what they did with the maps, their split flags
/// and the waiting drop, edited in place.
fn cards(
    ui: &mut Ui,
    app: &TextureCraftApp,
    maps: Vec<MapSpec>,
    split: Vec<bool>,
    pending: Option<PendingDrop>,
    ids: &[u64],
    editable: bool,
) -> (CardEdits, Vec<MapSpec>, Vec<bool>, Option<PendingDrop>) {
    let previews = &app.export_previews;
    let plan = previews.plan.as_ref().ok();
    let count = maps.len();
    let index_of: HashMap<u64, usize> = ids.iter().enumerate().map(|(at, id)| (*id, at)).collect();
    let items = keyed(ids, |key: &u64| *key);
    let format_entries: Vec<Entry<String>> = MAP_FILE_TYPES
        .iter()
        .map(|&extension| {
            let entry = Entry::new(extension.to_owned(), extension);
            if FileFormat::from_extension(extension).is_some() { entry } else { entry.disabled_reason(tr(NOT_AVAILABLE)) }
        })
        .collect();
    let columns = vec![
        ColumnSpec::new(FILE, tr("File name"), ColumnWidth::fill(1.0)),
        ColumnSpec::new(TOKENS, tr("Variables"), ColumnWidth::Content),
        ColumnSpec::new(SWATCHES, tr("Channels"), ColumnWidth::Content),
        ColumnSpec::new(TYPE, tr("File type"), ColumnWidth::Content),
        ColumnSpec::new(ACTIONS, tr("Actions"), ColumnWidth::Content),
    ];

    let maps = RefCell::new(maps);
    let split = RefCell::new(split);
    let pending = RefCell::new(pending);
    let action: RefCell<Option<MapAction>> = RefCell::new(None);
    let changed = Cell::new(false);
    let wanted = Cell::new(None);
    let (maps_ref, split_ref, pending_ref, action_ref, changed_ref, wanted_ref, entries, index_ref) =
        (&maps, &split, &pending, &action, &changed, &wanted, &format_entries, &index_of);

    let out = List::<u64>::new(tr("Output maps"))
        .select(SelectMode::Single)
        .natural_height(true)
        .drag_scope(DragScope::Grabbed)
        .reorder(ReorderRule::new().keys(ReorderKeys::AltArrows))
        .header(false)
        .columns(columns)
        .enabled(editable)
        .show_items(ui, &items, &mut move |key, icx| {
            let Some(&index) = index_ref.get(key) else { return ListRow::spacer() };
            let number = index + 1;
            let Some(file) = maps_ref.borrow().get(index).map(|map| map.file.clone()) else { return ListRow::spacer() };
            let planned = plan.and_then(|plan| plan.get(index)).and_then(Option::as_ref);

            // Each card's accessible name starts with its file name, as it shows
            let tip = format!("{}\n{}", tr("File name without extension; variables insert names"), planned_text(planned));
            let name_field = TextField::new(trf("File name of output {number}", &[("number", &number)]), Bind::given(file.clone()))
                .elide(Elide::Start)
                .tooltip(TooltipSpec::new(tip));
            let name_edit = move |shown: craft::ui::contract::EditResponse<String>| {
                // Every typed value reaches the draft, so the count line and a save never wait for Enter or blur
                let Some(typed) = shown.events.value() else { return };
                if let Some(map) = maps_ref.borrow_mut().get_mut(index)
                    && map.file != *typed
                {
                    map.file.clone_from(typed);
                    changed_ref.set(true);
                }
            };

            let tokens = |ui: &mut Ui, _: &mut BodyCx<'_>| {
                let button = Button::new("$").tooltip(TooltipSpec::new(tr("Insert a variable"))).show(ui);
                Menu::new(tr("Insert a variable")).opened_by(&button.response, Trigger::Press).show(ui, |ui, _| token_rows(ui)).inner.flatten()
            };
            let token_edit = move |shown: Inner<_, Option<&'static str>>| {
                let Some(Some(token)) = shown.inner else { return };
                if let Some(map) = maps_ref.borrow_mut().get_mut(index) {
                    map.file.push_str(token);
                    changed_ref.set(true);
                }
            };

            // The strip edits the map in place in whichever run of the cell it takes a menu row or a drop, measuring
            // runs included, so it reports the change from that run rather than through the cell's output
            let strip = move |ui: &mut Ui, _: &mut BodyCx<'_>| {
                let mut maps = maps_ref.borrow_mut();
                let mut split = split_ref.borrow_mut();
                let (Some(map), Some(row_split)) = (maps.get_mut(index), split.get_mut(index)) else { return };
                let edit = swatches::strip(ui, StripCx { planned }, map, row_split, &mut pending_ref.borrow_mut(), previews, index);
                if edit.changed {
                    changed_ref.set(true);
                }
                if edit.wanted_preview {
                    wanted_ref.set(Some(index));
                }
            };
            let strip_edit = |_: Inner<_, ()>| {};

            let file_type = move |ui: &mut Ui, _: &mut BodyCx<'_>| {
                let Some((format, depth)) = maps_ref.borrow().get(index).map(|map| (map.format, map.bit_depth)) else { return (None, None) };
                let picked_format =
                    Select::new(trf("File type of output {number}", &[("number", &number)]), Bind::given(format.extension().to_owned()), entries)
                        .look(SelectLook::Quiet)
                        .show(ui)
                        .events
                        .committed()
                        .cloned();
                let depths = depth_entries(format);
                let picked_depth = Select::new(trf("Bit depth of output {number}", &[("number", &number)]), Bind::given((depth, false)), &depths)
                    .look(SelectLook::Quiet)
                    .show(ui)
                    .events
                    .committed()
                    .copied();
                (picked_format, picked_depth)
            };
            let file_type_edit = move |shown: Inner<_, FileTypePicks>| {
                let Some((format, depth)) = shown.inner else { return };
                let mut maps = maps_ref.borrow_mut();
                let Some(map) = maps.get_mut(index) else { return };

                // A new format starts at its default bit depth, as in the reference
                if let Some(format) = format.as_deref().and_then(FileFormat::from_extension) {
                    if map.format != format {
                        map.bit_depth = format.default_depth();
                        map.format = format;
                        changed_ref.set(true);
                    }
                } else if let Some((depth, false)) = depth
                    && map.bit_depth != depth
                {
                    map.bit_depth = depth;
                    changed_ref.set(true);
                }
            };

            let buttons = move |ui: &mut Ui, _: &mut BodyCx<'_>| {
                let duplicate =
                    IconButton::new(IconSpec::svg(IconId::new("copy"))).label(trf("Duplicate output {number}", &[("number", &number)])).show(ui).clicked();
                let remove =
                    IconButton::new(IconSpec::svg(IconId::new("close"))).label(trf("Remove output {number}", &[("number", &number)])).show(ui).clicked();
                if remove { Some(MapAction::Remove(index)) } else { duplicate.then_some(MapAction::Duplicate(index)) }
            };
            let buttons_edit = move |shown: Inner<_, Option<MapAction>>| {
                if let Some(Some(picked)) = shown.inner {
                    *action_ref.borrow_mut() = Some(picked);
                }
            };

            ListRow::new(file)
                .cells(icx.cells())
                // PLAN: assumed `ListRow::grip(self) -> Self` (fw-list-rows, ruling L-146 #26): the six-dot handle that drags the row and opens its context menu
                .grip()
                .cell_field(FILE, name_field, name_edit)
                .cell_body(TOKENS, Row::new(), tokens, token_edit)
                .cell_body(SWATCHES, Row::new(), strip, strip_edit)
                .cell_body(TYPE, Stack::new(), file_type, file_type_edit)
                .cell_body(ACTIONS, Stack::new(), buttons, buttons_edit)
        });

    // A drag or Alt+arrow moves a card: `to` counts once the moved card is taken out, as the apply block moves
    for event in &out.events {
        if let CollectionEvent::Reorder(EditEvent::Set { after, .. } | EditEvent::Commit { after, .. }) = event
            && let Some(&from) = index_of.get(&after.key)
        {
            *action.borrow_mut() = Some(MapAction::Move { from, to: after.to });
        }
    }

    // The card's menu: Move up and Move down, as long as the list reports the card's request
    if let Some(request) = &out.menu
        && let Some(&index) = index_of.get(&request.key)
    {
        let moved = Menu::context(tr("Output map"), &out.response)
            .show(ui, |ui, _| {
                let up = MenuItem::new(tr("Move up")).enabled(editable && index > 0).show(ui).ran;
                let down = MenuItem::new(tr("Move down")).enabled(editable && index + 1 < count).show(ui).ran;
                if up { index.checked_sub(1) } else { down.then_some(index + 1) }
            })
            .inner
            .flatten();
        if let Some(to) = moved {
            *action.borrow_mut() = Some(MapAction::Move { from: index, to });
        }
    }

    let edits = CardEdits { action: action.into_inner(), changed: changed.get(), wanted: wanted.get() };
    (edits, maps.into_inner(), split.into_inner(), pending.into_inner())
}

/// The "$" menu's rows: the file name variables in the reference's order (ones TextureCraft does not have are disabled),
/// then TextureCraft's other variables. The picked one.
fn token_rows(ui: &mut Ui) -> Option<&'static str> {
    let mut picked = None;
    for token in REFERENCE_TOKENS {
        let ours = FILE_TOKENS.iter().any(|(have, _)| *have == token);
        let row = if ours { MenuItem::new(token) } else { MenuItem::new(token).disabled_reason(tr(NOT_AVAILABLE)) };
        if row.show(ui).ran {
            picked = Some(token);
        }
    }
    for &(token, _) in FILE_TOKENS.iter().filter(|(token, _)| !REFERENCE_TOKENS.contains(token)) {
        if MenuItem::new(token).show(ui).ran {
            picked = Some(token);
        }
    }
    picked
}

/// The bit depths `format` writes; templates do not keep dithering, so its entries say so and cannot be picked
fn depth_entries(format: FileFormat) -> Vec<Entry<(u8, bool)>> {
    let entry = |(depth, dithering): (u8, bool)| {
        let shown = Entry::new((depth, dithering), depth_label(Some(format), depth, dithering));
        if dithering { shown.disabled_reason(tr(NOT_AVAILABLE)) } else { shown }
    };
    depth_options(format).into_iter().map(entry).collect()
}
