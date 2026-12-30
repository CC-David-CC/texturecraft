use std::ops::RangeInclusive;

use craft::behavior::{EditEvent, IconId, Mixed, Selection, SelectionChange, keyed};
use craft::theme::variant::Tone;
use craft::ui::buttons::{Button, IconButton, ToggleButton};
use craft::ui::choice::Checkbox;
use craft::ui::contract::overlay::Trigger;
use craft::ui::contract::{Bind, CollectionEvent, ColumnSpec, Entry, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _, ToggleColumn};
use craft::ui::layout_components::Row;
use craft::ui::list::{CellStatus, List, ListRow, RowEvent, ThumbSize, ToggleCell, ToggleState, TrailingFace, TrailingPart};
use craft::ui::menu::Menu;
use craft::ui::popover::Popover;
use craft::ui::primitives::{ContentPainterCx, IconSpec};
use craft::ui::text::TextField;
use egui::{Rect, Stroke, Ui};
use serde_json::{Value, json};
use texturecraft_engine::ViewMode;
use texturecraft_engine::core::{BakeSettings, BakeSyncGroup, BakedMap};

use super::bake_map_checks::BakeMapChecks;
use super::set_picker;
use super::set_picker_purpose::SetPickerPurpose;
use crate::TextureCraftApp;
use crate::docking::Panel;
use crate::i18n::{bake_change_reason, baked_map_label, tr, trf};

/// The map rows' one toggle column: whether the map is included in the bake.
const INCLUDE: craft::behavior::ColumnKey = craft::behavior::ColumnKey::new("include");

/// The trailing parts of a map row.
const SYNC: TrailingPart = TrailingPart::new(0);
const AUTO: TrailingPart = TrailingPart::new(1);
const BAKE: TrailingPart = TrailingPart::new(2);
const SHOW: TrailingPart = TrailingPart::new(3);

/// The trailing part of a preset row.
const DELETE: TrailingPart = TrailingPart::new(0);

/// What a menu entry of the bakers does.
#[derive(Clone, Debug, PartialEq, Eq)]
enum MapAction {
    CheckAll,
    UncheckAll,
    Invert,
    /// Copies `what` of `map` (or of every map) to other texture sets: the set picker when `more`, else all sets.
    Copy {
        what: &'static str,
        map: Option<BakedMap>,
        more: bool,
    },
    Sync(BakeSyncGroup),
}

/// The Common Settings button (with the sync toggle when there are several texture sets), Check All with the list menu, and one row per map.
/// The checks show and edit `checks`, over the Shift range `range` when there is one. Returns the merge flag of each
/// edit step of the pass, in order, which `edit_settings` sends as one `bake.settings` each.
pub(super) fn show(
    app: &mut TextureCraftApp,
    ui: &mut Ui,
    settings: &BakeSettings,
    checks: &mut BakeMapChecks,
    range: Option<&RangeInclusive<usize>>,
) -> Vec<bool> {
    let mut steps = Vec::new();
    let several_sets = app.session.doc.project.texture_sets.len() > 1;
    header(app, ui, settings, several_sets, range);
    let mut actions = Vec::new();
    check_all_row(ui, checks, several_sets, &mut steps, &mut actions);
    map_list(app, ui, settings, checks, several_sets, &mut steps, &mut actions);
    for action in actions {
        apply_action(app, &ui.ctx().clone(), checks, action, &mut steps, range);
    }
    steps
}

/// An icon of the framework's icon set.
fn glyph(name: &'static str) -> IconSpec<'static> {
    IconId::new(name).into()
}

/// The header row: Common Settings, the common sync toggle, the presets.
fn header(app: &mut TextureCraftApp, ui: &mut Ui, settings: &BakeSettings, several_sets: bool, range: Option<&RangeInclusive<usize>>) {
    let shares = settings.sync.shares(BakeSyncGroup::Common);
    Row::new().show(ui, |ui, _| {
        if Button::new(tr("Common Settings")).icon(IconId::new("gear")).show(ui).clicks > 0 {
            app.ui.dock.focus(Panel::CommonSettings);
        }
        if several_sets {
            let sync = ToggleButton::new(tr("Synchronize Common Settings"), Bind::given(shares))
                .icon(IconId::new("link_break"))
                .on_icon(IconId::new("link"))
                .icon_only()
                .show(ui);
            if sync.clicks > 0 {
                set_picker::open(app, &ui.ctx().clone(), SetPickerPurpose::Sync(BakeSyncGroup::Common));
            }
        }
        let opener = IconButton::new(IconId::new("sliders_horizontal")).label(tr("Presets")).show(ui);
        if opener.clicks > 0 {
            app.ui.bake_presets_open = !app.ui.bake_presets_open;
        }
        presets(app, ui, settings, &opener, range);
    });
}

/// The presets popover: save the active set's settings under a name, load a saved one into the selected sets (the
/// Shift range, else the active set) or delete it, copy to all sets.
fn presets(app: &mut TextureCraftApp, ui: &mut Ui, settings: &BakeSettings, opener: &egui::Response, range: Option<&RangeInclusive<usize>>) {
    let mut save = false;
    let mut load: Option<usize> = None;
    let mut delete: Option<usize> = None;
    let mut apply_all = false;
    let load_hint = if range.is_some() { tr("Load this preset into the selected texture sets") } else { tr("Load this preset into the active texture set") };
    let presets = &app.ui.bake_presets;
    let name = &mut app.ui.bake_preset_name;
    Popover::new(tr("Mesh Map Bakers Presets"), Bind::bound(&mut app.ui.bake_presets_open)).opened_by(opener).show(ui, |ui, _| {
        let can_save = !name.trim().is_empty();
        Row::new().show(ui, |ui, _| {
            let field = TextField::new(tr("Preset name"), Bind::bound(&mut *name)).placeholder(tr("Preset name")).submits().show(ui);
            let button = Button::new(tr("Save Preset")).enabled(can_save).show(ui);
            save = can_save && (button.clicks > 0 || field.submitted);
        });

        let indexes: Vec<usize> = (0..presets.len()).collect();
        let source = keyed(&indexes, |index| *index);
        // Inline rows between the name field and Apply to All: the popover's body scrolls them all
        // Only a primary click loads a preset, as in production
        let out = List::<usize>::new(tr("Saved presets"))
            .select(SelectMode::Single)
            .primary_picks(true)
            .empty(tr("No saved presets"))
            .natural_height(true)
            .show_items(ui, &source, &mut |index, _| {
                let preset = &presets[*index];
                ListRow::new(preset.name.clone()).tooltip(load_hint).trailing_part(
                    DELETE,
                    TrailingFace::Icon(glyph("trash")),
                    trf("Delete preset {name}", &[("name", &preset.name)]),
                )
            });
        for event in out.events {
            match event {
                CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } => load = keys.last().copied().or(load),
                CollectionEvent::Picked { key, .. } | CollectionEvent::Activate(key) => load = Some(key),
                CollectionEvent::Item(key, RowEvent::Trailing { part, .. }) if part == DELETE => delete = Some(key),
                _ => {}
            }
        }

        apply_all = Button::new(tr("Apply to All Texture Sets"))
            .tooltip(tr("Copy the active texture set's bake settings to every texture set. Each keeps its Include in Bake choice."))
            .show(ui)
            .clicks
            > 0;
    });

    if save {
        let name = app.ui.bake_preset_name.clone();
        if app.ui.save_bake_preset(&name, settings) {
            app.ui.bake_preset_name.clear();
            app.ui.bake_presets_open = false;
        }
    }
    if let Some(preset) = delete.and_then(|index| app.ui.bake_presets.get(index)).map(|preset| preset.name.clone()) {
        app.ui.delete_bake_preset(&preset);
    }
    if let Some(preset) = load.and_then(|index| app.ui.bake_presets.get(index)).map(|preset| preset.settings.clone()) {
        // A range takes the preset as it is; each set keeps its inclusion and sync
        super::run_settings(app, range, None, crate::bake_presets::apply_params(json!(app.session.ts()), &preset));
        app.ui.bake_presets_open = false;
    }
    if apply_all {
        app.run("bake.copy", json!({ "what": "settings", "ts": "all" }));
        app.ui.bake_presets_open = false;
    }
}

/// Check All (mixed while only some maps are checked, or a map is checked in only some selected sets; a click checks
/// them all, or unchecks them when all are) with the ≡ menu beside it
fn check_all_row(ui: &mut Ui, checks: &mut BakeMapChecks, several_sets: bool, steps: &mut Vec<bool>, actions: &mut Vec<MapAction>) {
    let all = |on| BakedMap::ALL.into_iter().all(|map| checks.state(map) == Some(on));
    let shown = if all(true) {
        Mixed::Same(true)
    } else if all(false) {
        Mixed::Same(false)
    } else {
        Mixed::Mixed
    };
    Row::new().show(ui, |ui, _| {
        let check = Checkbox::new(Bind::given(shown)).label(tr("Check All")).show(ui);
        let events: Vec<EditEvent<bool>> = check.events.iter().cloned().collect();
        // PLAN: assumed `crate::edit_merge::merged` (ct.A1, controls-w9)
        for (all, merge) in crate::edit_merge::merged(ui.ctx(), &events) {
            checks.set_all(all);
            steps.push(merge);
        }

        let button = IconButton::new(IconId::new("list")).label(tr("Mesh Map Bakers Menu")).show(ui);
        let entries = list_entries(several_sets);
        actions.extend(Menu::new(tr("Mesh Map Bakers Menu")).opened_by(&button, Trigger::Press).pick(ui, &entries).picked);
    });
}

/// The ≡ menu's entries: check states, and copying them or every setting to other texture sets
fn list_entries(several_sets: bool) -> Vec<Entry<MapAction>> {
    let copy = |what, more, label: &str| Entry::new(MapAction::Copy { what, map: None, more }, label.to_owned()).enabled(several_sets);
    vec![
        Entry::new(MapAction::CheckAll, tr("Check All Mesh Maps")),
        Entry::new(MapAction::UncheckAll, tr("Uncheck All Mesh Maps")),
        Entry::new(MapAction::Invert, tr("Invert Checked Mesh Maps")),
        copy("checked", true, tr("Apply Checked to More Texture Sets...")),
        copy("checked", false, tr("Apply Checked to All Texture Sets")),
        Entry::separator(),
        copy("settings", true, tr("Sync All Settings to More Texture Sets...")),
        copy("settings", false, tr("Sync All Settings to All Texture Sets")),
    ]
}

/// A map row's context menu entries: copying its check or its settings to other texture sets, and syncing them
fn map_entries(map: BakedMap, several_sets: bool) -> Vec<Entry<MapAction>> {
    let name = tr(baked_map_label(map));
    let copy = |what, more, label: &str| Entry::new(MapAction::Copy { what, map: Some(map), more }, trf(label, &[("map", &name)])).enabled(several_sets);
    vec![
        copy("check", true, "Check {map} for More Texture Sets..."),
        copy("check", false, "Check {map} for All Texture Sets"),
        Entry::separator(),
        copy("settings", true, "Apply {map} Settings to More Texture Sets..."),
        copy("settings", false, "Apply {map} Settings to All Texture Sets"),
        Entry::separator(),
        Entry::new(MapAction::Sync(BakeSyncGroup::Map(map)), tr("Sync Settings...")).enabled(several_sets),
    ]
}

/// Runs what a picked menu entry does
fn apply_action(
    app: &mut TextureCraftApp,
    ctx: &egui::Context,
    checks: &mut BakeMapChecks,
    action: MapAction,
    steps: &mut Vec<bool>,
    range: Option<&RangeInclusive<usize>>,
) {
    match action {
        MapAction::CheckAll => {
            checks.set_all(true);
            steps.push(false);
        }
        MapAction::UncheckAll => {
            checks.set_all(false);
            steps.push(false);
        }
        // Each selected set flips its own checks, so mixed checks stay mixed
        MapAction::Invert => {
            super::run_settings(app, range, None, json!({ "invertMaps": true }));
        }
        MapAction::Copy { what, map, more: true } => set_picker::open(app, ctx, SetPickerPurpose::Copy { what, map }),
        MapAction::Copy { what, map, more: false } => {
            let from = app.session.ts();
            app.run("bake.copy", json!({ "what": what, "map": map.map(BakedMap::id), "from": from, "ts": "all" }));
        }
        MapAction::Sync(group) => set_picker::open(app, ctx, SetPickerPurpose::Sync(group)),
    }
}

/// One row per map: the toggle includes it in the bake, a click selects it, the hover parts sync, auto-rebake, bake and show it
fn map_list(
    app: &mut TextureCraftApp,
    ui: &mut Ui,
    settings: &BakeSettings,
    checks: &mut BakeMapChecks,
    several_sets: bool,
    steps: &mut Vec<bool>,
    actions: &mut Vec<MapAction>,
) {
    let texture_set = app.session.ts();
    let selected = super::selected_map(app.ui.selected_baked_map, settings);
    let out_of_date = app.session.out_of_date_maps(texture_set);
    let auto_rebake = auto_rebake_map(app, texture_set);
    let baking = app.bake_progress().is_some();
    let viewed = app.session.view;
    let maps = BakedMap::ALL;
    let columns = vec![ColumnSpec::toggle(INCLUDE, tr("Include"), ToggleColumn::sweepable())];

    let out = {
        let session = &app.session;
        let thumbnails = &app.bake_map_thumbnails;
        let shown = &*checks;
        // The include column flips from what the source says is on; a mixed check turns on
        let source = keyed(&maps[..], |map| *map).with_toggled(move |map, _| shown.state(*map) == Some(true));
        // One row per map, a short fixed list: it scrolls with the header and Check All above it
        List::<BakedMap>::new(tr("Mesh Map Bakers"))
            .columns(columns)
            .select(SelectMode::Single)
            .selection(Bind::given(Selection::single(selected)))
            .natural_height(true)
            .show_items(ui, &source, &mut |map, icx| {
                let map = *map;
                let name = tr(baked_map_label(map));
                let mut row = ListRow::new(name)
                    .cells(icx.cells())
                    .toggle(
                        ToggleCell::check(INCLUDE, shown.state(map).map_or(ToggleState::Mixed, ToggleState::of), trf("Include {map}", &[("map", &name)]))
                            .tooltip(tr("Include in Bake")),
                    )
                    .thumb(ThumbSize::Small, move |cx, rect| {
                        if !thumbnails.paint(cx, rect, session, texture_set, map) {
                            paint_unbaked(cx, rect);
                        }
                    });
                if let Some(changes) = out_of_date.get(&map).filter(|changes| !changes.is_empty()) {
                    let reasons = changes.iter().map(|change| tr(bake_change_reason(*change))).collect::<Vec<_>>().join("\n");
                    row = row.thumb_status(CellStatus::new(Tone::Warn, trf("Out of date: {map}", &[("map", &name)])).tip(reasons));
                }

                // Parts lay out in reading order, so the end edge's sync part comes last
                let shown = viewed == ViewMode::MeshMap(map);
                row = row
                    .trailing_part_revealed(SHOW, TrailingFace::toggle(glyph("eye"), shown), trf("Show {map} in the Viewport", &[("map", &name)]))
                    .trailing_part_revealed(BAKE, TrailingFace::Icon(glyph("lightning")), trf("Bake {map} Only", &[("map", &name)]))
                    .part_enabled(BAKE, !baking)
                    .trailing_part_revealed(
                        AUTO,
                        TrailingFace::toggle(glyph("arrows_clockwise"), auto_rebake == Some(map)),
                        trf("Auto-rebake {map}", &[("map", &name)]),
                    );
                if several_sets {
                    let shared = settings.sync.shares(BakeSyncGroup::Map(map));
                    row = row.trailing_part_revealed(
                        SYNC,
                        TrailingFace::toggle_icons(glyph("link_break"), glyph("link"), shared),
                        trf("Synchronize {map} Settings", &[("map", &name)]),
                    );
                }
                row
            })
    };

    let mut toggles = Vec::new();
    for event in out.events {
        match event {
            CollectionEvent::Toggle(edit) => toggles.push(edit),
            CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } => {
                if let Some(map) = keys.last() {
                    select_map(app, *map);
                }
            }
            CollectionEvent::Picked { key, .. } => select_map(app, key),
            CollectionEvent::Item(map, RowEvent::Trailing { part, .. }) => {
                if part == SYNC {
                    set_picker::open(app, &ui.ctx().clone(), SetPickerPurpose::Sync(BakeSyncGroup::Map(map)));
                } else if part == AUTO {
                    let selection = if auto_rebake == Some(map) { Value::Null } else { json!(map.id()) };
                    app.run("bake.autoRebake", json!({ "ts": texture_set, "map": selection }));
                } else if part == BAKE {
                    app.start_bake_of(vec![texture_set], Some(map));
                } else if part == SHOW {
                    let mode = if viewed == ViewMode::MeshMap(map) { "material".to_owned() } else { format!("map:{}", map.id()) };
                    app.run("viewport.view", json!({ "mode": mode }));
                }
            }
            _ => {}
        }
    }
    // PLAN: assumed `crate::edit_merge::merged` (ct.A1, controls-w9)
    for (edit, merge) in crate::edit_merge::merged(ui.ctx(), &toggles) {
        checks.set(edit.key, edit.on);
        steps.push(merge);
    }

    if let Some(request) = out.menu {
        let entries = map_entries(request.key, several_sets);
        actions.extend(Menu::context(tr("Map actions"), &out.response).pick(ui, &entries).picked);
    }
}

/// Makes `map` the one Mesh Map Settings shows
fn select_map(app: &mut TextureCraftApp, map: BakedMap) {
    app.ui.selected_baked_map = Some(map);
    app.ui.dock.focus(Panel::MeshMapSettings);
}

/// The map texture set `texture_set` rebakes on its own, if any
fn auto_rebake_map(app: &TextureCraftApp, texture_set: usize) -> Option<BakedMap> {
    app.session.doc.project.texture_sets.get(texture_set).and_then(|set| set.auto_rebake)
}

/// A map not baked yet: an empty square crossed by a diagonal
fn paint_unbaked(cx: &ContentPainterCx<'_>, rect: Rect) {
    let stroke = Stroke::new(1.0, cx.ink());
    cx.painter.line_segment([rect.left_bottom(), rect.right_top()], stroke);
    cx.painter.rect_stroke(rect, 0.0, stroke, egui::StrokeKind::Inside);
}
