//! File › Import PBR texture folder: pick a folder (or drop a folder, a zip or several image
//! files), check which maps were found, then import them as one fill layer.
//!
//! The dialog is a thin front end over `file.scanPbrFolder` and `file.importPbrFolder`: it
//! holds the choices (layer name, a file where several name one map, the normal-map convention,
//! the projection, whether to keep the material in the library) and passes them as params.
//! Import files the choices as a held OK; [`poll`] runs the command and answers it.

use std::collections::BTreeMap;

use craft::theme::variant::Tone;
#[cfg(not(target_arch = "wasm32"))]
use craft::ui::choice::Checkbox;
#[cfg(not(target_arch = "wasm32"))]
use craft::ui::contract::Props as _;
use craft::ui::contract::{Bind, Entry, Show as _, ShowContainer as _};
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, FieldRefusal, HeldAnswer, HeldOk, StackDialog, dialog_id};
use craft::ui::display::{Shade, Text};
use craft::ui::form::Field;
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::patterns::form_dialogs::FormDialog;
use craft::ui::pickers::Select;
use craft::ui::sections::GroupBox;
use craft::ui::style::TypeRole;
use craft::ui::text::TextField;
use egui::{Context, Ui};
use serde_json::{Value, json};

use crate::TextureCraftApp;
use crate::i18n::{n_, tr, trf};

mod pbr_dialog;

use pbr_dialog::PbrDialog;

/// Map ids in the order they are listed, with their English label.
const MAPS: [(&str, &str); 10] = [
    ("baseColor", "Base color"),
    ("roughness", "Roughness"),
    ("glossiness", "Glossiness"),
    ("metallic", "Metallic"),
    ("normal", "Normal"),
    ("height", "Height"),
    ("ambientOcclusion", "Ambient occlusion"),
    ("emissive", "Emissive"),
    ("opacity", "Opacity"),
    ("orm", n_("Packed (occlusion, roughness, metallic)")),
];

/// The `normalFormat` param of each `PbrDialog::normal` index.
const NORMAL_FORMATS: [&str; 3] = ["auto", "openGl", "directX"];

/// The dialog's key: one import dialog at a time, so a second `begin` replaces the first.
fn dialog_key() -> DialogId {
    dialog_id("texturecraft.pbrImport")
}

/// The Import PBR Textures dialog: a form over the choices, whose OK files them for [`poll`].
pub(crate) struct PbrImportDialog {
    id: DialogId,
    value: PbrDialog,
    /// What the dialog opened with, for Reset.
    opening: PbrDialog,
    held: HeldAnswer<PbrDialog>,
}

impl PbrImportDialog {
    fn new(value: PbrDialog) -> Self {
        PbrImportDialog { id: dialog_key(), opening: value.clone(), value, held: HeldAnswer::new() }
    }
}

/// The recognised maps of a scan, by map id.
fn scanned_maps(scan: &Value) -> Option<&serde_json::Map<String, Value>> {
    scan.get("maps").and_then(Value::as_object)
}

/// The files that could be a map, by map id, where several name it.
fn scanned_candidates(scan: &Value, id: &str) -> Vec<String> {
    scan.get("candidates")
        .and_then(Value::as_object)
        .and_then(|candidates| candidates.get(id))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

/// The file shown for a map: the user's pick, else the scan's default.
fn shown_file(dialog: &PbrDialog, id: &str) -> Option<String> {
    dialog.choose.get(id).cloned().or_else(|| scanned_maps(&dialog.scan)?.get(id)?.as_str().map(str::to_string))
}

fn has_maps(dialog: &PbrDialog) -> bool {
    scanned_maps(&dialog.scan).is_some_and(|maps| !maps.is_empty())
}

impl StackDialog for PbrImportDialog {
    type Result = ();

    fn id(&self) -> DialogId {
        self.id
    }

    fn show(&mut self, ui: &mut Ui, _: &DialogStack) -> Option<DialogResult<()>> {
        let importable = has_maps(&self.value);
        let mut form = FormDialog::new(tr("Import PBR Textures").to_string(), Bind::bound(&mut self.value))
            .held(&mut self.held)
            .opening(self.opening.clone())
            .ok_label(tr("Import").to_string())
            .ok_enabled(importable);
        if !importable {
            form = form.ok_reason(tr("Nothing recognised in this folder").to_string());
        }
        let shown = form.show(ui, |ui, _, value| {
            body(ui, value);
            true
        });
        let accepted = shown.accepted.map(|_| DialogResult::Ok(()));
        accepted.or(shown.closed.map(|_| DialogResult::Cancel))
    }

    /// OK as the button: Import files the choices, and the answer comes once [`poll`] has accepted them.
    fn confirm(&mut self, _: &Context) -> Option<()> {
        if self.held.is_accepted() {
            return self.held.finish().map(|_| ());
        }
        if self.held.is_waiting() || !has_maps(&self.value) {
            return None;
        }
        self.held.file(self.value.clone());
        None
    }

    fn held_state(&self) -> Option<HeldOk> {
        self.held.state()
    }

    /// `name`, `choose` (file per map id), `normal` (`auto`, `openGl`, `directX`), `projection` (`uv`, `triplanar`)
    /// and, on desktop, `library`.
    fn json_fields(&self) -> Option<Value> {
        let dialog = &self.value;
        let fields = json!({
            "name": dialog.name,
            "choose": dialog.choose,
            "normal": NORMAL_FORMATS[dialog.normal.min(2)],
            "projection": if dialog.triplanar { "triplanar" } else { "uv" },
        });
        #[cfg(not(target_arch = "wasm32"))]
        let fields = {
            let mut fields = fields;
            fields["library"] = json!(dialog.library);
            fields
        };
        Some(fields)
    }

    fn set_json_field(&mut self, _ctx: &Context, field: &str, value: Value) -> Result<(), String> {
        let rejects = || FieldRefusal::Rejects(&value).message(field);
        let dialog = &mut self.value;
        match field {
            "name" => dialog.name = value.as_str().ok_or_else(rejects)?.to_string(),
            "choose" => {
                let picks = value.as_object().ok_or_else(rejects)?;
                let mut choose = BTreeMap::new();
                for (id, file) in picks {
                    let file = file.as_str().ok_or_else(rejects)?;
                    if !scanned_candidates(&dialog.scan, id).iter().any(|candidate| candidate == file) {
                        return Err(rejects());
                    }
                    choose.insert(id.clone(), file.to_string());
                }
                dialog.choose = choose;
            }
            "normal" => dialog.normal = value.as_str().and_then(|name| NORMAL_FORMATS.iter().position(|format| *format == name)).ok_or_else(rejects)?,
            "projection" => {
                dialog.triplanar = match value.as_str() {
                    Some("uv") => false,
                    Some("triplanar") => true,
                    _ => return Err(rejects()),
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            "library" => dialog.library = value.as_bool().ok_or_else(rejects)?,
            _ => return Err(FieldRefusal::Unknown.message(field)),
        }
        Ok(())
    }
}

/// The form's rows.
fn body(ui: &mut Ui, value: &mut PbrDialog) {
    Field::new(tr("Layer name").to_string()).show(ui, |ui, _| {
        TextField::new(tr("Layer name").to_string(), Bind::bound(&mut value.name)).show(ui);
    });

    let maps = scanned_maps(&value.scan).cloned().unwrap_or_default();
    let ignored = value.scan.get("ignored").and_then(Value::as_array).map_or(0, Vec::len);
    GroupBox::new(tr("Detected maps").to_string(), None).show(ui, |ui, _| {
        for (id, _) in MAPS {
            if !maps.contains_key(id) {
                continue;
            }
            let Some(shown) = shown_file(value, id) else { continue };
            let label = tr(label_of(id)).to_string();
            let candidates = scanned_candidates(&value.scan, id);
            if candidates.is_empty() {
                Field::new(label).value(shown.clone()).show(ui, |ui, _| {
                    Text::new(shown.clone()).shade(Shade::Muted).show(ui);
                });
            } else {
                let entries: Vec<Entry<String>> = candidates.iter().map(|candidate| Entry::new(candidate.clone(), candidate.clone())).collect();
                Field::new(label.clone()).show(ui, |ui, _| {
                    if let Some(picked) = Select::new(label.clone(), Bind::given(shown.clone()), &entries).show(ui).value() {
                        value.choose.insert(id.to_string(), picked.clone());
                    }
                });
            }
        }
        if maps.is_empty() {
            Notice::new(Tone::Neutral, tr("Nothing recognised in this folder").to_string()).layout(NoticeLayout::Inline).show(ui);
        }
        if ignored > 0 {
            Text::new(trf("{n} files ignored", &[("n", &ignored)])).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
        }
    });

    if maps.contains_key("normal") {
        let found = shown_file(value, "normal")
            .and_then(|name| texturecraft_engine::formats::pbr_maps::classify(&name).ok())
            .is_some_and(|detected| detected.normal == Some(texturecraft_engine::core::NormalFormat::DirectX));
        let auto = format!("{} ({})", tr("Automatic"), if found { tr("DirectX") } else { tr("OpenGL") });
        let entries = [Entry::new(0u8, auto), Entry::new(1u8, tr("OpenGL").to_string()), Entry::new(2u8, tr("DirectX").to_string())];
        let label = tr("Normal map format").to_string();
        Field::new(label.clone()).show(ui, |ui, _| {
            let current = u8::try_from(value.normal.min(2)).unwrap_or_default();
            if let Some(&picked) = Select::new(label.clone(), Bind::given(current), &entries).show(ui).value() {
                value.normal = usize::from(picked);
            }
        });
    }

    let projections = [Entry::new(false, tr("UV").to_string()), Entry::new(true, tr("Triplanar").to_string())];
    let label = tr("Projection").to_string();
    Field::new(label.clone()).show(ui, |ui, _| {
        if let Some(&picked) = Select::new(label.clone(), Bind::given(value.triplanar), &projections).show(ui).value() {
            value.triplanar = picked;
        }
    });
    #[cfg(not(target_arch = "wasm32"))]
    Checkbox::new(Bind::bound(&mut value.library)).label(tr("Add to the material library").to_string()).show(ui);
}

/// Scan `source` (`{path}` or `{files}`) and open the dialog on the result (an error toast when nothing is found).
/// An open dialog is replaced by the open itself: a close by id would land at the next run and close the new one.
pub(crate) fn begin(app: &mut TextureCraftApp, source: Value) {
    let Some(scan) = app.run("file.scanPbrFolder", source.clone()) else { return };
    let name = scan.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
    let value = PbrDialog {
        source,
        scan,
        name,
        choose: BTreeMap::new(),
        normal: 0,
        triplanar: false,
        #[cfg(not(target_arch = "wasm32"))]
        library: false,
    };
    app.framework_dialogs.open(PbrImportDialog::new(value));
}

/// Runs the import the dialog's OK filed and answers it: an accepted import closes the dialog, a failed one (the
/// command already toasted) takes the OK back so the choices stay. Also drops the results of closed dialogs.
pub(crate) fn poll(app: &mut TextureCraftApp) {
    if let Some(choices) = app.framework_dialogs.get_mut::<PbrImportDialog>().and_then(|dialog| dialog.held.take()) {
        let imported = run(app, &choices);
        if let Some(dialog) = app.framework_dialogs.get_mut::<PbrImportDialog>() {
            if imported {
                dialog.held.answer(Ok(()));
            } else {
                dialog.held.withdraw();
            }
        }
    }
    while app.framework_dialogs.take::<PbrImportDialog>().is_some() {}
}

/// Closes the dialog without an answer, for a project that replaces the one it was opened on.
pub(crate) fn discard(app: &mut TextureCraftApp) {
    app.framework_dialogs.close_by_id(dialog_key());
}

/// File › Import PBR texture folder: choose the folder.
#[cfg(not(target_arch = "wasm32"))]
pub fn pick(app: &mut TextureCraftApp) {
    use crate::file_dialogs::Bound;

    app.ask_file(craft::host::PickRequest::folder("pbr-import"), Bound::Project, |app, paths| {
        if let Some(dir) = paths.first() {
            begin(app, json!({ "path": dir.display().to_string() }));
        }
    });
}

/// Dropped paths: a folder, a zip, or two or more image files that name PBR maps open the
/// dialog. Returns the indices consumed by the dialog; other files keep their normal drop path.
#[cfg(not(target_arch = "wasm32"))]
pub fn dropped(app: &mut TextureCraftApp, paths: &[std::path::PathBuf]) -> Vec<usize> {
    use texturecraft_engine::formats::pbr_maps;
    if let Some((index, dir)) = paths.iter().enumerate().find(|(_, p)| p.is_dir()) {
        begin(app, json!({ "path": dir.display().to_string() }));
        return vec![index];
    }

    if let Some((index, zip)) = paths.iter().enumerate().find(|(_, p)| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip"))) {
        begin(app, json!({ "path": zip.display().to_string() }));
        return vec![index];
    }

    let recognized: Vec<usize> = paths
        .iter()
        .enumerate()
        .filter_map(|(index, path)| {
            let name = path.file_name()?.to_string_lossy();
            pbr_maps::classify(&name).ok().filter(|detected| detected.kind != pbr_maps::MapKind::Unused).map(|_| index)
        })
        .collect();
    if recognized.len() >= 2 {
        begin(app, json!({ "files": recognized.iter().filter_map(|&index| paths.get(index)).map(|p| p.display().to_string()).collect::<Vec<_>>() }));
        return recognized;
    }

    Vec::new()
}

fn label_of(id: &str) -> &'static str {
    MAPS.iter().find(|(i, _)| *i == id).map_or("", |(_, l)| *l)
}

/// Import with the dialog's choices.
fn run(app: &mut TextureCraftApp, dialog_state: &PbrDialog) -> bool {
    let mut params = dialog_state.source.clone();
    params["name"] = json!(dialog_state.name.trim());
    params["normalFormat"] = json!(NORMAL_FORMATS[dialog_state.normal.min(2)]);
    if dialog_state.triplanar {
        params["projection"] = json!("triplanar");
    }

    // Pin the displayed candidates so a later folder scan cannot silently replace them
    let mut choose: BTreeMap<String, String> = dialog_state
        .scan
        .get("maps")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|maps| maps.iter())
        .filter_map(|(id, file)| file.as_str().map(|file| (id.clone(), file.to_string())))
        .collect();
    choose.extend(dialog_state.choose.clone());
    if !choose.is_empty() {
        params["choose"] = json!(choose);
    }

    let Some(reply) = app.run("file.importPbrFolder", params) else { return false };

    let name = reply.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
    for warning in reply.get("warnings").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        app.session.log.warn(texturecraft_engine::log::LIBRARY_SOURCE, format!("PBR {name}: {warning}"));
    }

    app.toast(trf("Imported {name}", &[("name", &name)]), false);
    app.ui.dock.focus(crate::docking::Panel::Layers);
    #[cfg(not(target_arch = "wasm32"))]
    if dialog_state.library
        && let Some(layer) = reply.get("layer").and_then(Value::as_u64)
    {
        save_to_library(app, layer, &name);
    }

    true
}

/// Keep the imported layer as a smart material in the user library (shelf › Materials).
#[cfg(not(target_arch = "wasm32"))]
fn save_to_library(app: &mut TextureCraftApp, layer: u64, name: &str) {
    let stem = texturecraft_engine::formats::export::sanitize_file_stem(name);
    let dir = crate::library_dir();
    let mut path = dir.join(format!("{stem}.{}", texturecraft_engine::material_lib::SMART_MATERIAL_EXT));
    let mut suffix_index = 2;

    while path.exists() {
        path = dir.join(format!("{stem} {suffix_index}.{}", texturecraft_engine::material_lib::SMART_MATERIAL_EXT));
        suffix_index += 1;
    }

    if app.run("material.save", json!({ "layer": layer, "path": path.display().to_string(), "name": name })).is_some() {
        app.library = None;
        app.toast(trf("Added {name} to the library", &[("name", &name)]), false);
    }
}
