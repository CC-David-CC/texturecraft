//! Export dialog › Output templates: create and edit export presets. Built-in presets are
//! read-only; the selected user preset is edited as a draft that is saved through
//! `export.preset.save` whenever it validates, so a half-typed file name never reaches disk.
//! Maps dragged from the Input maps, Mesh maps and Converted maps panes onto an output map's
//! channel swatches fill its channels.

use craft::host::PickRequest;
use craft::theme::Srgba;
use craft::ui::contract::{Entry, Props as _, Show as _, ShowContainer as _, Sizing, request_rename};
use craft::ui::display::Divider;
use craft::ui::layout_components::{Row, Stack};
use craft::ui::style::DataChannel;
use craft::ui::tabs::StripEnd;
use egui::Ui;
use egui_phosphor::regular as ic;
use serde_json::{Value, json};
use texturecraft_engine::core::{BakedMap, Channel};
use texturecraft_engine::formats::export::{MAX_PRESET_NAME, sanitize_file_stem};
use texturecraft_engine::formats::{Dest, ExportPreset, FileFormat, MapSpec, SourceRef, VirtualMap};

use crate::TextureCraftApp;
use crate::export_window::template_label;
use crate::file_dialogs::Bound;
use crate::i18n::{n_, tr, trf};

mod channel_target;
mod map_lists;
mod map_panes;
mod outputs;
mod pending_drop;
mod planned_output;
mod presets;
mod previews;
mod source_pick;
mod swatches;

pub use channel_target::ChannelTarget;
pub use pending_drop::PendingDrop;
use planned_output::PlannedOutput;
pub(crate) use presets::prompt;
pub(crate) use previews::{MapPreviews, update as update_previews};
use source_pick::SourcePick;

/// Initial name for a new template
const NEW_PRESET: &str = "new_export_preset";

/// Golden-ratio spacing keeps neighbouring map hues distinct
const HUE_STEP: f32 = 0.618_034;
const SWATCH_SATURATION: f32 = 0.45;
const SWATCH_VALUE: f32 = 0.42;

/// What a cleared channel writes: black, or opaque in the alpha channel
const CLEARED_VALUE: f32 = 0.0;
const CLEARED_ALPHA: f32 = 1.0;

/// The reference's file name variables in its order; ones TextureCraft does not have are greyed
const REFERENCE_TOKENS: [&str; 6] = ["$project", "$mesh", "$textureSet", "$udim", "$uvTileName", "$colorSpace"];

/// The file types an output map lists, by extension in the reference order; the ones that
/// TextureCraft cannot write yet are greyed
const MAP_FILE_TYPES: [&str; 14] = ["bmp", "jpg", "jng", "pgm", "png", "tga", "tif", "hdr", "exr", "j2k", "jp2", "webp", "psd", "sbsar"];

/// An output file's channel layout.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Layout {
    Rgb,
    Rgba,
    Gray,
    GrayAlpha,
}

impl Layout {
    const ALL: [Layout; 4] = [Layout::Rgb, Layout::Rgba, Layout::Gray, Layout::GrayAlpha];

    fn label(self) -> &'static str {
        match self {
            Layout::Rgb => "RGB",
            Layout::Rgba => "RGBA",
            Layout::Gray => n_("Gray"),
            Layout::GrayAlpha => n_("Gray + A"),
        }
    }

    fn dests(self) -> &'static [Dest] {
        match self {
            Layout::Rgb => &[Dest::R, Dest::G, Dest::B],
            Layout::Rgba => &[Dest::R, Dest::G, Dest::B, Dest::A],
            Layout::Gray => &[Dest::L],
            Layout::GrayAlpha => &[Dest::L, Dest::A],
        }
    }

    fn of(map: &MapSpec) -> Layout {
        let has = |d: Dest| map.channels.iter().any(|(x, _)| *x == d);
        match (has(Dest::L), has(Dest::A)) {
            (true, true) => Layout::GrayAlpha,
            (true, false) => Layout::Gray,
            (false, true) => Layout::Rgba,
            (false, false) => Layout::Rgb,
        }
    }
}

/// The Create buttons: (label, the layout the new output map gets, whether R, G and
/// B show as separate swatches, the new map's file name)
const CREATE: [(&str, Layout, bool, &str); 5] = [
    (n_("Gray"), Layout::Gray, false, "Gray"),
    ("RGB", Layout::Rgb, false, "RGB"),
    ("R+G+B", Layout::Rgb, true, "RGB"),
    ("RGB+A", Layout::Rgba, false, "RGBA"),
    ("R+G+B+A", Layout::Rgba, true, "RGBA"),
];
/// What a new output map's file name starts with, so each texture set (and mesh) writes a file
/// of its own; the layout's name follows it
const NEW_MAP_PREFIX: &str = "$mesh_$textureSet_";

/// The swatch right-click menu's constants: (label, value)
const CONSTANTS: [(&str, f32); 3] = [(n_("Black"), 0.0), (n_("Gray 50%"), 0.5), (n_("White"), 1.0)];
/// How far one point of scrub or one arrow press moves a constant's value field
const CONSTANT_DRAG_SPEED: f64 = 0.005;

/// The naming patterns the input maps can be shown with (the reference's second one names
/// another vendor's material and is left out)
const NAMING_PATTERNS: [&str; 1] = ["OpenPBR"];

/// `s` reading component `k` (only 3-component sources have more than one).
fn with_component(s: &SourceRef, k: u8) -> SourceRef {
    let k = if s.components() == 3 { k.min(2) } else { 0 };
    let mut s = s.clone();
    if let SourceRef::Channel { component, .. } | SourceRef::Virtual { component, .. } | SourceRef::Baked { component, .. } = &mut s {
        *component = k;
    }
    s
}

/// The component `s` reads (0 for constants).
fn component_of(s: &SourceRef) -> u8 {
    match s {
        SourceRef::Channel { component, .. } | SourceRef::Virtual { component, .. } | SourceRef::Baked { component, .. } => *component,
        SourceRef::Constant(_) => 0,
    }
}

/// Same input map (any component), or the same constant.
fn same_source(a: &SourceRef, b: &SourceRef) -> bool {
    match (a, b) {
        (SourceRef::Constant(x), SourceRef::Constant(y)) => (x - y).abs() < 1e-4,
        _ => with_component(a, 0) == with_component(b, 0),
    }
}

/// The component a channel reads by default: R, G, B their own, L and A the first.
fn slot_component(d: Dest) -> u8 {
    match d {
        Dest::G => 1,
        Dest::B => 2,
        _ => 0,
    }
}

fn is_rgb(d: Dest) -> bool {
    matches!(d, Dest::R | Dest::G | Dest::B)
}

/// Switch `map` to `layout`, keeping the sources of channels both layouts have; the color
/// source moves between R, G, B and L.
fn set_layout(map: &mut MapSpec, layout: Layout) {
    let get = |d: Dest| map.channels.iter().find(|(x, _)| *x == d).map(|(_, s)| s.clone());
    let color = get(Dest::R).or_else(|| get(Dest::L)).unwrap_or(SourceRef::Constant(0.0));

    // A source that moves to a new channel keeps its inversion
    let color_inverted = map.inverted.contains(if get(Dest::R).is_some() { &Dest::R } else { &Dest::L });
    let was_inverted = |d: Dest| match get(d) {
        Some(_) => map.inverted.contains(&d),
        None => !matches!(d, Dest::A) && color_inverted,
    };
    let inverted: Vec<Dest> = layout.dests().iter().copied().filter(|&d| was_inverted(d)).collect();
    let channels = layout
        .dests()
        .iter()
        .map(|&d| {
            let src = match d {
                Dest::A => get(d).unwrap_or(SourceRef::Constant(1.0)),
                _ => get(d).unwrap_or_else(|| with_component(&color, slot_component(d))),
            };
            (d, src)
        })
        .collect();
    map.channels = channels;
    map.inverted = inverted;
}

/// A new empty png / 8 bits output map named `file`
fn new_map(layout: Layout, file: &str) -> MapSpec {
    let mut map = MapSpec { file: file.into(), format: FileFormat::Png, bit_depth: 8, channels: Vec::new(), inverted: Vec::new() };
    set_layout(&mut map, layout);
    map
}

/// `name`, or with "_1", "_2", ... when a map of `maps` already has it, as the reference names new rows
fn unique_file(maps: &[MapSpec], name: &str) -> String {
    let taken = |file: &str| maps.iter().any(|map| map.file == file);
    if !taken(name) {
        return name.to_string();
    }

    (1..).map(|n| format!("{name}_{n}")).find(|file| !taken(file)).unwrap_or_else(|| name.to_string())
}

/// An input map dropped on channel `dest`: a color or normal input dropped on R, G or B fills
/// all three.
fn drop_input(map: &mut MapSpec, dest: Dest, input: &SourceRef) {
    let fill_rgb = input.components() == 3 && is_rgb(dest);
    for (d, s) in &mut map.channels {
        if *d == dest || (fill_rgb && is_rgb(*d)) {
            *s = with_component(input, slot_component(*d));
        }
    }
}

/// The saved (built-in or user) preset selected in the dialog.
fn selected(app: &TextureCraftApp) -> Option<ExportPreset> {
    app.session.export_preset(&app.ui.export.preset)
}

/// Keep the draft on the selected user preset; a valid draft that differs from the saved preset
/// was changed elsewhere (an agent) and reloads, an invalid one keeps the user's edit.
fn sync_draft(app: &mut TextureCraftApp) {
    let e = &mut app.ui.export;
    match app.session.export_presets.list.iter().find(|p| p.name == e.preset) {
        None => {
            e.draft = None;
            e.draft_maps.clear();
            e.draft_base = None;
            e.draft_split.clear();
            e.pending_drop = None;
        }
        Some(saved) => {
            if e.draft.as_ref().is_none_or(|d| d.name != saved.name || (d != saved && d.validate().is_ok())) {
                e.draft = Some(saved.clone());
                e.draft_maps = (0..saved.maps.len()).map(Some).collect();
                e.draft_base = Some(saved.clone());
                e.draft_split.clear();
                e.pending_drop = None;
            } else if e.draft_base.as_ref() != Some(saved) {
                // Match only unambiguous maps from the previous saved order
                for origin in &mut e.draft_maps {
                    *origin = origin
                        .and_then(|index| {
                            let previous_maps = &e.draft_base.as_ref()?.maps;
                            let previous = previous_maps.get(index)?;
                            previous_maps.iter().filter(|map| *map == previous).nth(1).is_none().then_some(previous)
                        })
                        .and_then(|previous| {
                            let mut matches = saved.maps.iter().enumerate().filter(|(_, map)| *map == previous);
                            let (index, _) = matches.next()?;
                            matches.next().is_none().then_some(index)
                        });
                }
                e.draft_base = Some(saved.clone());
            }
        }
    }
}

pub use crate::ask::Ask;
pub use crate::list_action::ListAction;

enum MapAction {
    /// A new output map with this layout, its R, G and B split or not, and this file name
    Add(Layout, bool, &'static str),
    Move {
        from: usize,
        to: usize,
    },
    Duplicate(usize),
    Remove(usize),
}

/// The Output templates tab: presets, outputs, Input maps, then Mesh maps above Converted maps. The question the tab
/// may ask is shown by `prompt`, which `export_window::show` calls after the tab body.
pub fn tab(app: &mut TextureCraftApp, ui: &mut Ui) {
    // The draft follows the saved template on every pass the tab shows
    sync_draft(app);

    let mut list_action = None;
    Stack::new().sizing(Sizing::Fill).show(ui, |ui, _| {
        Row::new().sizing(Sizing::Fill).show(ui, |ui, _| {
            // A pass that has no input asks for nothing, so a later pass never drops this pass's request
            if let Some(action) = presets::column(app, ui) {
                list_action = Some(action);
            }
            Divider::vertical().show(ui);
            outputs::show(app, ui);
            // Read after the outputs' edits of this pass, once for both panes
            let marked = marked_sources(app);
            Divider::vertical().show(ui);
            map_panes::input_maps(ui, &marked);
            Divider::vertical().show(ui);
            map_panes::mesh_and_converted(ui, &marked);
        });
    });
    if let Some(action) = list_action {
        apply(app, ui.ctx(), action);
    }
}

/// Select template `name` from outside the list (the Settings tab's dropdown); an unfinished
/// edit of the current one is asked about first.
pub fn select(app: &mut TextureCraftApp, name: String) {
    if name != app.ui.export.preset && unfinished(app).is_some() {
        app.ui.export.ask = Some(Ask::Leave(ListAction::Select(name)));
    } else {
        app.ui.export.preset = name;
    }
}

/// The entries of the naming pattern select: one per pattern, each with the help text that says what the choice does.
pub(crate) fn naming_pattern_entries() -> Vec<Entry<String>> {
    let help =
        format!("{} {}", tr("Choose how the input maps are named in this editor."), tr("The active texture set’s shader can affect the available map names."));
    NAMING_PATTERNS.iter().map(|pattern| Entry::new((*pattern).to_owned(), *pattern).description(help.clone())).collect()
}

/// "Naming pattern" and its list at the tab strip's right end. The list has one entry and picking it changes nothing, so
/// the caller ignores `TabStripOutput::end_picked`.
pub(crate) fn naming_pattern_end(entries: &[Entry<String>]) -> StripEnd<'_> {
    StripEnd::select(tr("Naming pattern").to_owned(), NAMING_PATTERNS[0], entries)
}

/// Starts renaming the selected template in the Presets list, for a user template while the tab shows and no question
/// is open (F2). The list opens its own editor on its next pass.
pub(crate) fn start_rename(app: &TextureCraftApp, ctx: &egui::Context) {
    let export = &app.ui.export;
    if app.ui.windows.export && export.tab == 1 && export.ask.is_none() && export.draft.is_some() {
        request_rename(ctx, presets::list_id(), &export.preset);
    }
}

/// The error of the selected template's draft when it does not validate: that edit is not saved.
fn unfinished(app: &TextureCraftApp) -> Option<String> {
    app.ui.export.draft.as_ref().and_then(|d| d.validate().err()).map(|e| e.to_string())
}

/// Run `act`; deleting a template and leaving one with an unfinished edit ask first.
fn apply(app: &mut TextureCraftApp, ctx: &egui::Context, act: ListAction) {
    let leaves = match &act {
        ListAction::Select(name) | ListAction::StartRename(name) => *name != app.ui.export.preset,
        ListAction::New | ListAction::Duplicate(_) | ListAction::Imported(_) => true,
        _ => false,
    };
    if let ListAction::Remove(name) = &act {
        app.ui.export.ask = Some(Ask::Delete(name.clone()));
    } else if leaves && unfinished(app).is_some() {
        app.ui.export.ask = Some(Ask::Leave(act));
    } else {
        perform(app, ctx, act);
    }
}

fn perform(app: &mut TextureCraftApp, ctx: &egui::Context, act: ListAction) {
    match act {
        ListAction::Select(name) => app.ui.export.preset = name,
        ListAction::New => {
            save_new(app, &ExportPreset { name: NEW_PRESET.into(), maps: Vec::new() });
        }
        ListAction::Duplicate(name) => {
            if let Some(p) = app.session.export_preset(&name) {
                let name = format!("{}_copy", template_label(&app.session, &name)).chars().take(MAX_PRESET_NAME).collect();
                save_new(app, &ExportPreset { name, ..p });
            }
        }
        ListAction::StartRename(name) => {
            app.ui.export.preset = name.clone();
            request_rename(ctx, presets::list_id(), &name);
        }
        ListAction::Rename(name) => rename(app, name.trim()),
        ListAction::Remove(name) => remove(app, name),
        ListAction::Import => import_file(app, ctx),
        ListAction::Imported(p) => add_imported(app, &p),
        ListAction::Export => export_file(app),
    }
}

fn remove(app: &mut TextureCraftApp, name: String) {
    if app.run("export.preset.remove", json!({ "name": name })).is_some() {
        if app.ui.export.preset == name {
            app.ui.export.preset = crate::state::ExportUi::default().preset;
        }
        crate::export_window::template_renamed(&mut app.ui.export, &name, None);
        app.toast(trf("Deleted template \"{name}\"", &[("name", &name)]), false);
    }
}

/// Save `preset` as a new user preset (renamed when its name is taken) and select it.
fn save_new(app: &mut TextureCraftApp, preset: &ExportPreset) -> Option<String> {
    let v = serde_json::to_value(preset).ok()?;
    let r = app.run("export.preset.save", json!({ "preset": v, "unique": true }))?;
    let name = r.get("name").and_then(Value::as_str)?.to_string();
    app.ui.export.preset = name.clone();
    Some(name)
}

fn rename(app: &mut TextureCraftApp, name: &str) {
    let Some(mut p) = app.ui.export.draft.clone() else { return };
    if name.is_empty() || name == p.name {
        return;
    }

    let old = std::mem::replace(&mut p.name, name.to_string());
    let Ok(v) = serde_json::to_value(&p) else { return };
    if let Some(r) = app.run("export.preset.save", json!({ "preset": v, "rename": old }))
        && let Some(n) = r.get("name").and_then(Value::as_str)
    {
        app.ui.export.preset = n.to_string();
        crate::export_window::template_renamed(&mut app.ui.export, &old, Some(n));
    }
}

/// Add an imported preset (renamed when its name is taken) and select it.
pub fn import(app: &mut TextureCraftApp, preset: &ExportPreset) {
    if unfinished(app).is_some() {
        app.ui.export.ask = Some(Ask::Leave(ListAction::Imported(preset.clone())));
    } else {
        add_imported(app, preset);
    }
}

fn add_imported(app: &mut TextureCraftApp, preset: &ExportPreset) {
    if let Some(name) = save_new(app, preset) {
        app.toast(trf("Imported template \"{name}\"", &[("name", &name)]), false);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn import_file(app: &mut TextureCraftApp, _ctx: &egui::Context) {
    let request = PickRequest::open("export.template").filter(tr("Export template"), &["json"]);
    app.ask_file(request, Bound::App, |app, paths| {
        let Some(path) = paths.first() else { return };
        match texturecraft_engine::formats::load_preset(path) {
            Ok(p) => import(app, &p),
            Err(e) => app.toast(trf("Couldn't import {name}: {error}", &[("name", &path.display()), ("error", &e)]), true),
        }
    });
}

#[cfg(target_arch = "wasm32")]
fn import_file(app: &mut TextureCraftApp, _ctx: &egui::Context) {
    let request = PickRequest::open("export.template").filter(tr("Export template"), &["json"]);
    app.ask_contents(request, Bound::App, |app, files| {
        for (name, bytes) in files {
            match texturecraft_engine::formats::preset_from_json(&String::from_utf8_lossy(&bytes)) {
                Ok(p) => import(app, &p),
                Err(e) => app.toast(trf("Couldn't import {name}: {error}", &[("name", &name), ("error", &e)]), true),
            }
        }
    });
}

fn export_file(app: &mut TextureCraftApp) {
    let Some(p) = selected(app) else { return };
    let name = format!("{}.json", sanitize_file_stem(&p.name));
    let json = match texturecraft_engine::formats::preset_to_json(&p) {
        Ok(json) => json,
        Err(e) => {
            export_failed(app, &e);
            return;
        }
    };
    write_json(app, p.name, name, json);
}

fn export_failed(app: &mut TextureCraftApp, error: &dyn std::fmt::Display) {
    app.toast(trf("Couldn't export the template: {error}", &[("error", error)]), true);
}

fn exported(app: &mut TextureCraftApp, name: &str, to: &str) {
    app.toast(trf("Exported template \"{name}\" to {path}", &[("name", &name), ("path", &to)]), false);
}

/// Asks where to save `json` with the native dialog.
#[cfg(not(target_arch = "wasm32"))]
fn write_json(app: &mut TextureCraftApp, preset: String, name: String, json: String) {
    let request = PickRequest::save("export.template").filter(tr("Export template"), &["json"]).file_name(name);
    app.ask_file(request, Bound::App, move |app, paths| {
        let Some(path) = paths.first() else { return };
        match std::fs::write(path, &json) {
            Ok(()) => exported(app, &preset, &path.display().to_string()),
            Err(e) => export_failed(app, &e),
        }
    });
}

#[cfg(target_arch = "wasm32")]
fn write_json(app: &mut TextureCraftApp, preset: String, name: String, json: String) {
    match crate::web_files::download(&name, json.as_bytes()) {
        Ok(()) => exported(app, &preset, &name),
        Err(e) => export_failed(app, &e),
    }
}

/// Read the user's templates: the library folder on the desktop, the app storage on the web.
pub fn load_library(app: &mut TextureCraftApp, storage: Option<&dyn eframe::Storage>) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = storage;
        let skipped = app.session.load_export_presets(crate::user_dir("export-presets"));
        app.session.log.warnings(texturecraft_engine::log::LIBRARY_SOURCE, skipped.into_iter().map(|w| format!("Export template skipped: {w}")));
    }
    #[cfg(target_arch = "wasm32")]
    {
        let saved = storage.and_then(|s| eframe::get_value::<Vec<ExportPreset>>(s, STORAGE_KEY)).unwrap_or_default();
        let skipped = app.session.export_presets.restore_all(saved);
        app.session.log.warnings(texturecraft_engine::log::LIBRARY_SOURCE, skipped.into_iter().map(|error| format!("Export template skipped: {error}")));
    }
}

#[cfg(target_arch = "wasm32")]
const STORAGE_KEY: &str = "export_presets";

/// Keep the user's templates in the app storage (the web has no library folder).
pub fn save_library(app: &TextureCraftApp, storage: &mut dyn eframe::Storage) {
    #[cfg(target_arch = "wasm32")]
    eframe::set_value(storage, STORAGE_KEY, &app.session.export_presets.list);
    #[cfg(not(target_arch = "wasm32"))]
    let _ = (app, storage);
}

/// Keep the edited draft; save it when valid. `origin` gives each map's index in the saved
/// template: once saved, the texture set overrides of the maps follow them.
fn commit(app: &mut TextureCraftApp, preset: ExportPreset, mut origin: Vec<Option<usize>>) {
    if preset.validate().is_ok()
        && let Ok(v) = serde_json::to_value(&preset)
        && app.run("export.preset.save", json!({ "preset": v })).is_some()
    {
        crate::export_window::template_maps_moved(&mut app.ui.export, &preset.name, &origin);
        origin = (0..preset.maps.len()).map(Some).collect();
        app.ui.export.draft_base = app.session.export_preset(&preset.name);
    }
    app.ui.export.draft = Some(preset);
    app.ui.export.draft_maps = origin;
}

/// The `export.plan` and `export.preview` params of `preset` for the current texture set with the window's settings
fn plan_params(app: &TextureCraftApp, preset: &ExportPreset) -> Result<Value, String> {
    let mut params = crate::export_window::set_params(app, app.session.ts());
    let export = &app.ui.export;
    let same_template = params.get("preset").and_then(Value::as_str) == Some(export.preset.as_str());

    if !same_template && let Some(params) = params.as_object_mut() {
        params.remove("maps");
    } else if let (Some(_), Some(maps)) = (&export.draft, params.get_mut("maps").and_then(Value::as_array_mut)) {
        // Draft positions have no override until they map to a saved output
        maps.retain_mut(|settings| {
            let Some(saved_index) = settings["map"].as_u64().and_then(|index| usize::try_from(index).ok()) else { return false };
            let Some(draft_index) = export.draft_maps.iter().position(|origin| *origin == Some(saved_index)) else { return false };

            settings["map"] = json!(draft_index);
            true
        });
    }

    params["preset"] = serde_json::to_value(preset).map_err(|error| error.to_string())?;
    Ok(params)
}

/// The file each map of `params`' template writes for the texture set (None: no sources), via `export.plan`; a PSD's maps each get the file and their layer
fn planned_outputs(app: &mut TextureCraftApp, params: &Value) -> Result<Vec<Option<PlannedOutput>>, String> {
    let plan = texturecraft_engine::execute(&mut app.session, "export.plan", params).map_err(|e| e.to_string())?;
    let map_count = params.pointer("/preset/maps").and_then(Value::as_array).map_or(0, Vec::len);
    let index = |value: &Value| value.get("map").and_then(Value::as_u64).and_then(|i| usize::try_from(i).ok());

    let mut outputs: Vec<Option<PlannedOutput>> = vec![None; map_count];
    let tile_files = tr("UV tile files");
    for file in plan.as_array().into_iter().flatten() {
        let Some(name) = file.get("file").and_then(Value::as_str) else { continue };

        let tiled = file["tile"].is_number();
        let display_name = if tiled { file["udimPattern"].as_str().unwrap_or(tile_files) } else { name };
        let mut remember = |entry: &Value, layer_name: Option<&str>| {
            let Some(slot) = index(entry).and_then(|index| outputs.get_mut(index)) else { return };

            if let Some(previous) = slot {
                // Some disambiguated or truncated paths have no common tile pattern
                if tiled && previous.file != display_name && previous.file != tile_files {
                    previous.file = tile_files.into();
                }
                return;
            }

            *slot = Some(PlannedOutput {
                file: match layer_name {
                    Some(layer_name) if !tiled => format!("{name} › {layer_name}"),
                    _ => display_name.to_owned(),
                },
                tiled,
                dimensions: (file["size"].as_u64().unwrap_or(0), file["height"].as_u64().unwrap_or(0)),
                format: file.get("format").and_then(Value::as_str).and_then(FileFormat::from_extension),
                bit_depth: file.get("bitDepth").and_then(Value::as_u64).and_then(|depth| u8::try_from(depth).ok()).unwrap_or(0),
                dithering: file.get("dithering").and_then(Value::as_bool).unwrap_or(false),
            });
        };
        match file.get("layers").and_then(Value::as_array).filter(|layers| !layers.is_empty()) {
            Some(layers) => {
                for layer in layers {
                    remember(layer, layer.get("name").and_then(Value::as_str));
                }
            }
            None => remember(file, None),
        }
    }

    Ok(outputs)
}

/// R, G and B's sources, when the map has them
fn rgb_sources(map: &MapSpec) -> Option<[&SourceRef; 3]> {
    let get = |dest: Dest| map.channels.iter().find(|(d, _)| *d == dest).map(|(_, s)| s);
    Some([get(Dest::R)?, get(Dest::G)?, get(Dest::B)?])
}

/// Whether R, G and B read one map (or one constant) and are inverted alike, so one RGB swatch
/// can stand for them
fn rgb_one_map(map: &MapSpec) -> bool {
    let Some([red, green, blue]) = rgb_sources(map) else { return true };

    let inverted = [Dest::R, Dest::G, Dest::B].map(|dest| map.inverted.contains(&dest));
    same_source(red, green) && same_source(green, blue) && inverted.iter().all(|on| *on == inverted[0])
}

/// Whether R, G and B read a colour map's R, G and B in that order
fn rgb_spread(map: &MapSpec) -> bool {
    rgb_sources(map).is_some_and(|sources| sources.iter().zip(0u8..).all(|(source, k)| source.components() == 3 && component_of(source) == k))
}

/// Whether one RGB swatch shows R, G and B: one map, read as its R, G and B or as one channel in
/// all three
fn rgb_collapsed(map: &MapSpec) -> bool {
    let Some(sources) = rgb_sources(map) else { return true };

    let one_component = sources.iter().all(|source| component_of(source) == component_of(sources[0]));
    rgb_one_map(map) && (rgb_spread(map) || one_component)
}

/// The swatches an output map shows: Gr, or RGB (R, G, B when split), then A when it has alpha
fn swatch_targets(map: &MapSpec, split: bool) -> Vec<ChannelTarget> {
    let layout = Layout::of(map);
    let mut targets = match layout {
        Layout::Gray | Layout::GrayAlpha => vec![ChannelTarget::One(Dest::L)],
        Layout::Rgb | Layout::Rgba if split || !rgb_collapsed(map) => [Dest::R, Dest::G, Dest::B].into_iter().map(ChannelTarget::One).collect(),
        Layout::Rgb | Layout::Rgba => vec![ChannelTarget::Rgb],
    };
    if matches!(layout, Layout::GrayAlpha | Layout::Rgba) {
        targets.push(ChannelTarget::One(Dest::A));
    }
    targets
}

/// The letters on a swatch
fn target_label(target: ChannelTarget) -> &'static str {
    match target {
        ChannelTarget::Rgb => "RGB",
        ChannelTarget::One(Dest::R) => "R",
        ChannelTarget::One(Dest::G) => "G",
        ChannelTarget::One(Dest::B) => "B",
        ChannelTarget::One(Dest::A) => "A",
        ChannelTarget::One(Dest::L) => "Gr",
    }
}

/// The source the swatch shows (R's for the RGB swatch)
fn source_of(map: &MapSpec, target: ChannelTarget) -> Option<&SourceRef> {
    let dest = target.dests().first()?;
    map.channels.iter().find(|(d, _)| d == dest).map(|(_, s)| s)
}

/// The choices of the drop popup ("Which part of <map>?"): "Red, green and blue" only for a colour map on
/// the RGB swatch; None marks a choice TextureCraft cannot read yet (a map's gray or alpha)
fn source_choices(source: &SourceRef, target: ChannelTarget) -> Vec<(&'static str, Option<SourcePick>)> {
    if source.components() != 3 {
        return vec![(n_("Gray value"), Some(SourcePick::Component(0))), (n_("Alpha channel"), None)];
    }

    let mut choices = Vec::new();
    if target == ChannelTarget::Rgb {
        choices.push((n_("Red, green and blue"), Some(SourcePick::AllRgb)));
    }
    choices.extend([
        (n_("Gray value"), None),
        (n_("Red channel"), Some(SourcePick::Component(0))),
        (n_("Green channel"), Some(SourcePick::Component(1))),
        (n_("Blue channel"), Some(SourcePick::Component(2))),
        (n_("Alpha channel"), None),
    ]);
    choices
}

/// Fill the swatch `target` from `source` as `pick` says
fn apply_pick(map: &mut MapSpec, target: ChannelTarget, source: &SourceRef, pick: SourcePick) {
    for (dest, channel_source) in &mut map.channels {
        if !target.dests().contains(dest) {
            continue;
        }

        let component = match pick {
            SourcePick::AllRgb => slot_component(*dest),
            SourcePick::Component(component) => component,
        };
        *channel_source = with_component(source, component);
    }
}

/// The part of its source a swatch reads, as its tooltip names it
fn read_channel_name(map: &MapSpec, source: &SourceRef, target: ChannelTarget) -> &'static str {
    if source.components() != 3 {
        return n_("gray value");
    }

    if target == ChannelTarget::Rgb && rgb_spread(map) {
        return "RGB";
    }

    match component_of(source) {
        0 => n_("red channel"),
        1 => n_("green channel"),
        _ => n_("blue channel"),
    }
}

/// A swatch's tooltip: "Empty (writes black)" ("Empty (writes white)" for alpha) when empty, the
/// other way round when the swatch is inverted, else "<map>, <part>"; another constant
/// (TextureCraft's own) gives its value
fn swatch_tooltip(map: &MapSpec, source: &SourceRef, target: ChannelTarget, inverted: bool) -> String {
    let alpha = target == ChannelTarget::One(Dest::A);
    let cleared = if alpha { CLEARED_ALPHA } else { CLEARED_VALUE };
    let written = if inverted { 1.0 - cleared } else { cleared };
    match source {
        SourceRef::Constant(value) if (*value - cleared).abs() < f32::EPSILON => {
            if written > 0.5 {
                tr("Empty (writes white)").to_string()
            } else {
                tr("Empty (writes black)").to_string()
            }
        }
        SourceRef::Constant(value) => trf("Constant {value}", &[("value", &format!("{value:.2}"))]),
        _ => {
            let name = map_lists::name_of(source).map_or_else(String::new, |name| tr(name).to_string());
            trf("{map}, {channel}", &[("map", &name), ("channel", &tr(read_channel_name(map, source, target)))])
        }
    }
}

/// A map's colour on swatches and list markers (None for constants)
pub(super) fn source_color(source: &SourceRef) -> Option<Srgba> {
    let channels = Channel::ALL.len();
    let converted = VirtualMap::ALL.len();
    let index = match source {
        SourceRef::Channel { channel, .. } => Channel::ALL.iter().position(|c| c == channel)?,
        SourceRef::Virtual { map, .. } => channels + VirtualMap::ALL.iter().position(|m| m == map)?,
        SourceRef::Baked { map, .. } => channels + converted + BakedMap::ALL.iter().position(|m| m == map)?,
        SourceRef::Constant(_) => return None,
    };

    let hue = (index as f32 * HUE_STEP).fract();
    let color: egui::Color32 = egui::ecolor::Hsva::new(hue, SWATCH_SATURATION, SWATCH_VALUE, 1.0).into();
    Some(Srgba::from(color))
}

/// The theme data colour of a swatch's underline: the channel its letters name; RGB, alpha and gray read luminance and
/// a constant has none.
pub(super) fn bar_of(target: ChannelTarget) -> Option<DataChannel> {
    match target {
        ChannelTarget::One(Dest::R) => Some(DataChannel::Red),
        ChannelTarget::One(Dest::G) => Some(DataChannel::Green),
        ChannelTarget::One(Dest::B) => Some(DataChannel::Blue),
        ChannelTarget::One(Dest::A) | ChannelTarget::Rgb | ChannelTarget::One(Dest::L) => Some(DataChannel::Luma),
    }
}

/// "→ <file>", or why the output writes nothing
fn planned_text(planned: Option<&PlannedOutput>) -> String {
    match planned {
        Some(planned) => format!("{} {}", ic::ARROW_RIGHT, planned.file),
        None => tr("Not exported: no source in this texture set").to_string(),
    }
}

/// The tip lines of a swatch's output: the title (the file it writes, or why it writes none) and the details (the
/// file's size and type; a tiled output's size is its tile's, so the details leave it out).
pub(super) fn preview_lines(planned: Option<&PlannedOutput>) -> (String, Option<String>) {
    let Some(planned) = planned else { return (planned_text(None), None) };

    let title = if planned.tiled { trf("Atlas preview: {file}", &[("file", &planned.file)]) } else { planned.file.clone() };
    let file_type = planned.format.map_or("", FileFormat::extension);
    let depth = crate::export_window::depth_label(planned.format, planned.bit_depth, planned.dithering);
    let (width, height) = planned.dimensions;
    let details = if planned.tiled { format!("{file_type} {depth}") } else { format!("{width} x {height} · {file_type} {depth}") };
    (title, Some(details))
}

/// The swatch's channels write the constant `value`
fn set_constant(map: &mut MapSpec, target: ChannelTarget, value: f32) {
    for (dest, source) in &mut map.channels {
        if target.dests().contains(dest) {
            *source = SourceRef::Constant(value);
        }
    }
}

/// Clear channel: the swatch is empty again ("Empty (writes black)", white for alpha), not
/// inverted
fn clear_channel(map: &mut MapSpec, target: ChannelTarget) {
    for (dest, source) in &mut map.channels {
        if target.dests().contains(dest) {
            *source = SourceRef::Constant(if *dest == Dest::A { CLEARED_ALPHA } else { CLEARED_VALUE });
        }
    }
    map.inverted.retain(|dest| !target.dests().contains(dest));
}

/// Separate R, G and B: the RGB swatch splits into R, G and B; split ones that read one map collapse
/// into one RGB swatch reading that map's R, G and B. R, G and B reading different maps stay split,
/// so no map is dropped. True when the map changed.
fn split_or_collapse(map: &mut MapSpec, split: &mut bool, shows_split: bool) -> bool {
    if !shows_split || !rgb_one_map(map) {
        *split = true;
        return false;
    }

    *split = false;
    if rgb_collapsed(map) {
        return false;
    }

    let Some(red) = source_of(map, ChannelTarget::One(Dest::R)).map(|s| with_component(s, 0)) else { return false };
    if red.components() == 3 {
        drop_input(map, Dest::R, &red);
    } else {
        for (dest, source) in &mut map.channels {
            if is_rgb(*dest) {
                *source = red.clone();
            }
        }
    }
    true
}

/// The maps the selected template's outputs read, with their colours, for the panes' markers
pub(super) fn marked_sources(app: &TextureCraftApp) -> Vec<(SourceRef, Srgba)> {
    let draft = app.ui.export.draft.as_ref().map(std::borrow::Cow::Borrowed);
    let Some(preset) = draft.or_else(|| selected(app).map(std::borrow::Cow::Owned)) else { return Vec::new() };

    let sources = preset.maps.iter().flat_map(|map| map.channels.iter().map(|(_, source)| source));
    sources.filter_map(|source| source_color(source).map(|color| (source.clone(), color))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ch(channel: Channel, component: u8) -> SourceRef {
        SourceRef::Channel { channel, component }
    }

    fn sample_app() -> egui_kittest::Harness<'static, TextureCraftApp> {
        let session = texturecraft_engine::sample_session(256, 64).unwrap();
        egui_kittest::Harness::builder().with_context_setup(crate::framework::install_headless).build_eframe(|cc| TextureCraftApp::new(cc, session))
    }

    #[test]
    fn feedback_preview_follows_draft_maps_to_their_saved_overrides() {
        use crate::state::{MapExport, SetExport};
        use egui_kittest::Harness;

        let session = texturecraft_engine::sample_session(256, 64).unwrap();
        let mut harness = Harness::builder().with_context_setup(crate::framework::install_headless).build_eframe(|cc| TextureCraftApp::new(cc, session));
        let app = harness.state_mut();
        let ts = app.session.ts();
        app.session.doc.project.texture_sets[ts].set_size(256, 128);
        let saved = app.session.export_preset("Unreal Engine (Packed)").unwrap();
        let mut draft = saved.clone();
        draft.maps = vec![saved.maps[1].clone(), new_map(Layout::Gray, "New"), saved.maps[0].clone()];
        let resized = MapExport { size: Some(128), ..MapExport::default() };
        let disabled = MapExport { enabled: false, ..MapExport::default() };
        app.ui.export.preset = saved.name.clone();
        app.ui.export.sets.insert(
            ts,
            SetExport {
                maps_template: saved.name,
                maps: [(0, resized), (1, disabled), (2, MapExport { size: Some(512), ..MapExport::default() })].into(),
                ..SetExport::default()
            },
        );
        app.ui.export.draft = Some(draft.clone());
        app.ui.export.draft_maps = vec![Some(1), None, Some(0)];

        let params = plan_params(app, &draft).unwrap();
        let outputs = planned_outputs(app, &params).unwrap();

        assert!(outputs[0].is_none(), "the disabled map stays disabled in its new position");
        assert_eq!(outputs[2].as_ref().unwrap().dimensions, (128, 64));
        assert_eq!(params["maps"].as_array().unwrap().len(), 2, "the new map and the removed map get no override");
    }

    #[test]
    fn a_set_override_counts_only_for_its_own_templates_maps() {
        use crate::state::{MapExport, SetExport};

        let mut harness = sample_app();
        let app = harness.state_mut();
        let ts = app.session.ts();
        let mut mine = app.session.export_preset("Separate maps").unwrap();
        mine.name = "Mine".into();
        app.session.export_presets.list.push(mine);
        app.ui.export.preset = "Mine".into();
        app.ui.windows.export = true;
        app.ui.export.tab = 1;
        let planned = |app: &mut TextureCraftApp| {
            sync_draft(app);
            app.export_previews = MapPreviews::default();
            update_previews(app);
            app.export_previews.plan.as_ref().map_or(0, |plan| plan.iter().flatten().count())
        };

        let all = planned(app);
        let disabled = [(0, MapExport { enabled: false, ..MapExport::default() })].into();
        app.ui.export.sets.insert(ts, SetExport { maps_template: "Mine".into(), maps: disabled, ..SetExport::default() });
        assert_eq!(planned(app), all - 1, "the set's disabled map of this template is not planned");

        let disabled = [(0, MapExport { enabled: false, ..MapExport::default() })].into();
        let other =
            SetExport { preset: Some("Unreal Engine (Packed)".into()), maps_template: "Unreal Engine (Packed)".into(), maps: disabled, ..SetExport::default() };
        app.ui.export.sets.insert(ts, other);
        assert_eq!(planned(app), all, "another template's overrides do not reach this template's maps");
    }

    #[test]
    fn tiled_raster_and_psd_previews_describe_the_whole_atlas() {
        use egui_kittest::Harness;
        use texturecraft_engine::Session;
        use texturecraft_engine::geom::primitives::udim_plane;

        let session = Session::new_project("Tiles", udim_plane().unwrap(), "builtin:udim_plane", None, 128).unwrap();
        let mut harness = Harness::builder().with_context_setup(crate::framework::install_headless).build_eframe(|cc| TextureCraftApp::new(cc, session));
        let app = harness.state_mut();
        let mut preset = app.session.export_preset("Separate maps").unwrap();
        preset.maps.truncate(2);
        preset.maps[0].file = "Raster".into();
        preset.maps[0].format = FileFormat::Png;
        preset.maps[1].file = "Group/Layer.$udim".into();
        preset.maps[1].format = FileFormat::Psd;
        let mut ambiguous = preset.maps[0].clone();
        ambiguous.file = "Literal_UDIMTOKEN.$udim".into();
        preset.maps.push(ambiguous);
        let params = json!({"ts": 0, "preset": preset});

        let outputs = planned_outputs(app, &params).unwrap();
        let lines: Vec<_> = (0..preset.maps.len()).map(|index| preview_lines(outputs[index].as_ref())).collect();

        assert_eq!(lines[0].0, "Atlas preview: Raster.<UDIM>.png");
        assert!(lines[1].0.contains("<UDIM>.psd"));
        assert_eq!(lines[2].0, "Atlas preview: UV tile files");
        for (_, details) in &lines {
            assert!(!details.as_deref().unwrap_or("").contains("128 x 128"), "the tile size must not describe the whole atlas");
        }
    }

    #[test]
    fn layouts_keep_sources_and_drops_fill_rgb() {
        let mut map = new_map(Layout::Rgb, "t");
        drop_input(&mut map, Dest::G, &ch(Channel::BaseColor, 0));
        assert_eq!(map.channels, vec![(Dest::R, ch(Channel::BaseColor, 0)), (Dest::G, ch(Channel::BaseColor, 1)), (Dest::B, ch(Channel::BaseColor, 2))]);
        drop_input(&mut map, Dest::B, &ch(Channel::Metallic, 0));
        assert_eq!(map.channels.get(2), Some(&(Dest::B, ch(Channel::Metallic, 0))), "a gray input fills only its channel");
        set_layout(&mut map, Layout::Rgba);
        assert_eq!(Layout::of(&map), Layout::Rgba);
        assert_eq!(map.channels.get(3), Some(&(Dest::A, SourceRef::Constant(1.0))));
        set_layout(&mut map, Layout::GrayAlpha);
        assert_eq!(map.channels, vec![(Dest::L, ch(Channel::BaseColor, 0)), (Dest::A, SourceRef::Constant(1.0))]);
        set_layout(&mut map, Layout::Rgb);
        assert_eq!(map.channels.get(1), Some(&(Dest::G, ch(Channel::BaseColor, 1))), "gray to RGB spreads a color source");
        for l in [Layout::Rgb, Layout::Rgba, Layout::Gray, Layout::GrayAlpha] {
            let m = new_map(l, "t");
            assert_eq!(Layout::of(&m), l);
            ExportPreset { name: "t".into(), maps: vec![m] }.validate().unwrap();
        }
        assert!(same_source(&ch(Channel::Normal, 2), &ch(Channel::Normal, 0)));
        assert!(!same_source(&SourceRef::Constant(0.0), &SourceRef::Constant(1.0)));
    }

    #[test]
    fn inversion_follows_its_source_through_layouts_and_drops() {
        let mut map = new_map(Layout::Rgb, "t");
        map.inverted = vec![Dest::R];
        set_layout(&mut map, Layout::Gray);
        assert_eq!(map.inverted, vec![Dest::L], "the colour source keeps its inversion on L");
        set_layout(&mut map, Layout::Rgb);
        assert_eq!(map.inverted, vec![Dest::R, Dest::G, Dest::B], "and spreads it over R, G, B");
        set_layout(&mut map, Layout::Rgba);
        assert_eq!(map.inverted, vec![Dest::R, Dest::G, Dest::B], "alpha stays un-inverted");
        map.inverted = vec![Dest::G];
        set_layout(&mut map, Layout::GrayAlpha);
        assert!(map.inverted.is_empty(), "channels that leave take their inversion with them");
        let mut map = new_map(Layout::Rgb, "t");
        map.inverted = vec![Dest::B];
        drop_input(&mut map, Dest::B, &ch(Channel::Metallic, 0));
        assert_eq!(map.inverted, vec![Dest::B], "a dropped map keeps the channel's toggle, like picking from the list");
        ExportPreset { name: "t".into(), maps: vec![map] }.validate().unwrap();
    }

    #[test]
    fn split_and_collapse_keep_r_g_b_on_one_or_three_swatches() {
        let mut map = new_map(Layout::Rgb, "t");
        let mut split = false;
        assert_eq!(swatch_targets(&map, split), vec![ChannelTarget::Rgb], "an empty RGB map shows one swatch");

        assert!(!split_or_collapse(&mut map, &mut split, false), "splitting changes only the view");
        assert_eq!(swatch_targets(&map, split).len(), 3);

        map.channels = vec![(Dest::R, ch(Channel::BaseColor, 0)), (Dest::G, ch(Channel::BaseColor, 0)), (Dest::B, ch(Channel::BaseColor, 1))];
        assert!(split_or_collapse(&mut map, &mut split, true));
        assert_eq!(swatch_targets(&map, split), vec![ChannelTarget::Rgb]);
        assert_eq!(map.channels.get(2), Some(&(Dest::B, ch(Channel::BaseColor, 2))), "collapsing reads the map's R, G and B");
    }

    #[test]
    fn r_g_b_reading_different_maps_or_inverted_apart_stay_split() {
        let differing = vec![(Dest::R, ch(Channel::Roughness, 0)), (Dest::G, ch(Channel::Metallic, 0)), (Dest::B, SourceRef::Constant(0.5))];
        let mut map = new_map(Layout::Rgb, "t");
        map.channels = differing.clone();
        let mut split = true;

        assert!(!split_or_collapse(&mut map, &mut split, true), "collapsing would drop maps");

        assert_eq!(map.channels, differing);
        assert_eq!(swatch_targets(&map, split).len(), 3);
        let mut color = new_map(Layout::Rgb, "t");
        drop_input(&mut color, Dest::R, &ch(Channel::BaseColor, 0));
        color.inverted = vec![Dest::G];
        assert_eq!(swatch_targets(&color, false).len(), 3, "one map inverted in G only shows R, G and B apart");
    }

    #[test]
    fn the_drop_popup_offers_the_parts_of_the_map_the_swatch_can_take() {
        let offered = |source: &SourceRef, target| source_choices(source, target).into_iter().map(|(label, pick)| (label, pick.is_some())).collect::<Vec<_>>();

        assert_eq!(offered(&ch(Channel::Metallic, 0), ChannelTarget::Rgb), [("Gray value", true), ("Alpha channel", false)]);
        let color_on_gray = [("Gray value", false), ("Red channel", true), ("Green channel", true), ("Blue channel", true), ("Alpha channel", false)];
        assert_eq!(offered(&ch(Channel::BaseColor, 0), ChannelTarget::One(Dest::L)), color_on_gray);
        let color_on_rgb = offered(&ch(Channel::BaseColor, 0), ChannelTarget::Rgb);
        assert_eq!(color_on_rgb.first(), Some(&("Red, green and blue", true)), "only the RGB swatch offers all three");
        assert_eq!(color_on_rgb.get(1..), Some(color_on_gray.as_slice()));
    }

    #[test]
    fn rgb_channels_fill_r_g_b_and_one_channel_fills_every_swatch_channel() {
        let mut map = new_map(Layout::Rgb, "t");

        apply_pick(&mut map, ChannelTarget::Rgb, &ch(Channel::BaseColor, 0), SourcePick::AllRgb);
        assert!(rgb_spread(&map));
        assert_eq!(swatch_tooltip(&map, &ch(Channel::BaseColor, 0), ChannelTarget::Rgb, false), "Base color, RGB");

        apply_pick(&mut map, ChannelTarget::Rgb, &ch(Channel::BaseColor, 0), SourcePick::Component(0));
        assert_eq!(swatch_targets(&map, false), vec![ChannelTarget::Rgb], "R of one map in R, G and B stays one swatch");
        assert_eq!(swatch_tooltip(&map, &ch(Channel::BaseColor, 0), ChannelTarget::Rgb, false), "Base color, red channel");
    }
}
