//! The app's dialogs and the file actions that need a picker

use craft::ui::dialog::{
    CloseAnswer, CloseScope, DialogId, DialogResult, HeldOk, HoldsOk as _, HostedUnsavedChangesDialog, PromptChoice, StackDialog as _, StandardPrompt,
    UnsavedChangesDialog,
};
use craft::ui::patterns::form_dialogs::{AboutInfo, AboutLayout, AboutLink, Credits, HostedAbout};
#[cfg(not(target_arch = "wasm32"))]
use serde_json::json;

use crate::TextureCraftApp;
#[cfg(not(target_arch = "wasm32"))]
use crate::file_dialogs::Bound;
use crate::i18n::{tr, trf};
#[cfg(not(target_arch = "wasm32"))]
use crate::state::Mode;
#[cfg(not(target_arch = "wasm32"))]
use craft::host::PickRequest;

/// The app's windows and dialogs for one pass, before the dialog host runs.
pub(crate) fn show(app: &mut TextureCraftApp, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();

    if app.ui.windows.guide {
        egui::Window::new(tr("Documentation...")).open(&mut app.ui.windows.guide).show(&ctx, |ui| {
            ui.heading("TextureCraft");
            ui.label(tr("Create a project with a built-in mesh or import a model with UV coordinates."));
            ui.label(tr("In Painting mode, select a paint layer, choose a brush and paint directly on the model. Use the 2D view to inspect its texture."));
            ui.label(tr("Save the project to keep the mesh, layers and paint. Open the saved project from Files to continue editing."));
            ui.label(tr("Use Export textures to write the finished maps. The Shortcuts list in Help shows the current keyboard bindings."));
        });
    }
    // The windows wait while a project loads, so the status bar's Cancel stays reachable; they come back once it is
    // open or the load ended
    #[cfg(not(target_arch = "wasm32"))]
    if app.loading() {
        return;
    }

    crate::new_project_advanced::poll(app, &ctx);
    about_links(app, &ctx);
    crate::settings_window::show(app, ui);
    #[cfg(not(target_arch = "wasm32"))]
    {
        crate::project_config::poll(app, &ctx);
        crate::import_resources::show(app, ui);
        crate::resources_updater::show(app, ui);
        crate::autosave_recovery::show(app, ui);
    }
    crate::export_window::show(app, ui);
    crate::mesh_export_options::show(app, ui);
    #[cfg(target_arch = "wasm32")]
    export_mesh(app, ui);
    crate::pbr_import::poll(app);
    reset_ui(app);
    crate::named_layouts::show(app, ui);
    crate::generator_preview_window::show(app, ui);
}

/// Tells the Reset UI question apart from the app's other standard prompts on the dialog host.
const RESET_UI_PROMPT: &str = "reset-ui";

/// Window ▸ Reset UI asks first; a repeated ask while the question is open opens no second one.
pub(crate) fn ask_reset_ui(app: &mut TextureCraftApp, ctx: &egui::Context) {
    let prompt = StandardPrompt::custom(
        tr("Reset the panels, view settings and interface language to their defaults? Other preferences and shortcuts stay.").to_owned(),
    )
    .instance(RESET_UI_PROMPT)
    .title(tr("Reset UI").to_owned())
    .button(PromptChoice::Proceed, tr("Reset").to_owned())
    .button(PromptChoice::Cancel, tr("Cancel").to_owned());
    // From inside the pass, so the dialog holds the window from this pass
    let _ = app.framework_dialogs.open_unless_open_in(ctx, prompt);
}

/// Applies the Reset UI answer the dialog host kept from its last pass.
fn reset_ui(app: &mut TextureCraftApp) {
    // The host knows the question by the id its kind and instance give it
    let id: DialogId = StandardPrompt::custom(String::new()).instance(RESET_UI_PROMPT).id();
    if let Some(DialogResult::Ok(answer)) = app.framework_dialogs.take_by_id::<StandardPrompt>(id)
        && matches!(answer.choice, PromptChoice::Proceed)
    {
        app.ui.reset_ui();
    }
}

/// Help ▸ About.
pub(crate) fn open_about(app: &mut TextureCraftApp, ctx: &egui::Context) {
    let name = crate::os_window::name();
    let version = trf("Version {version}", &[("version", &crate::os_window::display_version())]);
    let blurb = format!(
        "{}\n{}",
        tr("3D texture painting: layers, masks, smart materials, mesh map baking and export."),
        tr("Free and open source (MIT OR Apache-2.0), written in Rust.")
    );
    // PLAN: HostedAbout titles the dialog from `app_name` with the framework's own words, so the app's translated
    // "About TextureCraft" title (and a Nightly window's "About {app}") has no place to go; the framework's About title
    // names the app the same way.
    let info = AboutInfo::new(name.to_string(), blurb, version)
        .community(AboutLink::new(tr("Join the ArtCraft community on Discord").to_owned(), "https://discord.gg/artcraft"))
        .links([AboutLink::new("getartcraft.com/apps/texturecraft".to_owned(), "https://getartcraft.com/apps/texturecraft")])
        .built_with(tr("Made by the ArtCraft team and community.").to_owned());
    let _ = app.framework_dialogs.open_unless_open_in(ctx, HostedAbout::new(info, Credits::default()).layout(AboutLayout::Column));
}

/// Opens the link the About dialog's user activated, and lets its answer go once it closed.
fn about_links(app: &mut TextureCraftApp, ctx: &egui::Context) {
    if let Some(url) = app.framework_dialogs.get_mut::<HostedAbout>().and_then(HostedAbout::take_link) {
        ctx.open_url(egui::OpenUrl::new_tab(url));
    }
    let _ = app.framework_dialogs.take::<HostedAbout>();
}

fn discard_replaced_prompt(app: &mut TextureCraftApp) {
    if app.prompt_project_id == app.session.project_id {
        return;
    }

    app.prompt_project_id = app.session.project_id;
    app.ui.windows.unsaved = None;
    app.ui.windows.bake_running = None;
    // The questions name the replaced project; they close at the host's next run as closed from outside
    if let Some(id) = app.framework_dialogs.get_mut::<HostedUnsavedChangesDialog>().map(|dialog| dialog.id()) {
        app.framework_dialogs.close_by_id(id);
    }
    crate::bake_running::close_prompt(app);
    #[cfg(not(target_arch = "wasm32"))]
    {
        app.saving_for_prompt = false;
        app.prompt_saved = false;
    }
}

/// Hold `then` (quitting, opening, creating or closing a project) behind the bake-running question, then the unsaved-changes one; false when it can go ahead now
pub(crate) fn ask_to_save(app: &mut TextureCraftApp, then: crate::state::Unsaved) -> bool {
    discard_replaced_prompt(app);
    if crate::bake_running::ask_to_stop(app, &then) {
        return true;
    }

    if app.session.modified {
        app.ui.windows.unsaved = Some(then);
    }

    app.session.modified
}

/// The close decision, which the runtime asks for when the root window was asked to close (it runs in `logic`,
/// also while the window is minimized): a close with unsaved changes waits on the dialog (`true`), and the runtime
/// brings the window back so it can be answered. A close nothing holds open goes ahead through the platform's own
/// quit.
pub(crate) fn close_requested(app: &mut TextureCraftApp) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    if app.paint_release.pending() {
        app.quit_after_stroke = Some(app.session.project_id);
        return true;
    }

    // An open stroke may contain unsaved changes
    if app.session.stroke_active()
        && let Err(error) = app.session.end_stroke()
    {
        app.toast(error.to_string(), true);
    }

    #[cfg(not(target_arch = "wasm32"))]
    app.cancel_load();

    let prompted = ask_to_save(app, crate::state::Unsaved::Quit);
    #[cfg(not(target_arch = "wasm32"))]
    if app.hold_close_for_save() {
        return true;
    }

    prompted
}

/// Quitting, opening, creating or closing a project with unsaved changes asks whether to save them first
/// (in the browser, Save downloads the project); a running bake asks first whether to stop it. Save is the question's
/// held reply: it starts the save, and the question closes with it only once that save wrote the changes. It runs
/// after the dialog host, so a reply acts in the pass that gives it; a question it opens shows from the next pass,
/// which it asks for.
pub(crate) fn unsaved(app: &mut TextureCraftApp, ctx: &egui::Context) {
    use crate::state::Unsaved;

    discard_replaced_prompt(app);
    crate::bake_running::show(app, ctx);

    // A question the host closed from outside (automation's cancel) answers Cancel; a replaced project's already
    // cleared `unsaved`, so its closing finds nothing pending below
    let answer = app.framework_dialogs.take::<HostedUnsavedChangesDialog>().map(|result| result.ok().map_or(CloseAnswer::Cancel, |answer| answer.answer));
    let Some(pending) = app.ui.windows.unsaved.clone() else {
        // The wait ended elsewhere (a save that let the close go on): the question goes with it
        if app.framework_dialogs.cancel::<HostedUnsavedChangesDialog>(ctx) {
            let _ = app.framework_dialogs.take::<HostedUnsavedChangesDialog>();
        }
        return;
    };

    match answer {
        Some(CloseAnswer::Cancel) => {
            cancel_prompt(app, &pending);
            return;
        }
        Some(CloseAnswer::DontSave) => {
            // The current document stays modified until its replacement, read on a worker, has opened
            #[cfg(not(target_arch = "wasm32"))]
            if matches!(pending, Unsaved::Open(_) | Unsaved::OpenDropped { .. } | Unsaved::Recover { .. } | Unsaved::CreateProject(_)) {
                finish_prompt(app, ctx, pending, false);
                return;
            }

            // Going ahead anyway: the changes are let go
            let discard_after_create = matches!(pending, Unsaved::CreateProject(_)) && app.session.modified;
            app.session.modified = false;
            finish_prompt(app, ctx, pending, discard_after_create);
            return;
        }
        Some(CloseAnswer::Save) if !app.session.modified => {
            finish_prompt(app, ctx, pending, false);
            return;
        }
        // A change that landed after the save keeps the question: it opens again below
        Some(CloseAnswer::Save) | None => {}
    }

    // The replies wait for any save the question did not start, as for its own
    #[cfg(not(target_arch = "wasm32"))]
    let (busy, saved_by_dialog) = (app.saving_for_prompt || app.save_job.is_some(), std::mem::take(&mut app.prompt_saved));
    #[cfg(target_arch = "wasm32")]
    let (busy, saved_by_dialog) = (false, false);

    if !app.framework_dialogs.is_open::<HostedUnsavedChangesDialog>() {
        let scope = if pending == Unsaved::Quit { CloseScope::Quit } else { CloseScope::Close };
        let question = UnsavedChangesDialog::new(scope, app.session.doc.project.name.clone());
        app.framework_dialogs.open(HostedUnsavedChangesDialog::new(question).held_ok());
        ctx.request_repaint();
    }

    let save_asked = {
        let Some(dialog) = app.framework_dialogs.get_mut::<HostedUnsavedChangesDialog>() else { return };
        dialog.hold(busy);
        let save_asked = dialog.take_ok().is_some();
        let waiting = matches!(dialog.held_state(), Some(HeldOk::Waiting));
        if waiting && saved_by_dialog {
            dialog.answer_ok(Ok(()));
        } else if waiting && !save_asked && !busy {
            // A cancelled picker, a refused start, a Save a Copy or a change after the save: the replies answer again
            dialog.withdraw_ok();
        }
        save_asked
    };
    if !save_asked {
        return;
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        app.saving_for_prompt = true;
        file_action(app, ctx, "file.save");
    }

    // The download is the save: it clears `modified` at once
    #[cfg(target_arch = "wasm32")]
    {
        file_action(app, ctx, "file.save");
        let saved = !app.session.modified;
        if let Some(dialog) = app.framework_dialogs.get_mut::<HostedUnsavedChangesDialog>() {
            if saved {
                dialog.answer_ok(Ok(()));
            } else {
                dialog.withdraw_ok();
            }
        }
    }
}

/// Cancel, Escape or the close action: the held action is dropped, and a quit waiting on a save with it.
fn cancel_prompt(app: &mut TextureCraftApp, pending: &crate::state::Unsaved) {
    app.ui.windows.unsaved = None;
    #[cfg(not(target_arch = "wasm32"))]
    {
        app.saving_for_prompt = false;
        if *pending == crate::state::Unsaved::Quit {
            app.cancel_close_after_save();
        }
    }
    #[cfg(target_arch = "wasm32")]
    let _ = pending;
}

/// Runs the action the question held, once its changes are saved or let go.
fn finish_prompt(app: &mut TextureCraftApp, ctx: &egui::Context, pending: crate::state::Unsaved, discard_after_create: bool) {
    app.ui.windows.unsaved = None;
    go_ahead(app, ctx, pending, discard_after_create);
}

/// Quit, open, create or close; `discard_after_create` re-marks the project modified if creating fails
pub(crate) fn go_ahead(app: &mut TextureCraftApp, ctx: &egui::Context, pending: crate::state::Unsaved, discard_after_create: bool) {
    use crate::state::Unsaved;

    match pending {
        Unsaved::Quit => app.close_after_quit_prompt(ctx),
        Unsaved::Command(id) => crate::menus::invoke(app, ctx, &id),
        Unsaved::CreateProject(opening_id) => {
            if !crate::new_project_advanced::finish_create(app, ctx, opening_id) && discard_after_create {
                app.session.modified = true;
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        Unsaved::Open(path) => open_project(app, &path, Default::default()),
        #[cfg(not(target_arch = "wasm32"))]
        Unsaved::OpenDropped { path, remaining } => open_project(app, &path, std::sync::Arc::unwrap_or_clone(remaining)),
        #[cfg(not(target_arch = "wasm32"))]
        Unsaved::Recover { copy, version } => finish_recovery_open(app, &copy, version),
        Unsaved::Load(name, bytes) => crate::web_files::load(app, &name, std::sync::Arc::unwrap_or_clone(bytes)),
    }
}

/// Browser File › Export Mesh: pick the download format
#[cfg(target_arch = "wasm32")]
fn export_mesh(app: &mut TextureCraftApp, ui: &mut egui::Ui) {
    use craft::ui::buttons::Button;
    use craft::ui::contract::{Bind, Props as _, Show as _, ShowContainer as _, Sizing, TooltipSpec};
    use craft::ui::dialog::Dialog;
    use craft::ui::display::Text;
    use craft::ui::style::TypeRole;

    if !app.ui.windows.export_mesh {
        return;
    }

    let formats = [
        ("glb", "glTF binary (.glb)", tr("Textures embedded; for game engines and most viewers")),
        ("usdz", "USDZ (.usdz)", tr("Textures packaged; for USD tools and AR Quick Look")),
        ("obj", "Wavefront OBJ (.obj)", tr("Geometry and UVs only")),
    ];
    let mut picked = None;
    Dialog::new(tr("Export Mesh").to_owned()).opened(Bind::bound(&mut app.ui.windows.export_mesh)).show(ui, |ui, _| {
        Text::new(tr("Download as").to_owned()).role(TypeRole::Caption).show(ui);
        for (extension, label, hint) in formats {
            if Button::new(label.to_owned()).sizing(Sizing::FillWidth).tooltip(TooltipSpec::new(hint.to_owned())).show(ui).clicked() {
                picked = Some(extension);
            }
        }
    });

    if let Some(extension) = picked {
        crate::web_files::export_mesh(app, extension);
        app.ui.windows.export_mesh = false;
    }
}

// ---------------------------------------------------------------------------------------------
// Files (wired to texturecraft-formats once it lands)

pub fn file_dialogs_available() -> bool {
    cfg!(not(target_arch = "wasm32"))
}

/// Remember a project path in File ▸ Recent projects.
pub fn remember(app: &mut TextureCraftApp, path: &str) {
    app.ui.recent.retain(|p| p != path);
    app.ui.recent.insert(0, path.to_string());
    app.ui.trim_recent();
}

// PLAN: the `ask_file(PickRequest, ..)` calls below code against chrome-w16's ch.A14 `ask_file`; the tree still holds the `FileDialog` form until chrome-w16 lands
/// Start a save picker in its library folder when available.
#[cfg(not(target_arch = "wasm32"))]
fn in_save_folder(app: &mut TextureCraftApp, request: PickRequest, dir: std::path::PathBuf) -> PickRequest {
    // Native pickers need an existing initial folder, but a different destination can still be writable
    match std::fs::create_dir_all(&dir) {
        Ok(()) => request.directory(dir),
        Err(error) => {
            app.session.log.warn(texturecraft_engine::log::LIBRARY_SOURCE, format!("Cannot open save folder {}: {error}", dir.display()));
            request
        }
    }
}

/// Window › Save UI Layout › Painting / Rendering / Baking mode: the panels, windows and view
/// settings as that mode shows them, as a JSON file.
#[cfg(not(target_arch = "wasm32"))]
pub fn save_layout(app: &mut TextureCraftApp, mode: crate::state::Mode) {
    let dir = crate::user_dir("layouts");
    let name = match mode {
        Mode::Painting => "painting-mode.json",
        Mode::Rendering => "rendering-mode.json",
        Mode::Baking => "baking-mode.json",
    };
    let request = in_save_folder(app, PickRequest::save("layout").file_name(name).filter(tr("UI layout"), &["json"]), dir);
    app.ask_file(request, Bound::App, move |app, paths| {
        let Some(path) = paths.first() else { return };

        let layout = crate::mode_layout::ModeLayout::of(&app.ui, mode);
        let result = serde_json::to_vec_pretty(&layout)
            .map_err(|error| error.to_string())
            .and_then(|bytes| texturecraft_engine::formats::write_atomic(path, &bytes).map_err(|error| error.to_string()))
            .map(|_| trf("Saved UI layout {path}", &[("path", &path.display())]));
        match result {
            Ok(msg) => app.toast(msg, false),
            Err(e) => app.toast(trf("UI layout: {error}", &[("error", &e)]), true),
        }
    });
}

/// Window › Load UI Layout: read a layout file saved by Save UI Layout.
#[cfg(not(target_arch = "wasm32"))]
pub fn load_layout(app: &mut TextureCraftApp) {
    let dir = crate::user_dir("layouts");
    let request = PickRequest::open("layout").title(tr("Select a UI layout file.")).filter(tr("UI layout"), &["json"]).directory(dir);
    app.ask_file(request, Bound::App, move |app, paths| {
        let Some(path) = paths.first() else { return };
        let result = std::fs::read(path).map_err(|e| e.to_string()).and_then(|bytes| crate::mode_layout::ModeLayout::read(&bytes)).map(|layout| {
            layout.apply(&mut app.ui);
            trf("Loaded UI layout {path}", &[("path", &path.display())])
        });
        match result {
            Ok(msg) => app.toast(msg, false),
            Err(e) => app.toast(trf("UI layout: {error}", &[("error", &e)]), true),
        }
    });
}

#[cfg(not(target_arch = "wasm32"))]
/// The template name a chosen file name stands for: only a trailing ".json" is dropped, so
/// "Metal v1.2" stays whole
pub(crate) fn template_name_of(file_name: &str) -> &str {
    match file_name.len().checked_sub(5) {
        Some(at) if file_name.is_char_boundary(at) && file_name[at..].eq_ignore_ascii_case(".json") => &file_name[..at],
        _ => file_name,
    }
}

/// File > More save options > Save as template...: the project's settings as a template in the
/// user templates folder. It saves without a confirmation and shows up in New project at once.
#[cfg(not(target_arch = "wasm32"))]
pub fn save_as_template(app: &mut TextureCraftApp) {
    let dir = app.session.templates.dir.clone().unwrap_or_else(|| crate::user_dir("templates"));
    let request = in_save_folder(app, PickRequest::save("template").title(tr("Save template")).filter(tr("Project template"), &["json"]), dir);
    app.ask_file(request, Bound::Project, |app, paths| {
        let Some(path) = paths.first() else { return };

        let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
            app.toast(tr("The template file name must be valid text"), true);
            return;
        };

        let name = template_name_of(file_name);
        let path = if name == file_name { path.with_file_name(format!("{file_name}.json")) } else { path.clone() };
        if let Some(path) = path.to_str() {
            app.run("project.template.save", json!({"name": name, "path": path}));
        } else {
            app.toast(tr("The template path must be valid text"), true);
        }
    });
}

#[cfg(target_arch = "wasm32")]
pub fn save_as_template(app: &mut TextureCraftApp) {
    app.toast(tr("Saving templates to files is available in the desktop app"), false);
}

/// The browser has no file paths; layouts persist with the rest of the UI state.
#[cfg(target_arch = "wasm32")]
pub fn save_layout(app: &mut TextureCraftApp, _mode: crate::state::Mode) {
    app.toast(tr("Saving UI layouts to files is available in the desktop app"), false);
}

#[cfg(target_arch = "wasm32")]
pub fn load_layout(app: &mut TextureCraftApp) {
    app.toast(tr("Saving UI layouts to files is available in the desktop app"), false);
}

/// The extension of MaterialX documents (`file.importMaterialX`)
#[cfg(not(target_arch = "wasm32"))]
pub(crate) const MATERIALX_EXT: &str = "mtlx";

/// Add the MaterialX material at `path` as a layer, logging what it could not read. Returns whether it was added.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn import_materialx(app: &mut TextureCraftApp, path: &str) -> bool {
    let Some(result) = app.run("file.importMaterialX", json!({"path": path})) else { return false };

    let name = result["material"].as_str().unwrap_or_default();
    for warning in result["warnings"].as_array().into_iter().flatten().filter_map(serde_json::Value::as_str) {
        app.session.log.warn(texturecraft_engine::log::LIBRARY_SOURCE, format!("MaterialX {name}: {warning}"));
    }
    app.toast(trf("Imported {name}", &[("name", &name)]), false);
    app.ui.dock.focus(crate::docking::Panel::Layers);
    true
}

/// File menu actions that need dialogs. Returns true when handled.
#[cfg(not(target_arch = "wasm32"))]
pub fn file_action(app: &mut TextureCraftApp, ctx: &egui::Context, id: &str) -> bool {
    match id {
        "file.open" => {
            let request = PickRequest::open("project").filter(tr("TextureCraft project or mesh"), crate::web_files::OPEN_EXTS);
            app.ask_file(request, Bound::App, open_picked);
            true
        }
        "project.sample" => {
            let request =
                PickRequest::open("project").title(tr("Open Sample Project")).filter(tr("TextureCraft project"), &[texturecraft_engine::core::PROJECT_EXT]);
            let request = match crate::sample_project::install(&app.samples_folder) {
                Ok(()) => request.directory(app.samples_folder.clone()),
                Err(error) => {
                    app.toast(trf("Could not prepare the sample project: {error}", &[("error", &error)]), true);
                    request
                }
            };
            app.ask_file(request, Bound::App, open_picked);
            true
        }
        "file.save" | "file.saveAs" => {
            if id == "file.save"
                && let Some(path) = app.session.path.clone()
            {
                if !app.start_save(&path, true, app.saving_for_prompt, false) {
                    app.saving_for_prompt = false;
                }
            } else {
                ask_save_project(app, "file.saveAs");
            }
            true
        }
        "file.saveCopy" => {
            ask_save_project(app, "file.saveCopy");
            true
        }
        "material.load" => {
            let request = PickRequest::open_many("material").filter(tr("Materials"), crate::web_files::MATERIAL_EXTS);
            app.ask_file(request, Bound::Project, |app, paths| {
                for path in paths {
                    app.run("material.load", json!({"path": path.display().to_string()}));
                }
            });
            true
        }
        "file.importResources" | "resource.import" => {
            // PLAN: assumed assets-w9's `import_resources::open(app: &mut TextureCraftApp, ctx: &egui::Context)`; the tree still holds the one-argument form until assets-w9 lands
            crate::import_resources::open(app, ctx);
            true
        }
        "file.importMaterialX" => {
            app.ask_file(PickRequest::open("material").filter(tr("MaterialX materials"), &[MATERIALX_EXT]), Bound::Project, |app, paths| {
                if let Some(path) = paths.first() {
                    import_materialx(app, &path.display().to_string());
                }
            });
            true
        }
        "file.importPbrFolder" => {
            crate::pbr_import::pick(app);
            true
        }
        "file.exportMesh" => {
            let name = format!("{}.obj", texturecraft_engine::formats::export::sanitize_file_stem(&app.session.doc.project.name));
            let request = PickRequest::save("export-mesh")
                .filter(tr("Wavefront OBJ with MTL, textures alongside"), &["obj"])
                .filter(tr("glTF binary with textures"), &["glb"])
                .filter(tr("USDZ with textures"), &["usdz"])
                .filter(tr("USD text, textures alongside"), &["usda"])
                .filter(tr("USD binary, textures alongside"), &["usdc"])
                .file_name(name);
            app.ask_file(request, Bound::Project, |app, paths| {
                if let Some(path) = paths.first()
                    && let Some(result) =
                        app.run("file.exportMesh", json!({"path": path.display().to_string(), "recomputeNormals": app.ui.mesh_recompute_normals}))
                {
                    let saved_path = result["path"].as_str().unwrap_or_default();
                    app.toast(trf("Exported mesh to {path}", &[("path", &saved_path)]), false);
                }
            });
            true
        }
        "file.reimportMesh" => {
            // Ask for a replacement only when the mesh source is missing
            if let Some(path) = app.session.remembered_mesh_path().map(str::to_string) {
                reimport_mesh(app, path);
                return true;
            }

            let request = PickRequest::open("mesh").filter(tr("3D meshes"), &texturecraft_engine::formats::mesh_import::MESH_EXTENSIONS);
            app.ask_file(request, Bound::Project, |app, paths| {
                if let Some(path) = paths.first() {
                    reimport_mesh(app, path.display().to_string());
                }
            });
            true
        }
        _ => false,
    }
}

/// Opens the project or mesh a file dialog picked
#[cfg(not(target_arch = "wasm32"))]
fn open_picked(app: &mut TextureCraftApp, paths: Vec<std::path::PathBuf>) {
    if let Some(path) = paths.first() {
        open_path(app, &path.display().to_string());
    }
}

/// Asks where to save the project and starts the save with the answer. Each caller is its own dialog
/// request, so Save As and Save a Copy queue separately.
#[cfg(not(target_arch = "wasm32"))]
#[track_caller]
fn ask_save_project(app: &mut TextureCraftApp, cmd: &'static str) {
    let name = crate::web_files::project_file_name(app);
    let request = PickRequest::save("project").filter(tr("TextureCraft project"), &[texturecraft_engine::core::PROJECT_EXT]).file_name(name);

    // Saving a copy cannot satisfy the unsaved-changes prompt
    let for_prompt = app.saving_for_prompt && cmd == "file.saveAs";
    let project_id = app.session.project_id;
    let asked = app.ask_file(request, Bound::Project, move |app, paths| {
        let for_prompt = for_prompt && app.saving_for_prompt && app.session.project_id == project_id;
        let started = paths.first().is_some_and(|p| app.start_save(&p.display().to_string(), cmd != "file.saveCopy", for_prompt, true));

        // A canceled picker or failed start lets the prompt retry
        if for_prompt && !started {
            app.saving_for_prompt = false;
        }
    });

    // Keep the buttons usable if the picker was already queued
    if for_prompt && !asked {
        app.saving_for_prompt = false;
    }
}

/// Reimport the mesh; painted strokes follow the surface when the new mesh's UVs differ.
#[cfg(not(target_arch = "wasm32"))]
fn reimport_mesh(app: &mut TextureCraftApp, path: String) {
    app.run("file.reimportMesh", json!({"path": path, "preserveStrokes": true}));
}

/// Open a project or mesh by path (menus, Recent projects, drag and drop).
#[cfg(not(target_arch = "wasm32"))]
pub fn open_path(app: &mut TextureCraftApp, path: &str) {
    if app.loading() {
        app.toast(tr("A project is already loading"), true);
        return;
    }

    if ask_to_save(app, crate::state::Unsaved::Open(path.into())) {
        return;
    }

    open_project(app, path, Default::default());
}

/// Open a path from a drop, keeping the rest of that drop with its request.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn open_dropped_path(app: &mut TextureCraftApp, path: String, remaining: std::collections::VecDeque<std::path::PathBuf>) {
    if remaining.is_empty() {
        open_path(app, &path);
        return;
    }

    let remaining = std::sync::Arc::new(remaining);
    let pending = crate::state::Unsaved::OpenDropped { path: path.clone(), remaining: remaining.clone() };
    if !ask_to_save(app, pending) {
        open_project(app, &path, std::sync::Arc::unwrap_or_clone(remaining));
    }
}

/// Open a checked recovery selection, or keep it for revalidation after the save prompt
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn recover_path(app: &mut TextureCraftApp, copy: texturecraft_engine::autosave_cmds::AutosaveCopy, version: u64) {
    let copy = std::sync::Arc::new(copy);
    if ask_to_save(app, crate::state::Unsaved::Recover { copy: std::sync::Arc::clone(&copy), version }) {
        return;
    }

    finish_recovery_open(app, &copy, version);
}

#[cfg(not(target_arch = "wasm32"))]
fn finish_recovery_open(app: &mut TextureCraftApp, copy: &texturecraft_engine::autosave_cmds::AutosaveCopy, version: u64) {
    let claim = match texturecraft_engine::copy_claim::CopyClaim::take(std::path::Path::new(&copy.path)) {
        Ok(Some(claim)) => claim,
        Ok(None) => {
            app.toast(tr("The autosave copy is in use. Try again."), true);
            app.recovery_failed(&copy.path);
            return;
        }
        Err(error) => {
            app.toast(trf("Could not read the autosave copy: {error}", &[("error", &error)]), true);
            app.recovery_failed(&copy.path);
            return;
        }
    };

    if crate::autosave_recovery::checked_version(app, copy, Some(version)).is_some() && !app.start_recovery_load(&copy.path, claim) {
        app.recovery_failed(&copy.path);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn open_project(app: &mut TextureCraftApp, path: &str, remaining: std::collections::VecDeque<std::path::PathBuf>) {
    let after = crate::background_load::AfterLoad::Open { path: path.into() };
    if !app.start_load(json!({"path": path}), after, remaining) {
        app.recovery_failed(path);
    }
}

/// In the browser, Open and Import use the file picker and Save downloads the project.
#[cfg(target_arch = "wasm32")]
pub fn file_action(app: &mut TextureCraftApp, _ctx: &egui::Context, id: &str) -> bool {
    // PLAN: assumed chrome-w16's `web_files::{open, open_sample_project, import_images, import_material}(app: &mut TextureCraftApp)` (ch.A14 `ask_contents`)
    match id {
        "file.open" => crate::web_files::open(app),
        "project.sample" => crate::web_files::open_sample_project(app),
        "file.importResources" | "resource.import" => crate::web_files::import_images(app),
        "material.load" => crate::web_files::import_material(app),
        "file.save" | "file.saveAs" | "file.saveCopy" => crate::web_files::save_project(app),
        "file.exportMesh" => app.ui.windows.export_mesh = true,
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_template_name_keeps_dots_and_loses_only_json() {
        assert_eq!(super::template_name_of("Metal v1.2.json"), "Metal v1.2");
        assert_eq!(super::template_name_of("Metal v1.2"), "Metal v1.2");
        assert_eq!(super::template_name_of("wood.2k.JSON"), "wood.2k");
        assert_eq!(super::template_name_of("plain"), "plain");
    }

    use egui::vec2;
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT as _, Queryable as _};

    use super::*;
    use crate::state::Unsaved;

    /// The question's replies, by the framework's words
    const REPLIES: [&str; 3] = ["Save", "Don't Save", "Cancel"];

    fn harness() -> Harness<'static, TextureCraftApp> {
        let session = texturecraft_engine::sample_session(256, 64).unwrap();
        let mut h = Harness::builder()
            .with_size(vec2(1600.0, 960.0))
            .with_context_setup(crate::framework::install_headless)
            .build_eframe(|cc| TextureCraftApp::new(cc, session));

        // Match English labels independently of the system locale
        h.state_mut().ui.prefs.language = "en".into();
        h.run_steps(2);
        h
    }

    /// The file picker waiting now is answered as cancelled
    fn cancel_pending_pick(h: &mut Harness<'static, TextureCraftApp>) {
        assert!(h.state().framework_host.files().pending_pick().is_some(), "a picker waits to be answered");
        let ctx = h.ctx.clone();
        let reply = crate::control::handle(h.state_mut(), &ctx, "ui.pick", &json!({"cancel": true}));
        assert!(reply.get("error").is_none(), "{reply}");
    }

    #[test]
    fn a_canceled_save_dialog_does_not_answer_the_prompt() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();
        let app = h.state_mut();
        app.ui.windows.unsaved = Some(Unsaved::Quit);

        // A script saved the project while the dialog was open
        app.session.modified = false;
        app.saving_for_prompt = true;
        ask_save_project(app, "file.saveAs");
        cancel_pending_pick(&mut h);
        h.run_steps(3);
        assert_eq!(h.state().ui.windows.unsaved, Some(Unsaved::Quit), "the prompt still waits for an answer");
    }

    #[test]
    fn the_prompts_buttons_wait_for_its_save_dialog() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();
        let app = h.state_mut();
        app.ui.windows.unsaved = Some(Unsaved::Quit);
        app.session.modified = true;
        h.run_steps(2);
        for label in REPLIES {
            assert!(!h.get_by_role_and_label(egui::Role::Button, label).accesskit_node().is_disabled(), "{label} answers while no save runs");
        }
        h.state_mut().saving_for_prompt = true;
        h.run_steps(2);
        for label in REPLIES {
            assert!(h.get_by_role_and_label(egui::Role::Button, label).accesskit_node().is_disabled(), "{label} waits for the save");
        }
        h.state_mut().saving_for_prompt = false;
        h.run_steps(2);
        for label in REPLIES {
            assert!(!h.get_by_role_and_label(egui::Role::Button, label).accesskit_node().is_disabled(), "{label} answers again");
        }
    }

    #[test]
    fn a_save_a_copy_answer_does_not_end_the_prompts_wait() {
        // The harness draws the UI, and the i18n tests switch the process-wide language to ones its fonts cannot draw
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();
        let app = h.state_mut();
        app.saving_for_prompt = true;
        ask_save_project(app, "file.saveCopy");
        cancel_pending_pick(&mut h);
        h.run_steps(3);
        assert!(h.state().saving_for_prompt, "only the prompt's own Save As ends the wait");
    }

    #[test]
    fn a_save_as_already_on_its_way_ends_the_prompts_wait() {
        // The harness draws the UI, and the i18n tests switch the process-wide language to ones its fonts cannot draw
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();
        let app = h.state_mut();

        // One call site, as File › Save As and the prompt's Save share one
        for waiting in [false, true] {
            app.saving_for_prompt = waiting;
            ask_save_project(app, "file.saveAs");
        }
        assert!(app.framework_host.files().pending_pick().is_some(), "the first picker still waits");
        assert!(!app.saving_for_prompt, "the prompt's buttons work again");
    }

    /// A change that lands after the Save dialog saved (a bake finishing that frame) keeps the
    /// question open with buttons that still answer.
    #[test]
    fn a_change_after_the_dialog_saved_leaves_the_prompt_usable() {
        // The harness keeps the process-wide language at English while this asserts on labels
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();
        let app = h.state_mut();
        app.ui.windows.unsaved = Some(Unsaved::Quit);
        app.session.modified = true;
        app.prompt_saved = true;
        h.run_steps(2);
        assert_eq!(h.state().ui.windows.unsaved, Some(Unsaved::Quit), "the project has unsaved changes again");
        assert!(!h.state().saving_for_prompt);
        h.get_by_role_and_label(egui::Role::Button, "Cancel").click();
        h.run_steps(2);
        assert!(h.state().ui.windows.unsaved.is_none());
    }
}

#[cfg(test)]
mod account_tests {
    use super::*;
    #[test]
    fn account_file_menu_preserves_the_dirty_project_until_the_host_acts() {
        use std::{cell::RefCell, rc::Rc};

        use crate::AccountProjectRequest as Request;

        let context = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(context.clone());
        let session =
            texturecraft_engine::Session::new_project("Painted", texturecraft_engine::geom::primitives::cube(1.0).unwrap(), "builtin:cube", None, 128).unwrap();
        let project = session.project_id;
        let requests = Rc::new(RefCell::new(Vec::new()));
        let received = requests.clone();
        let mut app = TextureCraftApp::new_for_account(&cc, session, move |request| {
            received.borrow_mut().push(request);
            Ok(())
        });
        app.run("layer.add.paint", json!({"name": "Account paint layer"})).unwrap();
        for command in ["file.open", "file.save", "file.saveAs", "project.sample", "file.close"] {
            crate::menus::invoke(&mut app, &context, command);
        }
        assert_eq!(*requests.borrow(), [Request::Open, Request::Save, Request::SaveAs, Request::Sample, Request::Close]);
        assert!(app.run("file.close", json!({})).is_none());
        assert_eq!(app.session.project_id, project);
        assert!(app.session.modified && app.session.path.is_none());
        assert!(app.ui.windows.unsaved.is_none());
    }
}
