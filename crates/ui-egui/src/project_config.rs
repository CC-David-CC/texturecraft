//! Edit > Project Configuration...: the project's settings in sections, as a framework form dialog. 3D MESH picks
//! another mesh file for the project or reads the current one again; PROJECT SETTINGS sets the project name and
//! normal map format and shows the UV tiles. Unsupported options such as physical size and OpenColorIO are shown
//! disabled; tangent space per fragment is shown disabled and ticked.
//!
//! OK is held: the dialog files its draft, [`poll`] runs the commands and answers, so a failing command keeps the
//! dialog open with the draft.

use std::sync::atomic::{AtomicU64, Ordering};

use craft::host::PickRequest;
use craft::theme::variant::Tone;
use craft::ui::buttons::Button;
use craft::ui::choice::Checkbox;
use craft::ui::contract::{Bind, Entry, Props as _, Show as _, ShowContainer as _, TooltipSpec};
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, FieldRefusal, HeldAnswer, HeldOk, StackDialog, dialog_id};
use craft::ui::display::{Elide, Shade, Text};
use craft::ui::form::{Field, Help};
use craft::ui::layout_components::Row;
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::patterns::form_dialogs::{FormCx, FormDialog};
use craft::ui::pickers::Select;
use craft::ui::runtime::requests::{PathKind, PathRequest};
use craft::ui::sections::{HeaderStrength, Section, TitleRow};
use craft::ui::text::TextField;
use egui::Ui;
use serde_json::{Value, json};
use texturecraft_engine::Session;
use texturecraft_engine::core::NormalFormat;
use texturecraft_engine::formats::mesh_import::MESH_EXTENSIONS;
use texturecraft_engine::project_cmds::{MAX_PROJECT_NAME_CHARS, validate_project_name};

use crate::TextureCraftApp;
use crate::file_dialogs::Bound;
use crate::i18n::{tr, trf};
use crate::project_form::{
    ColorManagement, NOT_AVAILABLE, auto_unwrap_field, color_management_section, physical_size_section, tangent_space_field, uv_layout_radios,
};
use crate::state::ProjectConfig;

/// The menu command that opens the dialog, which the host keeps with its result and automation lists as its key.
const KEY: &str = "ui.projectConfig";
/// The key of the Select... button's path request.
const MESH_REQUEST: &str = "mesh";
/// The combo's tooltip: what the normal map format applies to.
const FORMAT_TOOLTIP: &str =
    "For the whole project: how normal map images set as mesh maps are read (set them again after a change), and the default for export";
/// The normal map formats by the name `textureSet.settings` and automation take them under.
const FORMAT_KEYS: [(NormalFormat, &str); 2] = [(NormalFormat::OpenGl, "openGl"), (NormalFormat::DirectX, "directX")];
/// The colour management modes by the name automation takes them under.
const COLOR_KEYS: [(ColorManagement, &str); 2] = [(ColorManagement::Legacy, "legacy"), (ColorManagement::OpenColorIo, "openColorIo")];

/// Opens the dialog on the current project, with nothing chosen yet; an open one is replaced.
pub(crate) fn open(app: &mut TextureCraftApp) {
    // Layout resets must not reuse an identity held by a pending file picker
    static NEXT_OPENING_ID: AtomicU64 = AtomicU64::new(1);

    app.ui.windows.import_resources = None;

    // An opening replaces an open dialog: its id is per opening, so the host would otherwise stack both
    if let Some(open) = app.framework_dialogs.get_mut::<ProjectConfigDialog>().map(|dialog| dialog.id()) {
        app.framework_dialogs.close_by_id(open);
    }
    let value = ProjectConfig {
        mesh: None,
        reimport: false,
        preserve: true,
        draft_name: None,
        normal_format: None,
        color_management: ColorManagement::Legacy,
        project: app.session.project_id,
        opening_id: NEXT_OPENING_ID.fetch_add(1, Ordering::Relaxed),
    };
    let dialog = ProjectConfigDialog { value, held: HeldAnswer::new(), facts: ProjectFacts::of(&app.session), path_request: None };
    app.framework_dialogs.open(dialog);
}

/// Runs every pass while the app runs: drops a dialog left over from another project, gives the dialog the project
/// as it is now, opens the file picker its Select... asked for and applies a filed OK. Each request and filed OK is
/// taken once, so a second pass of a frame finds nothing left to run.
pub(crate) fn poll(app: &mut TextureCraftApp, ctx: &egui::Context) {
    // The commands ran when the held OK was accepted, so the result says nothing more
    let _ = app.framework_dialogs.take::<ProjectConfigDialog>();
    if !app.framework_dialogs.is_open::<ProjectConfigDialog>() {
        return;
    }

    let project = app.session.project_id;
    let facts = ProjectFacts::of(&app.session);
    let Some(dialog) = app.framework_dialogs.get_mut::<ProjectConfigDialog>() else { return };

    // Choices for another project cannot be applied here
    if dialog.value.project != project {
        app.framework_dialogs.cancel::<ProjectConfigDialog>(ctx);
        return;
    }

    dialog.facts = facts.clone();
    let opening_id = dialog.value.opening_id;
    let request = dialog.path_request.take();
    let filed = dialog.held.take();

    if request.is_some_and(|request| request.key == MESH_REQUEST) {
        ask_mesh(app, opening_id);
    }
    if let Some(config) = filed {
        apply(app, config, &facts);
    }
}

/// The dialog of this opening; `None` once it closed or another opening replaced it, whose choices a late answer
/// must not change.
fn dialog_mut(app: &mut TextureCraftApp, opening_id: u64) -> Option<&mut ProjectConfigDialog> {
    app.framework_dialogs.get_mut::<ProjectConfigDialog>().filter(|dialog| dialog.value.opening_id == opening_id)
}

/// Select...: the mesh file picker, whose answer becomes the dialog's choice.
fn ask_mesh(app: &mut TextureCraftApp, opening_id: u64) {
    let request = PickRequest::open("project-config-mesh").filter(tr("3D meshes"), &MESH_EXTENSIONS);
    app.ask_file(request, Bound::Project, move |app, paths| {
        let Some(path) = paths.first().map(|path| path.display().to_string()) else { return };

        // The project's own file is no choice: `ProjectFacts::chosen` drops it, with the tick it brought
        if let Some(dialog) = dialog_mut(app, opening_id) {
            dialog.value.mesh = Some(path);
        }
    });
}

/// Applies a filed OK: the name is checked before anything runs, then the mesh, the normal map format and the name
/// are applied in that order. Success closes the dialog; a failure reports and keeps it open with the draft.
fn apply(app: &mut TextureCraftApp, config: ProjectConfig, facts: &ProjectFacts) {
    let opening_id = config.opening_id;
    let withdraw = |app: &mut TextureCraftApp| {
        if let Some(dialog) = dialog_mut(app, opening_id) {
            dialog.held.withdraw();
        }
    };

    // Reject invalid drafts before applying mesh or format changes
    if config.draft_name.as_deref().is_some_and(|name| validate_project_name(name).is_err()) {
        app.toast(trf("Project name must be 1 to {max} characters after trimming, without control characters.", &[("max", &MAX_PROJECT_NAME_CHARS)]), true);
        withdraw(app);
        return;
    }

    let chosen = facts.chosen(&config);
    let reimport = config.reimport.then(|| app.session.remembered_mesh_path().map(str::to_string)).flatten();
    if config.reimport && chosen.is_none() && reimport.is_none() {
        // Drop a stale reimport tick so the user can retry the remaining settings
        app.toast(tr("File not found"), true);
        if let Some(dialog) = dialog_mut(app, opening_id) {
            dialog.value.reimport = false;
            dialog.held.withdraw();
        }
        return;
    }

    // Apply the mesh first so a failed mesh change leaves the remaining settings untouched
    let mesh_applied = match mesh_command(chosen, reimport.as_deref(), config.preserve) {
        Some((command, params)) => app.run(command, params).is_some(),
        None => true,
    };

    // Another panel may have set the same format while this dialog was open
    let format = config.normal_format.filter(|format| *format != app.session.doc.project.normal_format);
    let done = mesh_applied
        && match format {
            Some(format) => app.run("textureSet.settings", json!({"normalFormat": format_key(format)})).is_some(),
            None => true,
        }
        && match config.draft_name.as_deref() {
            Some(name) => app.run("project.rename", json!({"name": name})).is_some(),
            None => true,
        };

    let Some(dialog) = dialog_mut(app, opening_id) else { return };
    if done {
        dialog.held.answer(Ok(()));
        return;
    }

    // A retry must not reimport an already changed mesh
    if mesh_applied {
        (dialog.value.mesh, dialog.value.reimport) = (None, false);
    }
    dialog.held.withdraw();
}

/// The command OK runs for the mesh: the project moves to `chosen`, or `reimport` (the project's
/// own file, when Reimport mesh is ticked) is read again. `preserve` is the Import settings box.
fn mesh_command(chosen: Option<&str>, reimport: Option<&str>, preserve: bool) -> Option<(&'static str, Value)> {
    match (chosen, reimport) {
        (Some(path), _) => Some(("file.changeMesh", json!({"path": path, "preserveStrokes": preserve}))),
        (None, Some(path)) => Some(("file.reimportMesh", json!({"path": path, "preserveStrokes": preserve}))),
        (None, None) => None,
    }
}

fn format_name(format: NormalFormat) -> &'static str {
    match format {
        NormalFormat::OpenGl => "OpenGL",
        NormalFormat::DirectX => "DirectX",
    }
}

fn format_key(format: NormalFormat) -> &'static str {
    FORMAT_KEYS.iter().find(|(known, _)| *known == format).map_or("openGl", |(_, key)| *key)
}

fn color_key(mode: ColorManagement) -> &'static str {
    COLOR_KEYS.iter().find(|(known, _)| *known == mode).map_or("legacy", |(_, key)| *key)
}

/// What the dialog shows of the project, read by [`poll`] each pass so the rows follow the project while the dialog
/// is open.
#[derive(Clone, Debug, Default)]
struct ProjectFacts {
    mesh_path: String,
    /// The name the mesh was imported under, shown when there is no file path.
    mesh_file: String,
    /// Whether the project's own mesh file can be read again.
    source_available: bool,
    normal_format: NormalFormat,
    name: String,
    /// Each texture set that has UV tiles, by name, with its tiles.
    tiles: Vec<(String, Vec<u32>)>,
    /// How many texture sets the project has.
    sets: usize,
}

impl ProjectFacts {
    fn of(session: &Session) -> Self {
        let project = &session.doc.project;
        ProjectFacts {
            mesh_path: project.mesh_path.clone(),
            mesh_file: project.mesh_file.clone(),
            source_available: session.remembered_mesh_path().is_some(),
            normal_format: project.normal_format,
            name: project.name.clone(),
            tiles: project.texture_sets.iter().filter(|set| !set.uv_tiles.is_empty()).map(|set| (set.name.clone(), set.uv_tiles.clone())).collect(),
            sets: project.texture_sets.len(),
        }
    }

    /// The path the 3D mesh row shows for the project's own mesh: the imported name when there is no file path.
    fn mesh_label(&self) -> &str {
        if self.mesh_path.is_empty() { &self.mesh_file } else { &self.mesh_path }
    }

    /// The file picked with Select...; re-selecting the project's own path cancels an earlier choice.
    fn chosen<'c>(&self, config: &'c ProjectConfig) -> Option<&'c str> {
        config.mesh.as_deref().filter(|chosen| *chosen != self.mesh_path)
    }

    /// Whether Reimport mesh can be ticked: a chosen file is read anyway, and a missing file cannot be read again.
    fn can_reimport(&self, config: &ProjectConfig) -> bool {
        self.chosen(config).is_none() && self.source_available
    }

    /// Whether OK reads a mesh, which is when the import settings matter.
    fn importing(&self, config: &ProjectConfig) -> bool {
        self.chosen(config).is_some() || (config.reimport && self.source_available)
    }

    /// The UV tiles of each texture set, one set per line, named when the project has several.
    fn tiles_text(&self) -> String {
        if self.tiles.is_empty() {
            return tr("No UV tiles").to_owned();
        }

        let line = |(set, tiles): &(String, Vec<u32>)| {
            let tiles = tiles.iter().map(u32::to_string).collect::<Vec<_>>().join(", ");
            if self.sets > 1 { trf("{set}: {tiles}", &[("set", set), ("tiles", &tiles)]) } else { tiles }
        };
        self.tiles.iter().map(line).collect::<Vec<_>>().join("\n")
    }
}

/// Project Configuration on the app's dialog host: a form over the window's draft whose OK is held for [`poll`].
pub(crate) struct ProjectConfigDialog {
    value: ProjectConfig,
    held: HeldAnswer<ProjectConfig>,
    facts: ProjectFacts,
    /// The Select... press, kept until [`poll`] opens the picker.
    path_request: Option<PathRequest>,
}

impl StackDialog for ProjectConfigDialog {
    type Result = ();

    /// One id per opening, so a reopened dialog starts with fresh field memory (no undo back to a discarded name).
    fn id(&self) -> DialogId {
        dialog_id((KEY, self.value.opening_id))
    }

    fn show(&mut self, ui: &mut Ui, _: &DialogStack) -> Option<DialogResult<()>> {
        let facts = &self.facts;
        let mut shown = FormDialog::new(tr("Project Configuration"), Bind::bound(&mut self.value))
            .held(&mut self.held)
            .show(ui, |ui, form, config| body(ui, form, config, facts));
        if let Some(request) = shown.requests.take_path() {
            self.path_request = Some(request);
        }

        match (shown.accepted, shown.closed) {
            (Some(_), _) => Some(DialogResult::Ok(())),
            (None, Some(_)) => Some(DialogResult::Cancel),
            (None, None) => None,
        }
    }

    fn key(&self) -> Option<&str> {
        Some(KEY)
    }

    /// Files the draft as OK does; the held answer once [`poll`] accepted it.
    fn confirm(&mut self, _ctx: &egui::Context) -> Option<()> {
        if self.held.is_accepted() {
            return self.held.finish().map(|_| ());
        }
        if !self.held.is_waiting() {
            self.held.file(self.value.clone());
        }
        None
    }

    fn held_state(&self) -> Option<HeldOk> {
        self.held.state()
    }

    /// `mesh` (the chosen file, `null` for none), `reimport` (the user's own tick), `preserve`, `name`,
    /// `normalFormat` (`openGl` or `directX`) and `colorManagement` (`legacy` or `openColorIo`).
    fn json_fields(&self) -> Option<Value> {
        let config = &self.value;
        let facts = &self.facts;
        Some(json!({
            "mesh": facts.chosen(config),
            "reimport": config.reimport,
            "preserve": config.preserve,
            "name": config.draft_name.as_deref().unwrap_or(&facts.name),
            "normalFormat": format_key(config.normal_format.unwrap_or(facts.normal_format)),
            "colorManagement": color_key(config.color_management),
        }))
    }

    /// Sets a field as its row does: `reimport` and `preserve` refuse as inactive while their boxes are disabled.
    fn set_json_field(&mut self, _ctx: &egui::Context, field: &str, value: Value) -> Result<(), String> {
        let rejects = || FieldRefusal::Rejects(&value).message(field);
        let inactive = || FieldRefusal::Inactive.message(field);
        let (config, facts) = (&mut self.value, &self.facts);
        match field {
            "mesh" => {
                config.mesh = match &value {
                    Value::Null => None,
                    Value::String(path) => Some(path.clone()),
                    _ => return Err(rejects()),
                };
            }
            "reimport" => {
                let on = value.as_bool().ok_or_else(rejects)?;
                if !facts.can_reimport(config) {
                    return Err(inactive());
                }
                config.reimport = on;
            }
            "preserve" => {
                let on = value.as_bool().ok_or_else(rejects)?;
                if !facts.importing(config) {
                    return Err(inactive());
                }
                config.preserve = on;
            }
            "name" => config.draft_name = Some(value.as_str().ok_or_else(rejects)?.to_owned()),
            "normalFormat" => {
                let format = FORMAT_KEYS.iter().find(|(_, key)| value.as_str() == Some(*key)).map(|(format, _)| *format).ok_or_else(rejects)?;
                config.normal_format = (format != facts.normal_format).then_some(format);
            }
            "colorManagement" => {
                config.color_management = COLOR_KEYS.iter().find(|(_, key)| value.as_str() == Some(*key)).map(|(mode, _)| *mode).ok_or_else(rejects)?;
            }
            _ => return Err(FieldRefusal::Unknown.message(field)),
        }
        Ok(())
    }
}

/// The form: the sections in the order users expect, then the warning. Every draft can be filed; the name is
/// checked when OK is applied.
fn body(ui: &mut Ui, form: &mut FormCx<'_, '_>, config: &mut ProjectConfig, facts: &ProjectFacts) -> bool {
    Section::fixed(tr("3D MESH")).show(ui, |ui, _| mesh_rows(ui, form, config, facts));
    Section::fixed(tr("PROJECT SETTINGS")).show(ui, |ui, _| settings_rows(ui, config, facts));
    physical_size_section(ui, "project_config_physical_size", false);
    color_management_section(ui, "project_config_color_management", &mut config.color_management);
    Notice::new(Tone::Warn, tr("Changing the mesh or normal format can recalculate texture channels.")).layout(NoticeLayout::Inline).show(ui);
    true
}

/// 3D MESH: the file with Select..., and Reimport mesh.
fn mesh_rows(ui: &mut Ui, form: &mut FormCx<'_, '_>, config: &mut ProjectConfig, facts: &ProjectFacts) {
    let chosen = facts.chosen(config).map(str::to_owned);
    let shown = chosen.as_deref().unwrap_or(facts.mesh_label()).to_owned();
    let missing = chosen.is_none() && !facts.mesh_path.is_empty() && !facts.source_available;
    let help = if missing {
        Help::Status(Tone::Bad, tr("File not found").into())
    } else {
        Help::Text(tr("The mesh file the project is built on. Select... chooses another one, read when you press OK.").into())
    };

    Field::new(tr("3D mesh")).help(help).show(ui, |ui, _| {
        Row::new().show(ui, |ui, _| {
            let path = if shown.is_empty() { Text::new(tr("Built-in mesh")).shade(Shade::Muted) } else { Text::new(shown.clone()).elide(Elide::Path) };
            path.show(ui);
            if Button::new(tr("Select...")).show(ui).clicked() {
                form.requests().request_path(PathRequest::new(MESH_REQUEST, PathKind::open_file(&MESH_EXTENSIONS)));
            }
        });
    });

    // A chosen file is always read, so its tick is the file's and not the user's
    let can_reimport = facts.can_reimport(config);
    let tooltip = TooltipSpec::new(tr("Read the mesh file again, keeping the layers and painted strokes"));
    let tooltip = if chosen.is_none() { tooltip.disabled_text(tr("There is no mesh file to read again. Select one.")) } else { tooltip };
    let reimport = Checkbox::new(Bind::given(config.reimport || chosen.is_some())).label(tr("Reimport mesh")).enabled(can_reimport).tooltip(tooltip).show(ui);
    if let Some(on) = reimport.value().copied()
        && can_reimport
    {
        config.reimport = on;
    }
}

/// PROJECT SETTINGS: the name, the normal map format, tangent space, the UV tiles and the import settings.
fn settings_rows(ui: &mut Ui, config: &mut ProjectConfig, facts: &ProjectFacts) {
    let name = config.draft_name.clone().unwrap_or_else(|| facts.name.clone());
    let name_help = tr("The name $project stands for in export file names. The project file keeps its own name.");
    Field::new(tr("Project name")).help(Help::Text(name_help.into())).show(ui, |ui, _| {
        if let Some(typed) = TextField::new(tr("Project name"), Bind::given(name.clone())).show(ui).value() {
            config.draft_name = Some(typed.clone());
        }
    });

    let shown_format = config.normal_format.unwrap_or(facts.normal_format);
    let formats = FORMAT_KEYS.map(|(format, _)| Entry::new(format, format_name(format)));
    let format_help = tr("Green channel convention of normal maps: OpenGL (Y+) or DirectX (Y-). Imported and exported normal maps follow it.");
    Field::new(tr("Normal map format")).help(Help::Text(format_help.into())).show(ui, |ui, _| {
        let picked = Select::new(tr("Normal map format"), Bind::given(shown_format), &formats).tooltip(tr(FORMAT_TOOLTIP)).show(ui);
        if let Some(format) = picked.value().copied() {
            config.normal_format = (format != facts.normal_format).then_some(format);
        }
    });
    tangent_space_field(ui);

    // Texture Set Settings owns UV tile changes
    TitleRow::new(tr("UV Tile settings (UDIMs)")).strength(HeaderStrength::Subheading).tooltip(tr("View the UV tiles assigned to each texture set")).show(ui);
    let tiles_hint = tr("Change the UV tiles of a texture set in Texture Set Settings");
    Text::new(tiles_hint).shade(Shade::Muted).show(ui);
    let tiles = facts.tiles_text();
    Checkbox::new(Bind::given(!facts.tiles.is_empty()))
        .label(tr("Use UV Tile workflow"))
        .enabled(false)
        .tooltip(TooltipSpec::new(tiles_hint).disabled_text(tiles.clone()))
        .description(tiles)
        .show(ui);
    uv_layout_radios(ui, false, tiles_hint.into());

    // Import settings matter only when a mesh will be read
    TitleRow::new(tr("Import settings")).strength(HeaderStrength::Subheading).show(ui);
    Checkbox::new(Bind::given(false))
        .label(tr("Import cameras"))
        .enabled(false)
        .tooltip(TooltipSpec::new(tr("Keep the cameras stored in the mesh file")).disabled_text(tr(NOT_AVAILABLE)))
        .show(ui);
    let importing = facts.importing(config);
    Checkbox::new(Bind::bound(&mut config.preserve))
        .label(tr("Preserve stroke positions on mesh"))
        .enabled(importing)
        .tooltip(tr("Painted strokes follow the surface when the new mesh's UVs differ"))
        .show(ui);
    auto_unwrap_field(ui);
}

#[cfg(test)]
mod tests {
    use super::mesh_command;

    #[test]
    fn the_import_setting_goes_to_the_command() {
        for preserve in [true, false] {
            let (command, params) = mesh_command(Some("/a/b.obj"), None, preserve).unwrap();

            assert_eq!((command, params["preserveStrokes"].as_bool()), ("file.changeMesh", Some(preserve)));

            let (command, params) = mesh_command(None, Some("/a/c.obj"), preserve).unwrap();

            assert_eq!((command, params["preserveStrokes"].as_bool(), params["path"].as_str()), ("file.reimportMesh", Some(preserve), Some("/a/c.obj")));
        }

        assert!(mesh_command(None, None, true).is_none(), "nothing to read");
    }
}
