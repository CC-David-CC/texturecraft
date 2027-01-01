//! File > New project: a hosted form dialog with BASIC SETTINGS (mesh file, template, resolution) and ADVANCED
//! SETTINGS (normal map format, UV tiles, import settings, baked maps imported at creation, physical size, color
//! management). Create is a held OK: the app creates the project and answers it, so a failed creation keeps the
//! dialog open with its values.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};

use craft::behavior::keyed;
use craft::ui::buttons::Button;
use craft::ui::choice::Checkbox;
use craft::ui::contract::{Bind, Entry, Props as _, Show as _, ShowCollection as _, ShowContainer as _};
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, FieldRefusal, HeldAnswer, HeldOk, HoldsOk, StackDialog, dialog_id};
use craft::ui::display::{Elide, Shade, Text};
use craft::ui::form::{Field, Help};
use craft::ui::layout_components::Row;
use craft::ui::list::{List, ListRow};
use craft::ui::patterns::form_dialogs::FormDialog;
use craft::ui::pickers::Select;
use craft::ui::runtime::env::Label;
use craft::ui::runtime::requests::{PathKind, PathRequest};
use craft::ui::sections::{HeaderStrength, Section};
use egui::Ui;
use serde_json::{Value, json};
use texturecraft_engine::core::NormalFormat;
use texturecraft_engine::formats::mesh_import::MESH_EXTENSIONS;
use texturecraft_engine::template_cmds::template_label;

use crate::TextureCraftApp;
use crate::i18n::{tr, trf};
use crate::project_form::{COLOR_MANAGEMENT_IDS, color_management_section, physical_size_section, tangent_space_field, unavailable, uv_layout_radios};
use crate::state::{Mode, NewProject, Unsaved};

/// Each normal map format with its command id and label
const NORMAL_FORMATS: [(NormalFormat, &str, &str); 2] = [(NormalFormat::OpenGl, "openGl", "OpenGL"), (NormalFormat::DirectX, "directX", "DirectX")];

/// Document resolutions offered (texture sets range from 128 to 8192 px)
const RESOLUTIONS: [u32; 7] = [128, 256, 512, 1024, 2048, 4096, 8192];

/// Rows the baked map list keeps room for, so the form does not jump as files are added.
const BAKED_MAP_ROWS: u16 = 5;

/// The key of the path request "Select…" files for the mesh.
const MESH_KEY: &str = "mesh";

/// The key of the path request "Add" files for the baked maps.
const BAKED_MAPS_KEY: &str = "bakedMaps";

/// A project template the dialog offers.
#[derive(Clone, Debug, PartialEq)]
struct TemplateChoice {
    name: String,
    label: String,
    resolution: u32,
    normal_format: NormalFormat,
}

/// The New Project dialog on the app's dialog host: the form's values, its held Create, and what its body asked of
/// the app (a file pick) until `poll` takes it.
pub(crate) struct NewProjectDialog {
    hosted: bool,
    value: NewProject,
    held: HeldAnswer<NewProject>,
    /// This opening; a file pick answered after the dialog closed or reopened is dropped by it.
    opening_id: u64,
    /// The built-in and user templates, as `poll` read them from the session this pass.
    templates: Vec<TemplateChoice>,
    /// The template name `poll` looked up and the normal map format the session's lookup gave it: the format the
    /// project is created with while none is chosen.
    template_format: (String, NormalFormat),
    path_request: Option<PathRequest>,
}

impl NewProjectDialog {
    /// This opening's id, which a file pick answered later checks before it writes into the dialog.
    pub(crate) fn opening_id(&self) -> u64 {
        self.opening_id
    }

    /// The form's values.
    #[cfg(test)]
    pub(crate) fn value(&self) -> &NewProject {
        &self.value
    }

    /// The mesh file the browser picked: its name and its bytes, read when Create is pressed. The desktop tests drive
    /// the browser's pick through it too.
    #[cfg(any(target_arch = "wasm32", test))]
    pub(crate) fn set_mesh_file(&mut self, name: String, bytes: std::sync::Arc<Vec<u8>>) {
        self.value.file = Some(name);
        self.value.file_bytes = Some(bytes);
    }

    /// The normal map format shown and created while none is chosen: the session's lookup of the template `poll`
    /// read, or the offered template's own when the body picked another this pass.
    fn template_normal_format(templates: &[TemplateChoice], template_format: &(String, NormalFormat), template: &str) -> NormalFormat {
        if template_format.0 == template {
            return template_format.1;
        }
        templates.iter().find(|choice| choice.name == template).map(|choice| choice.normal_format).unwrap_or_default()
    }

    /// Picks the offered template `name`: its resolution, and the normal map format follows it again.
    fn pick_template(templates: &[TemplateChoice], value: &mut NewProject, name: &str) -> bool {
        let Some(choice) = templates.iter().find(|choice| choice.name == name) else { return false };
        value.template = choice.name.clone();
        value.resolution = choice.resolution;
        value.normal_format = None;
        true
    }
}

impl HoldsOk for NewProjectDialog {
    type Answer = NewProject;

    /// Create is always held: the dialog is built holding it.
    fn held_ok(self) -> Self {
        self
    }

    fn take_ok(&mut self) -> Option<NewProject> {
        self.held.take()
    }

    fn answer_ok(&mut self, answer: Result<(), Label>) {
        self.held.answer(answer);
    }
}

impl StackDialog for NewProjectDialog {
    type Result = NewProject;

    fn id(&self) -> DialogId {
        dialog_id("newProject")
    }

    fn show(&mut self, ui: &mut Ui, _: &DialogStack) -> Option<DialogResult<NewProject>> {
        let NewProjectDialog { value, held, templates, template_format, path_request, .. } = self;
        let templates: &[TemplateChoice] = templates;
        let template_format: &(String, NormalFormat) = template_format;
        let hosted = self.hosted;
        let can_create = hosted || value.file.is_some();
        let template_entries: Vec<Entry<String>> = templates.iter().map(|choice| Entry::new(choice.name.clone(), choice.label.clone())).collect();
        let resolution_entries: Vec<Entry<u32>> =
            RESOLUTIONS.iter().filter(|&&size| !hosted || (512..=4096).contains(&size)).map(|&size| Entry::new(size, format!("{size} x {size}"))).collect();
        let normal_entries: Vec<Entry<NormalFormat>> = NORMAL_FORMATS.iter().map(|&(format, _, label)| Entry::new(format, label)).collect();

        let shown = FormDialog::new(tr("New Project"), Bind::bound(value))
            .held(held)
            .ok_label(tr("Create"))
            .ok_enabled(can_create)
            .ok_reason(tr("Select a 3D mesh first"))
            .show(ui, |ui, form, project| {
                let pick_mesh = basic_settings(ui, hosted, project, templates, &template_entries, &resolution_entries);
                let normal_format = NewProjectDialog::template_normal_format(templates, template_format, &project.template);
                let add_maps = advanced_settings(ui, project, normal_format, &normal_entries);
                if pick_mesh {
                    form.requests().request_path(PathRequest::new(MESH_KEY, PathKind::open_file(&MESH_EXTENSIONS)));
                }
                if add_maps {
                    form.requests().request_path(PathRequest::new(BAKED_MAPS_KEY, PathKind::open_file(crate::web_files::IMAGE_EXTS)));
                }
                hosted || project.file.is_some()
            });

        let mut requests = shown.requests;
        if let Some(request) = requests.take_path() {
            *path_request = Some(request);
        }
        match (shown.accepted, shown.closed) {
            (Some(project), _) => Some(DialogResult::Ok(project)),
            (None, Some(_)) => Some(DialogResult::Cancel),
            (None, None) => None,
        }
    }

    fn confirm(&mut self, _: &egui::Context) -> Option<NewProject> {
        if let Some(answer) = self.held.finish() {
            return Some(answer);
        }
        if (self.hosted || self.value.file.is_some()) && !self.held.is_waiting() {
            self.held.file(self.value.clone());
        }
        None
    }

    fn held_state(&self) -> Option<HeldOk> {
        self.held.state()
    }

    fn cancelled(&mut self, _: &egui::Context) {
        self.path_request = None;
    }

    fn json_fields(&self) -> Option<Value> {
        let value = &self.value;
        let normal_format = value.normal_format.and_then(|chosen| NORMAL_FORMATS.iter().find(|(format, _, _)| *format == chosen)).map(|(_, id, _)| *id);
        let color_management = COLOR_MANAGEMENT_IDS.iter().find(|(mode, _)| *mode == value.color_management).map(|(_, id)| *id);
        Some(json!({
            "file": value.file,
            "resolution": value.resolution,
            "template": value.template,
            "normalFormat": normal_format,
            "uvTiles": value.uv_tiles == Some(true),
            "importCameras": value.import_cameras,
            "rebuildUvs": value.rebuild_uvs,
            "bakedMaps": value.baked_maps,
            "colorManagement": color_management,
        }))
    }

    fn set_json_field(&mut self, _: &egui::Context, field: &str, given: Value) -> Result<(), String> {
        let rejects = |given: &Value| FieldRefusal::Rejects(given).message(field);
        let flag = |given: &Value| given.as_bool().ok_or_else(|| rejects(given));
        let value = &mut self.value;
        match field {
            "file" => {
                value.file = match &given {
                    Value::Null => None,
                    Value::String(path) => Some(path.clone()),
                    other => return Err(rejects(other)),
                };
                value.file_bytes = None;
            }
            "resolution" => {
                let size = given.as_u64().and_then(|size| u32::try_from(size).ok()).filter(|size| RESOLUTIONS.contains(size));
                value.resolution = size.ok_or_else(|| rejects(&given))?;
            }
            "template" => {
                let name = given.as_str().ok_or_else(|| rejects(&given))?;
                if !NewProjectDialog::pick_template(&self.templates, value, name) {
                    return Err(rejects(&given));
                }
            }
            "normalFormat" => {
                value.normal_format = match &given {
                    Value::Null => None,
                    Value::String(id) => {
                        let format = NORMAL_FORMATS.iter().find(|(_, listed, _)| *listed == id.as_str()).map(|(format, _, _)| *format);
                        Some(format.ok_or_else(|| rejects(&given))?)
                    }
                    other => return Err(rejects(other)),
                };
            }
            "uvTiles" => value.uv_tiles = Some(flag(&given)?),
            "importCameras" => value.import_cameras = flag(&given)?,
            "rebuildUvs" => value.rebuild_uvs = flag(&given)?,
            "bakedMaps" => {
                // The browser has no file paths to import maps from, so Add is unavailable there.
                if cfg!(target_arch = "wasm32") {
                    return Err(FieldRefusal::Inactive.message(field));
                }
                let paths = given.as_array().and_then(|list| list.iter().map(|path| path.as_str().map(str::to_owned)).collect::<Option<Vec<_>>>());
                let paths = paths.ok_or_else(|| rejects(&given))?;
                value.baked_maps.clear();
                add_baked_map_files(value, paths);
            }
            "colorManagement" => {
                let id = given.as_str().ok_or_else(|| rejects(&given))?;
                value.color_management = COLOR_MANAGEMENT_IDS.iter().find(|(_, listed)| *listed == id).map(|(mode, _)| *mode).ok_or_else(|| rejects(&given))?;
            }
            _ => return Err(FieldRefusal::Unknown.message(field)),
        }
        Ok(())
    }
}

/// BASIC SETTINGS: the mesh file, the template and the resolution; true when Select… was pressed.
fn basic_settings(
    ui: &mut Ui,
    hosted: bool,
    project: &mut NewProject,
    templates: &[TemplateChoice],
    template_entries: &[Entry<String>],
    resolution_entries: &[Entry<u32>],
) -> bool {
    let mut pick_mesh = false;
    Section::fixed(tr("Basic settings").to_uppercase()).show(ui, |ui, _| {
        if hosted {
            let choices: Vec<_> = texturecraft_engine::geom::primitives::BUILTINS.iter().map(|&(id, label)| Entry::new(id.to_owned(), tr(label))).collect();
            Field::new(tr("3D mesh")).show(ui, |ui, _| {
                Select::new(tr("3D mesh"), Bind::bound(&mut project.mesh), &choices).show(ui);
            });
        } else {
            Field::new(tr("3D mesh")).help(Help::Text(tr("The mesh file to paint. Create is available once one is selected.").into())).show(ui, |ui, _| {
                Row::new().show(ui, |ui, _| {
                    pick_mesh |= Button::new(tr("Select...")).show(ui).clicked();
                    match &project.file {
                        Some(path) => Text::new(file_name(path)).elide(Elide::Path).tooltip(path.clone()).show(ui),
                        None => Text::new(tr("No file selected")).italic().shade(Shade::Muted).show(ui),
                    };
                });
            });
        }
        Field::new(tr("Project template"))
            .help(Help::Text(tr("Templates set the starting channels, resolution, normal map format and shader settings.").into()))
            .show(ui, |ui, _| {
                let picked = Select::new(tr("Project template"), Bind::given(project.template.clone()), template_entries)
                    .unlisted_label(project.template.clone())
                    .show(ui)
                    .value()
                    .cloned();
                if let Some(name) = picked.filter(|name| *name != project.template) {
                    NewProjectDialog::pick_template(templates, project, &name);
                }
            });

        Field::new(tr("Document resolution (px)")).help(Help::Text(tr("The texture size of every texture set. It can be changed later.").into())).show(
            ui,
            |ui, _| {
                Select::new(tr("Document resolution (px)"), Bind::bound(&mut project.resolution), resolution_entries).show(ui);
            },
        );
    });
    pick_mesh
}

/// ADVANCED SETTINGS (open at first); true when Add was pressed. `template_format` is the normal map format the
/// chosen template gives.
fn advanced_settings(ui: &mut Ui, project: &mut NewProject, template_format: NormalFormat, normal_entries: &[Entry<NormalFormat>]) -> bool {
    let mut add_maps = false;
    Section::new(tr("Advanced settings").to_uppercase()).initially_open(true).show(ui, |ui, _| {
        Field::new(tr("Normal map format"))
            .help(Help::Text(tr("Green channel convention of normal maps: OpenGL (Y+) or DirectX (Y-). Imported and exported normal maps follow it.").into()))
            .show(ui, |ui, _| {
                let shown = project.normal_format.unwrap_or(template_format);
                let picked = Select::new(tr("Normal map format"), Bind::given(shown), normal_entries).show(ui).value().copied();
                if let Some(format) = picked.filter(|format| *format != shown) {
                    project.normal_format = Some(format);
                }
            });
        tangent_space_field(ui);

        Section::fixed(tr("UV Tile settings (UDIMs)"))
            .strength(HeaderStrength::Subheading)
            .description(tr("Paint meshes whose UVs span several UV tiles (UDIMs)"))
            .show(ui, |ui, _| {
                Text::new(tr("You can enable or disable UV tiles later in Texture Set Settings.")).italic().shade(Shade::Muted).show(ui);
                let uv_tiles = project.uv_tiles == Some(true);
                if let Some(on) = Checkbox::new(Bind::given(uv_tiles)).label(tr("Use UV Tile workflow")).show(ui).value().copied() {
                    project.uv_tiles = Some(on);
                }
                uv_layout_radios(ui, project.uv_tiles == Some(true), tr("Tick Use UV Tile workflow first").into());
            });

        Section::fixed(tr("Import settings")).strength(HeaderStrength::Subheading).show(ui, |ui, _| {
            Checkbox::new(Bind::bound(&mut project.import_cameras))
                .label(tr("Import cameras"))
                .tooltip(tr("Keep the cameras stored in the mesh file"))
                .show(ui);
            Checkbox::new(Bind::bound(&mut project.rebuild_uvs))
                .label(tr("Rebuild mesh UVs"))
                .tooltip(tr("Generate a fresh UV layout even when the mesh already has UVs. Meshes without UVs are always unwrapped."))
                .show(ui);
        });

        add_maps = baked_maps(ui, project);
        physical_size_section(ui, "np_physical_size", true);
        color_management_section(ui, "np_color_management", &mut project.color_management);
    });
    add_maps
}

/// The "Import baked maps" section: the hint, Add and Clear, the file list and the naming scheme; true when Add was
/// pressed.
fn baked_maps(ui: &mut Ui, project: &mut NewProject) -> bool {
    let mut add = false;
    Section::new(tr("Import baked maps")).initially_open(true).show(ui, |ui, _| {
        Text::new(tr("Import mesh normal maps and baked maps for all materials.")).show(ui);
        Row::new().show(ui, |ui, _| {
            // The browser has no file paths to import maps from.
            let add_button = Button::new(tr("Add"));
            if cfg!(target_arch = "wasm32") {
                unavailable(add_button).show(ui);
            } else {
                add |= add_button.show(ui).clicked();
            }
            if Button::new(tr("Clear")).enabled(!project.baked_maps.is_empty()).show(ui).clicked() {
                project.baked_maps.clear();
            }
        });
        // Room for the same number of rows at least and at most (ruling #26, L-148d)
        List::new(tr("Baked map files")).min_rows(BAKED_MAP_ROWS).max_rows(BAKED_MAP_ROWS).show_items(
            ui,
            &keyed(&project.baked_maps, String::clone),
            &mut |path, _| ListRow::new(file_name(path)).tooltip(path.clone()),
        );
        Text::new(tr("Normal map filename: <texture set>_normal"))
            .shade(Shade::Muted)
            .tooltip(tr("Name each file after its texture set, like Body_normal.png"))
            .show(ui);
    });
    add
}

/// File > New project...: opens a fresh form. With no form open it offers again the files a failed import kept;
/// opening it again while it is open replaces the form, dropping its listed files.
pub(crate) fn open(app: &mut TextureCraftApp) {
    // Opening replaces a New Project form that is open; its listed files go with it.
    let baked_maps = if app.framework_dialogs.is_open::<NewProjectDialog>() { Vec::new() } else { std::mem::take(&mut app.ui.new_project_maps) };
    let mut value = NewProject { baked_maps, ..NewProject::default() };
    if app.account_project() {
        value.resolution = 2048;
    }

    // The list opens on the template the last project was created from
    if let Some(template) = app.session.template(&app.ui.last_template)
        && template.name != texturecraft_engine::template_cmds::DEFAULT_TEMPLATE
    {
        value.template = template.name;
        value.resolution = template.resolution;
    }
    open_with(app, value);
}

/// Opens the form with `value` as a new opening.
fn open_with(app: &mut TextureCraftApp, value: NewProject) {
    let template_format = (value.template.clone(), session_template_format(app, &value.template));
    let dialog = NewProjectDialog {
        hosted: app.account_project(),
        value,
        held: HeldAnswer::new(),
        opening_id: next_request_id(),
        templates: template_choices(app),
        template_format,
        path_request: None,
    };
    app.framework_dialogs.open(dialog);
}

fn next_request_id() -> u64 {
    static NEXT_REQUEST_ID: AtomicU64 = AtomicU64::new(1);
    NEXT_REQUEST_ID.fetch_add(1, Ordering::Relaxed)
}

/// The open New Project dialog.
pub(crate) fn dialog_mut(app: &mut TextureCraftApp) -> Option<&mut NewProjectDialog> {
    app.framework_dialogs.get_mut::<NewProjectDialog>()
}

/// The built-in templates, then the user's.
fn template_choices(app: &TextureCraftApp) -> Vec<TemplateChoice> {
    let builtin = texturecraft_engine::template_cmds::builtin_templates();
    let listed = builtin.iter().map(|template| (template, true)).chain(app.session.templates.list.iter().map(|template| (template, false)));
    listed
        .map(|(template, builtin)| TemplateChoice {
            name: template.name.clone(),
            label: template_label(&template.name, builtin),
            resolution: template.resolution,
            normal_format: template.normal_format,
        })
        .collect()
}

/// The normal map format `file.new` gives a project made from `template`: the session's own template lookup.
fn session_template_format(app: &TextureCraftApp, template: &str) -> NormalFormat {
    app.session.template(template).map(|template| template.normal_format).unwrap_or_default()
}

/// Runs each pass before the dialog host: refreshes the templates the dialog offers, starts the file pick its body
/// asked for, and handles a filed Create. Each request and the filed Create are taken once, so a second pass of the
/// frame finds nothing left and starts nothing again.
pub(crate) fn poll(app: &mut TextureCraftApp, ctx: &egui::Context) {
    let Some(template) = app.framework_dialogs.get::<NewProjectDialog>().map(|dialog| dialog.value.template.clone()) else { return };
    let template_format = (template.clone(), session_template_format(app, &template));
    let templates = template_choices(app);
    let Some(dialog) = app.framework_dialogs.get_mut::<NewProjectDialog>() else { return };
    dialog.templates = templates;
    dialog.template_format = template_format;
    let request = dialog.path_request.take();
    let create = dialog.take_ok();
    let opening_id = dialog.opening_id();

    // A Create held for the unsaved-changes prompt ends once no prompt for it is pending (the prompt was cancelled),
    // so Create is enabled again with the values kept.
    let waits_on_prompt = app.ui.windows.unsaved == Some(Unsaved::CreateProject(opening_id));
    if create.is_none() && dialog.held_state() == Some(HeldOk::Waiting) && !waits_on_prompt {
        dialog.held.withdraw();
    }

    match request.as_ref().map(|request| request.key.as_str()) {
        Some(MESH_KEY) => ask_mesh_file(app, opening_id),
        #[cfg(not(target_arch = "wasm32"))]
        Some(BAKED_MAPS_KEY) => ask_baked_map_files(app, opening_id),
        _ => {}
    }

    if create.is_none() {
        return;
    }
    if app.account_project() {
        if let Some(project) = create {
            app.ask_account_project(crate::AccountProjectRequest::New(Box::new(project)));
            if let Some(dialog) = dialog_mut(app) {
                dialog.answer_ok(Ok(()));
            }
        }
        return;
    }
    // Another prompt is open: this Create waits for nothing, so it is taken back.
    if app.ui.windows.unsaved.is_some() {
        if let Some(dialog) = dialog_mut(app) {
            dialog.held.withdraw();
        }
    } else if !crate::windows::ask_to_save(app, Unsaved::CreateProject(opening_id)) {
        finish_create(app, ctx, opening_id);
    }
}

/// Creates the project from the open form `opening_id` names. Once creation has started the held Create is accepted
/// (the dialog closes). In the browser the project is made at once and [`complete_create`] runs here; on the desktop
/// the mesh is read on a worker, [`complete_create`] runs once it is ready, and a load that fails or is canceled
/// brings the form back with its values (`reopen`). When creation did not start the held Create is taken back and
/// the form keeps its values. False when no such form is open or the creation did not start.
pub(crate) fn finish_create(app: &mut TextureCraftApp, ctx: &egui::Context, opening_id: u64) -> bool {
    let open = app.framework_dialogs.get::<NewProjectDialog>().filter(|dialog| dialog.opening_id() == opening_id);
    let Some(project) = open.map(|dialog| dialog.value.clone()) else { return false };
    if !create_project(app, &project) {
        if let Some(dialog) = dialog_mut(app) {
            dialog.held.withdraw();
        }
        return false;
    }

    #[cfg(target_arch = "wasm32")]
    {
        let _ = ctx;
        complete_create(app, project);
        if let Some(dialog) = dialog_mut(app).filter(|dialog| dialog.opening_id() == opening_id) {
            dialog.answer_ok(Ok(()));
        }
    }
    // The form goes now: the dialog host waits while the project loads, and the status bar's Cancel must be reachable
    #[cfg(not(target_arch = "wasm32"))]
    if app.framework_dialogs.get::<NewProjectDialog>().is_some_and(|dialog| dialog.opening_id() == opening_id) {
        app.framework_dialogs.cancel::<NewProjectDialog>(ctx);
    }
    true
}

/// The project made from the form `project` is open: the last template is remembered and the baked maps are
/// imported; a failed import keeps its files for the next form.
pub(crate) fn complete_create(app: &mut TextureCraftApp, mut project: NewProject) {
    app.ui.last_template = project.template.clone();
    app.ui.mode = Mode::Painting;
    apply_after_create(app, &mut project);
    app.ui.new_project_maps = std::mem::take(&mut project.baked_maps);
}

/// Brings the form back with the values `project` held when Create was pressed: its creation failed or was canceled
/// on the worker.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn reopen(app: &mut TextureCraftApp, project: NewProject) {
    open_with(app, project);
}

/// The `file.new` command for the form: the chosen mesh file with the settings the engine takes at
/// creation (the project is named after the file). None until a mesh file is chosen.
pub fn create_command(new_project: &NewProject) -> Option<Value> {
    let mesh = new_project.file.as_ref()?;
    Some(json!({
        "mesh": mesh,
        "resolution": new_project.resolution,
        "uvTiles": new_project.uv_tiles == Some(true),
        "template": new_project.template,
        "importCameras": new_project.import_cameras,
        "rebuildUvs": new_project.rebuild_uvs,
    }))
}

/// Start creating the project on a worker; false (with the error reported) when it did not start.
#[cfg(not(target_arch = "wasm32"))]
fn create_project(app: &mut TextureCraftApp, new_project: &NewProject) -> bool {
    let Some(params) = create_command(new_project) else { return false };

    let after = crate::background_load::AfterLoad::Create(Box::new(new_project.clone()));
    app.start_load(params, after, Default::default())
}

/// Create the project from the mesh file's bytes picked in the browser, as `file.new` does on the
/// desktop.
#[cfg(target_arch = "wasm32")]
fn create_project(app: &mut TextureCraftApp, new_project: &NewProject) -> bool {
    let (Some(name), Some(bytes)) = (new_project.file.as_deref(), new_project.file_bytes.as_deref()) else { return false };

    let stem = std::path::Path::new(name).file_stem().and_then(|stem| stem.to_str()).unwrap_or("Untitled").to_string();
    let template = app.session.template(&new_project.template);
    match texturecraft_engine::Session::from_mesh_bytes_with_uvs(
        name,
        bytes,
        new_project.resolution,
        &stem,
        Some(new_project.uv_tiles == Some(true)),
        new_project.rebuild_uvs,
    ) {
        Ok(mut next) => {
            if !new_project.import_cameras {
                next.doc.project.cameras.clear();
            }
            if let Some(template) = &template {
                next.apply_template(template);
            }
            app.session.switch_to(next);
            crate::pbr_import::discard(app);
            app.discard_resize();
            app.layers_view = Default::default();
            app.camera_glide = None;
            true
        }
        Err(error) => {
            app.toast(trf("Couldn't open {name}: {error}", &[("name", &name), ("error", &error)]), true);
            false
        }
    }
}

/// List picked baked map files (files already listed are skipped)
pub fn add_baked_map_files(new_project: &mut NewProject, paths: Vec<String>) {
    for path in paths {
        if !new_project.baked_maps.contains(&path) {
            new_project.baked_maps.push(path);
        }
    }
}

/// After creation: set the normal format, import the listed baked maps (one undo step) and post the outcome. A
/// failed import leaves its files in `new_project.baked_maps`; an import that ran empties the list.
fn apply_after_create(app: &mut TextureCraftApp, new_project: &mut NewProject) {
    let chosen_format = new_project.normal_format.filter(|format| *format != app.session.doc.project.normal_format);
    if let Some((_, id, _)) = chosen_format.and_then(|chosen| NORMAL_FORMATS.iter().find(|(format, _, _)| *format == chosen)) {
        app.run("textureSet.settings", json!({ "normalFormat": id }));
    }

    if new_project.baked_maps.is_empty() {
        return;
    }

    let files: Vec<Value> = new_project.baked_maps.iter().map(|path| json!({ "path": path })).collect();
    let Some(result) = app.run("textureSet.meshMap.import", json!({ "files": files })) else {
        return;
    };

    let assigned = result["assigned"].as_array().into_iter().flatten();
    let maps: BTreeSet<(u64, &str)> = assigned.filter_map(|entry| Some((entry["ts"].as_u64()?, entry["map"].as_str()?))).collect();
    let not_imported: Vec<String> = result["unmatched"].as_array().into_iter().flatten().filter_map(Value::as_str).map(file_name).collect();
    let mut text = trf("Baked maps imported: {count}", &[("count", &maps.len())]);
    if !not_imported.is_empty() {
        text.push('\n');
        text.push_str(&trf("Not imported: {files}", &[("files", &not_imported.join(", "))]));
    }
    app.toast(text, !not_imported.is_empty());
    new_project.baked_maps.clear();
}

fn file_name(path: &str) -> String {
    std::path::Path::new(path).file_name().map_or_else(|| path.to_string(), |name| name.to_string_lossy().into_owned())
}

#[cfg(not(target_arch = "wasm32"))]
fn ask_mesh_file(app: &mut TextureCraftApp, opening_id: u64) {
    use crate::file_dialogs::Bound;
    let request = craft::host::PickRequest::open("newProject.mesh").filter(tr("3D meshes"), &MESH_EXTENSIONS);
    app.ask_file(request, Bound::App, move |app, paths| {
        if let Some(dialog) = dialog_mut(app).filter(|dialog| dialog.opening_id() == opening_id)
            && let Some(path) = paths.first()
        {
            dialog.value.file = Some(path.display().to_string());
            dialog.value.file_bytes = None;
        }
    });
}

#[cfg(target_arch = "wasm32")]
fn ask_mesh_file(app: &mut TextureCraftApp, opening_id: u64) {
    crate::web_files::pick_new_project_mesh(app, opening_id);
}

#[cfg(not(target_arch = "wasm32"))]
fn ask_baked_map_files(app: &mut TextureCraftApp, opening_id: u64) {
    use crate::file_dialogs::Bound;
    let request = craft::host::PickRequest::open_many("newProject.bakedMaps").filter(tr("Images"), crate::web_files::IMAGE_EXTS);
    app.ask_file(request, Bound::App, move |app, files| {
        if let Some(dialog) = dialog_mut(app).filter(|dialog| dialog.opening_id() == opening_id) {
            add_baked_map_files(&mut dialog.value, files.into_iter().map(|path| path.display().to_string()).collect());
        }
    });
}
