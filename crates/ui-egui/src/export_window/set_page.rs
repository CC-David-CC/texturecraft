//! A texture set's page of Export textures: the four settings it can take from the global page or override, each
//! behind its pencil, then its output maps, each with a tick, a file type and a size of its own.

use std::cell::RefCell;
use std::collections::BTreeMap;

use craft::behavior::{ColumnKey, ColumnWidth, IconId, keyed};
use craft::ui::buttons::ToggleButton;
use craft::ui::contract::{Bind, CollectionEvent, ColumnSpec, Entry, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _, ToggleColumn};
use craft::ui::display::{Divider, Text};
use craft::ui::form::{Field, FieldGroup};
use craft::ui::layout_components::Row;
use craft::ui::list::{List, ListRow, RowInk, ToggleCell, ToggleState};
use craft::ui::menu::MenuItem;
use craft::ui::pickers::Select;
use craft::ui::primitives::{IconSpec, Wrap};
use craft::ui::sections::{HeaderAction, Section};
use egui::Ui;
use texturecraft_engine::formats::FileFormat;

use crate::TextureCraftApp;
use crate::i18n::{tr, trf};
use crate::state::{FileType, MapExport, SetExport};

use super::choices::{NOT_PER_SET, SizeScope, depth_label, file_type_field, file_type_name, padding_field, padding_label, size_entries, template_select};
use super::inherited_settings::InheritedSettings;
use super::map_row::MapRow;

/// The output maps' tick: whether the map is written
const TICK: ColumnKey = ColumnKey::new("tick");
/// The file name pattern, cut at its start where it is too long, since its end names the map
const PATTERN: ColumnKey = ColumnKey::new("pattern");
/// The pencil that gives the map a file type of its own
const PENCIL: ColumnKey = ColumnKey::new("pencil");
/// The file type the map is written as
const TYPE: ColumnKey = ColumnKey::new("type");
/// The bit depth the map is written with
const BITS: ColumnKey = ColumnKey::new("bits");
/// The map's own size, or the export size
const SIZE: ColumnKey = ColumnKey::new("size");

/// The value of a map's size list that keeps the export size: `size_entries` lists it first
const EXPORT_SIZE: u32 = 0;

/// A pick in the Output maps menu; each applies to every map
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MapsMenu {
    Check,
    Uncheck,
    Invert,
    Override,
    ClearOverrides,
}

/// What a control of an output map row asked for in the pass it was shown, applied once the list is drawn
#[derive(Clone, Debug, PartialEq)]
enum MapEdit {
    /// The tick of the map was set
    Enabled(usize, bool),
    /// The map's own file type was set, or cleared to write the inherited one
    FileType(usize, Option<FileType>),
    /// The map's own size was set, or cleared to write the export size
    Size(usize, Option<u32>),
}

/// Shows texture set `ts`'s page: General Export Parameters with an override pencil before each setting, then the
/// set's output maps. The page edits a copy of the set's overrides and stores it once both sections are drawn,
/// dropping it when it leaves the set as the global settings say.
pub(super) fn show(app: &mut TextureCraftApp, ui: &mut Ui, ts: usize) {
    let Some(set) = app.session.doc.project.texture_sets.get(ts) else { return };
    let native = set.block_size();
    let mut from = InheritedSettings::for_texture_set(app, native.0);

    let global = &app.ui.export;
    let inherited = [
        super::template_label(&app.session, &from.preset).to_string(),
        if global.format.is_empty() { tr("Based on output template").to_string() } else { file_type_text(&from.file_type) },
        super::set_size_label(super::scaled_block_size(from.size, native), native),
        tr(padding_label(&global.padding)).to_string(),
    ];
    let labels = [tr("Output template"), tr("File type"), tr("Size"), tr("Padding")];
    let set_sizes = size_entries(SizeScope::Set { native });

    let mut overrides = app.ui.export.sets.get(&ts).cloned().unwrap_or_default();
    let mut toggled = None;
    let mut all = None;
    Section::fixed(tr("General Export Parameters"))
        .actions([HeaderAction::Menu])
        .menu(|ui, _| {
            if MenuItem::new(tr("Override every item")).show(ui).ran {
                all = Some(true);
            }
            if MenuItem::new(tr("Clear all overrides")).show(ui).ran {
                all = Some(false);
            }
        })
        .show(ui, |ui, _| {
            FieldGroup::new(tr("Texture set overrides")).show(ui, |ui, _| {
                for (row, label) in labels.into_iter().enumerate() {
                    let on = [overrides.preset.is_some(), overrides.file_type.is_some(), overrides.size.is_some(), overrides.padding.is_some()][row];
                    Field::new(label).show(ui, |ui, _| {
                        Row::new().show(ui, |ui, _| {
                            let name = trf("Enable override for {setting}", &[("setting", &label)]);
                            let pencil = ToggleButton::new(name, Bind::given(on)).icon(IconSpec::svg(IconId::new("pencil"))).icon_only().show(ui);
                            if pencil.edit.events.committed().is_some() {
                                toggled = Some(row);
                            }
                            if on {
                                override_editor(app, ui, row, label, &mut overrides, &set_sizes);
                            } else {
                                Text::new(inherited[row].clone()).show(ui);
                            }
                        });
                    });
                }
            });
        });

    let rows = map_rows(app, ts);
    let template = set_template(app, ts);
    if overrides.maps_template != template {
        overrides.maps.clear();
        overrides.maps_template = template;
    }
    let map_sizes = size_entries(SizeScope::Map { native });
    let edits = RefCell::new(Vec::new());
    let mut menu = None;
    Section::fixed(tr("Output maps"))
        .actions([HeaderAction::Menu])
        .menu(|ui, _| {
            for (pick, label) in [(MapsMenu::Check, tr("Check all")), (MapsMenu::Uncheck, tr("Uncheck all")), (MapsMenu::Invert, tr("Invert all"))] {
                if MenuItem::new(label).show(ui).ran {
                    menu = Some(pick);
                }
            }
            Divider::horizontal().show(ui);
            for (pick, label) in [(MapsMenu::Override, tr("Override every item")), (MapsMenu::ClearOverrides, tr("Clear all overrides"))] {
                if MenuItem::new(label).show(ui).ran {
                    menu = Some(pick);
                }
            }
        })
        .show(ui, |ui, _| output_maps(ui, ts, &rows, &overrides.maps, &map_sizes, &edits));

    for edit in edits.into_inner() {
        match edit {
            MapEdit::Enabled(map, on) => overrides.maps.entry(map).or_default().enabled = on,
            MapEdit::FileType(map, file_type) => overrides.maps.entry(map).or_default().file_type = file_type,
            MapEdit::Size(map, size) => overrides.maps.entry(map).or_default().size = size,
        }
    }
    if let Some(menu) = menu {
        for row in &rows {
            let map_export = overrides.maps.entry(row.map).or_default();
            match menu {
                MapsMenu::Check => map_export.enabled = true,
                MapsMenu::Uncheck => map_export.enabled = false,
                MapsMenu::Invert => map_export.enabled = !map_export.enabled,
                MapsMenu::Override if map_export.file_type.is_none() => map_export.file_type = Some(row.inherited.clone()),
                MapsMenu::Override => {}
                MapsMenu::ClearOverrides => (map_export.file_type, map_export.size) = (None, None),
            }
        }
    }
    overrides.maps.retain(|_, map_export| *map_export != MapExport::default());

    if toggled.is_some() || all.is_some() {
        // A new file-type override inherits the effective formats of the current template
        if (toggled == Some(1) || all == Some(true)) && overrides.file_type.is_none() && app.ui.export.format.is_empty() {
            from.file_type = template_file_type(app, ts);
        }

        if let Some(row) = toggled {
            toggle(&mut overrides, row, &from);
        }
        match all {
            Some(true) => {
                for row in 0..4 {
                    let on = [overrides.preset.is_some(), overrides.file_type.is_some(), overrides.size.is_some(), overrides.padding.is_some()];
                    if !on.get(row).copied().unwrap_or(true) {
                        toggle(&mut overrides, row, &from);
                    }
                }
            }
            Some(false) => {
                overrides.preset = None;
                overrides.file_type = None;
                overrides.size = None;
                overrides.padding = None;
            }
            None => {}
        }
    }

    if overrides.is_default() {
        app.ui.export.sets.remove(&ts);
    } else if app.ui.export.sets.get(&ts) != Some(&overrides) {
        app.ui.export.sets.insert(ts, overrides);
    }
}

/// The editor of the overridden setting `row` (Output template, File type, Size, Padding), writing into `overrides`
fn override_editor(app: &TextureCraftApp, ui: &mut Ui, row: usize, setting: &str, overrides: &mut SetExport, set_sizes: &[Entry<u32>]) {
    let name = trf("{setting} override", &[("setting", &setting)]);
    match row {
        0 => {
            if let Some(preset) = &mut overrides.preset
                && let Some(picked) = template_select(app, ui, name, preset, &NOT_PER_SET)
            {
                *preset = picked;
            }
        }
        1 => {
            if let Some(file_type) = &mut overrides.file_type {
                file_type_field(ui, &mut file_type.format, &mut file_type.bit_depth, &mut file_type.dithering, false);
            }
        }
        2 => {
            if let Some(size) = overrides.size {
                let shown = Select::new(name, Bind::given(size), set_sizes).show(ui);
                // The inherit entry, where the list has one, takes the set back to the size it inherits
                if let Some(picked) = shown.events.committed() {
                    overrides.size = (*picked != EXPORT_SIZE).then_some(*picked);
                }
            }
        }
        _ => {
            if let Some((padding, dilation)) = &mut overrides.padding {
                padding_field(ui, padding, dilation);
            }
        }
    }
}

/// The Output maps list of texture set `ts`: one row per map `rows` lists, showing `maps`' settings; what its
/// controls change goes into `edits`
fn output_maps(ui: &mut Ui, ts: usize, rows: &[MapRow], maps: &BTreeMap<usize, MapExport>, sizes: &[Entry<u32>], edits: &RefCell<Vec<MapEdit>>) {
    let enabled = |map: usize| maps.get(&map).is_none_or(|map_export| map_export.enabled);
    let columns = vec![
        ColumnSpec::toggle(TICK, tr("Included"), ToggleColumn::sweepable()),
        ColumnSpec::new(PATTERN, tr("File name pattern"), ColumnWidth::fill(1.0)).elide(Wrap::ElideStart),
        ColumnSpec::new(PENCIL, tr("Own file type"), ColumnWidth::Toggle),
        ColumnSpec::new(TYPE, tr("Map file type"), ColumnWidth::Content),
        ColumnSpec::new(BITS, tr("Map bit depth"), ColumnWidth::Content),
        ColumnSpec::new(SIZE, tr("Map size"), ColumnWidth::Content),
    ];
    let source = keyed(rows, |row: &MapRow| row.map).with_toggled(|row, column| *column == TICK && enabled(row.map));

    let out = List::<usize>::new(tr("Output map list"))
        .id_salt(("export_maps", ts))
        .select(SelectMode::None)
        .natural_height(true)
        .header(false)
        .columns(columns)
        .show_items(ui, &source, &mut |key, icx| {
            let Some(row) = rows.get(icx.at).filter(|row| row.map == *key) else { return ListRow::spacer() };
            let map_export = maps.get(&row.map).cloned().unwrap_or_default();
            let map = row.map;
            let number = map + 1;
            let pencil_name = trf("Enable override for map {number} ({pattern})", &[("number", &number), ("pattern", &row.pattern)]);
            let size_name = trf("Size of map {number} ({pattern})", &[("number", &number), ("pattern", &row.pattern)]);
            let flipped = if map_export.file_type.is_some() { None } else { Some(row.inherited.clone()) };

            // The pattern is a text cell, so the column cuts it at its start; the pencil's column then holds the label,
            // which stays the row's accessible name
            let item = ListRow::new(row.pattern.clone())
                .cells(icx.cells())
                .state(icx.row.clone())
                .toggle(ToggleCell::check(TICK, ToggleState::of(map_export.enabled), tr("Export {row}")))
                .cell(PATTERN, row.pattern.clone())
                .cell_tip(PATTERN, row.pattern.clone())
                .cell_field(
                    PENCIL,
                    ToggleButton::new(pencil_name, Bind::given(map_export.file_type.is_some())).icon(IconSpec::svg(IconId::new("pencil"))).icon_only(),
                    move |shown| {
                        if shown.edit.events.committed().is_some() {
                            edits.borrow_mut().push(MapEdit::FileType(map, flipped));
                        }
                    },
                );
            let item = match map_export.file_type {
                Some(file_type) => item.cell_body(
                    TYPE,
                    Row::new(),
                    move |ui, _| {
                        let mut edited = file_type.clone();
                        if file_type_field(ui, &mut edited.format, &mut edited.bit_depth, &mut edited.dithering, false) {
                            edits.borrow_mut().push(MapEdit::FileType(map, Some(edited)));
                        }
                    },
                    |_| {},
                ),
                None => {
                    let (format, bits) = file_type_parts(&row.inherited);
                    item.cell(TYPE, format).cell(BITS, bits)
                }
            };
            let item = item.cell_field(SIZE, Select::new(size_name, Bind::given(map_export.size.unwrap_or(EXPORT_SIZE)), sizes), move |shown| {
                if let Some(size) = shown.events.committed() {
                    edits.borrow_mut().push(MapEdit::Size(map, (*size != EXPORT_SIZE).then_some(*size)));
                }
            });
            if map_export.enabled { item } else { item.ink(RowInk::Muted) }
        });

    for event in &out.events {
        if let CollectionEvent::Toggle(edit) = event
            && let Some(cell) = edit.landed()
            && cell.column == TICK
        {
            edits.borrow_mut().push(MapEdit::Enabled(cell.key, cell.on));
        }
    }
}

/// The template texture set `ts` exports with
fn set_template(app: &TextureCraftApp, ts: usize) -> String {
    app.ui.export.sets.get(&ts).and_then(|o| o.preset.clone()).unwrap_or_else(|| app.ui.export.preset.clone())
}

/// A file type and bit depth as an Output maps row shows them ("png   8 bits"), and the two apart
fn file_type_text(t: &FileType) -> String {
    let (format, bits) = file_type_parts(t);
    format!("{format}   {bits}")
}

fn file_type_parts(t: &FileType) -> (String, String) {
    (file_type_name(&t.format), depth_label(FileFormat::from_extension(&t.format), t.bit_depth, t.dithering))
}

/// The rows of texture set `ts`'s Output maps: the template's maps the set has sources for
fn map_rows(app: &TextureCraftApp, ts: usize) -> Vec<MapRow> {
    let mut params = super::set_params(app, ts);

    // Discover maps from their sources so invalid output sizes cannot hide the controls that fix them
    if let Some(object) = params.as_object_mut() {
        object.remove("maps");
        object.remove("size");
    }

    let Ok(options) = texturecraft_engine::file_cmds::export_options(&app.session, &params, "export.plan") else { return Vec::new() };
    let Ok(set) = app.session.doc.project.texture_set(ts) else { return Vec::new() };

    let mut rows = Vec::new();
    let mut psd_rows = Vec::new();
    let mut psd_depth = 8;
    let mut psd_dithering = false;
    for (map, spec) in options.preset.maps.iter().enumerate().filter(|(_, spec)| spec.is_available_for(set)) {
        let (format, bit_depth, dithering) = options.map_file_type(map, spec);
        let pattern = spec.file.replace("$channel", texturecraft_engine::formats::export::channel_label(spec));
        let row = MapRow { map, pattern, inherited: FileType { format: format.name().to_owned(), bit_depth, dithering } };
        if format == FileFormat::Psd {
            psd_depth = psd_depth.max(bit_depth);
            psd_dithering |= dithering;
            psd_rows.push(row);
        } else {
            rows.push(row);
        }
    }

    // All PSD rows inherit the document's file type and follow the standalone maps
    for mut row in psd_rows {
        row.inherited.bit_depth = psd_depth;
        row.inherited.dithering = psd_depth == 8 && psd_dithering;
        rows.push(row);
    }

    rows
}

/// The file type texture set `ts` gets from its output template: the one its maps share, or an
/// empty one when they differ (the override keeps the template's file types until one is picked)
fn template_file_type(app: &mut TextureCraftApp, ts: usize) -> FileType {
    let rows = map_rows(app, ts);
    match rows.split_first() {
        Some((first, rest)) if rest.iter().all(|r| r.inherited == first.inherited) => first.inherited.clone(),
        _ => FileType { format: String::new(), bit_depth: 0, dithering: false },
    }
}

/// Switch one override of `o` on (from what the set inherits) or off
fn toggle(o: &mut SetExport, row: usize, from: &InheritedSettings) {
    match row {
        0 => o.preset = if o.preset.is_some() { None } else { Some(from.preset.clone()) },
        1 => o.file_type = if o.file_type.is_some() { None } else { Some(from.file_type.clone()) },
        2 => o.size = if o.size.is_some() { None } else { Some(from.size) },
        _ => o.padding = if o.padding.is_some() { None } else { Some(from.padding.clone()) },
    }
}
