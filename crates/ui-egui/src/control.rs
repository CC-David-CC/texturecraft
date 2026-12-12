//! The JSON control channel: agents drive the running app with the same commands as the menus,
//! inspect session and UI state, invoke menu items, paint strokes and take screenshots.
//!
//! Methods (params as JSON objects):
//! - `command.run {id, params?}`: run an engine command (programmatic: never opens a dialog).
//! - `command.list {filter?}`: every command with params docs and enabled state.
//! - `session.inspect`: project, texture sets, layer stack, tool, camera, display, history.
//! - `ui.inspect`: the UI state (panels, windows, mode, layout, viewport rect, who draws the title bar).
//! - `ui.menu.list`: the menu catalog with ids, shortcuts and whether each is live.
//! - `ui.menu.invoke {id}`: behave like a menu click (may open a window; `ui.resetUi` asks first).
//!   `{id: "ui.layout.apply", name}` switches to the saved panel layout `name` (an error when there is none).
//! - `ui.reset`: reset the panels, view settings and interface language at once, without the question the menu asks.
//! - `ui.set {...}`: merge fields into the UI state (e.g. `{"layout":"Only3D"}`).
//! - `viewport.screenshot {view?: "3d"|"2d"}`: PNG of a viewport, base64.
//! - `ui.screenshot`: PNG of the whole window (replies after the next frame).
//!
//! Requests from agents (the ArtCraft Launcher's switch, [`crate::agents`]) also have
//! `agent.folders` and the file tools' methods (`project.open`, `project.save`, `mesh.import`, ...),
//! which open and save files only below the agent folders; host paths, menu items that write the
//! project's own file and preference changes are refused for them ([`handle_agent`]).

use std::sync::mpsc::{Receiver, Sender, channel};

use base64::Engine as _;
use serde_json::{Value, json};

use crate::TextureCraftApp;
use crate::state::Prefs;

pub struct ControlRequest {
    pub method: String,
    pub params: Value,
    pub reply: Sender<Value>,
    /// An agent's request (the open window's agent link) and the folders it is held to; `None` for
    /// the person's own `--control` channel.
    #[cfg(not(target_arch = "wasm32"))]
    pub agent: Option<std::sync::Arc<crate::agents::AgentScope>>,
}

impl ControlRequest {
    pub fn new(method: String, params: Value) -> (ControlRequest, Receiver<Value>) {
        let (tx, rx) = channel();
        (
            ControlRequest {
                method,
                params,
                reply: tx,
                #[cfg(not(target_arch = "wasm32"))]
                agent: None,
            },
            rx,
        )
    }

    /// An agent's request, held to the folders of `scope`.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn for_agent(method: String, params: Value, reply: Sender<Value>, scope: std::sync::Arc<crate::agents::AgentScope>) -> ControlRequest {
        ControlRequest { method, params, reply, agent: Some(scope) }
    }
}

fn ok(result: Value) -> Value {
    let mut reply = json!({ "ok": true });
    reply["result"] = result;
    reply
}

fn err(e: impl std::fmt::Display) -> Value {
    json!({ "ok": false, "error": e.to_string() })
}

pub fn poll(app: &mut TextureCraftApp, ctx: &egui::Context) {
    // The `--control` channel and the agent link's server (the ArtCraft Launcher's switch) feed the
    // same method table.
    let own: Vec<ControlRequest> = app.control.as_ref().map(|rx| rx.try_iter().collect()).unwrap_or_default();
    let reqs: Vec<ControlRequest> = own.into_iter().chain(agent_requests(app, ctx)).collect();
    for r in reqs {
        #[cfg(not(target_arch = "wasm32"))]
        let fit = r.agent.is_some();
        #[cfg(target_arch = "wasm32")]
        let fit = false;
        if r.method == "ui.screenshot" {
            // Reply after the next frame is captured
            let reply = r.reply;
            let repaint = ctx.clone();
            let callback = egui::ScreenshotCallback::new(move |img| {
                let answer = encode_png(img.size[0] as u32, img.size[1] as u32, img.pixels.iter().flat_map(|c| c.to_array()).collect())
                    .ok_or_else(|| "could not encode the screenshot".to_string())
                    .and_then(|(w, h, png)| png_reply(w, h, png, fit))
                    .map_or_else(err, ok);
                let _ = reply.send(answer);
                repaint.request_repaint();
            });
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(callback));
            ctx.request_repaint();
            continue;
        }

        #[cfg(not(target_arch = "wasm32"))]
        let reply = match &r.agent {
            Some(scope) => handle_agent(app, ctx, &r.method, &r.params, scope),
            None => handle(app, ctx, &r.method, &r.params),
        };
        #[cfg(target_arch = "wasm32")]
        let reply = handle(app, ctx, &r.method, &r.params);
        let _ = r.reply.send(reply);
        ctx.request_repaint();
    }
}

/// A screenshot reply: `{width, height, png}` with the PNG in base64. `fit` downscales it to the
/// size an agent's reply may have (the agent link's server sends at most 8 MiB per reply).
fn png_reply(w: u32, h: u32, png: Vec<u8>, fit: bool) -> Result<Value, String> {
    #[cfg(not(target_arch = "wasm32"))]
    let (w, h, png) = if fit {
        use texturecraft_automation::budgets::{MAX_PNG_SIDE, fit_png};
        let png = fit_png(png, MAX_PNG_SIDE).map_err(|e| e.to_string())?;
        // The size from the refit PNG's header (IHDR: width and height, big-endian, at bytes 16 and 20)
        let at = |i: usize| png.get(i..i + 4).and_then(|b| b.try_into().ok()).map(u32::from_be_bytes);
        (at(16).unwrap_or(w), at(20).unwrap_or(h), png)
    } else {
        (w, h, png)
    };
    #[cfg(target_arch = "wasm32")]
    let _ = fit;
    Ok(json!({ "width": w, "height": h, "png": base64::engine::general_purpose::STANDARD.encode(png) }))
}

/// The file tools' methods: an agent opens and saves files only below its agent folders.
#[cfg(not(target_arch = "wasm32"))]
const AGENT_FILE_METHODS: [&str; 10] = [
    "project.open",
    "project.save",
    "mesh.import",
    "mesh.reimport",
    "mesh.export",
    "bake.mesh.add",
    "resource.import",
    "material.save",
    "material.load",
    "textures.export",
];

/// Commands that replace or close the open project.
#[cfg(not(target_arch = "wasm32"))]
const REPLACES_PROJECT: [&str; 3] = ["file.close", "project.new", "project.sample"];

/// Menu items that write the project's own file without asking where.
#[cfg(not(target_arch = "wasm32"))]
const WRITES_OWN_FILE: [&str; 2] = ["file.save", "ui.saveReduced"];

/// Commands that write, rename or remove files in the person's libraries (brush presets, export
/// presets, project templates), which are outside the agent folders.
#[cfg(not(target_arch = "wasm32"))]
const WRITES_LIBRARY: [&str; 6] =
    ["brush.preset.store", "brush.preset.rename", "brush.preset.delete", "export.preset.save", "export.preset.remove", "project.template.save"];

/// Why an agent may not change the person's libraries.
#[cfg(not(target_arch = "wasm32"))]
fn library_refusal(id: &str) -> Value {
    err(format!("`{id}` changes files in the person's libraries, outside the agent folders: ask the person to do it"))
}

/// Why an agent may not replace the open project now.
#[cfg(not(target_arch = "wasm32"))]
const UNSAVED: &str = "the open project has unsaved changes, which this would discard: save it first (project_save), or ask the person to save or close it";

/// An agent's request: the agent folders' file tools, and the methods every caller has with what
/// could reach files outside the agent folders refused. The person's own `--control` channel is
/// [`handle`].
#[cfg(not(target_arch = "wasm32"))]
pub fn handle_agent(app: &mut TextureCraftApp, ctx: &egui::Context, method: &str, params: &Value, scope: &crate::agents::AgentScope) -> Value {
    let id = params.get("id").and_then(Value::as_str).unwrap_or_default();
    match method {
        texturecraft_automation::agents::FOLDERS_METHOD => ok(texturecraft_automation::agents::folders_answer(&scope.workspace)),
        m if AGENT_FILE_METHODS.contains(&m) => agent_files(app, m, params, scope).map_or_else(err, ok),
        "command.run" => {
            if let Err(e) = texturecraft_automation::workspace::authorize_command(id, params.get("params").unwrap_or(&Value::Null)) {
                return err(e);
            }

            if WRITES_LIBRARY.contains(&id) {
                return library_refusal(id);
            }

            if REPLACES_PROJECT.contains(&id) && app.session.modified {
                return err(UNSAVED);
            }

            handle(app, ctx, method, params)
        }
        "ui.menu.invoke" if WRITES_LIBRARY.contains(&id) => library_refusal(id),
        "ui.menu.invoke" if REPLACES_PROJECT.contains(&id) && app.session.modified => err(UNSAVED),
        "ui.menu.invoke" if WRITES_OWN_FILE.contains(&id) => {
            err(format!("`{id}` writes the project's own file, which may be outside the agent folders: use project_save (agent_folders names the folders)"))
        }
        "ui.set" if params.get("prefs").is_some() => err("agents can't change preferences: they name folders on this computer (data folder, libraries, cache)"),
        "viewport.screenshot" => {
            let view = if params.get("view").and_then(Value::as_str) == Some("2d") { crate::viewport::VIEW_2D } else { crate::viewport::VIEW_3D };
            match screenshot(app, view) {
                Some((w, h, png)) => png_reply(w, h, png, true).map_or_else(err, ok),
                None => err("no rendered view to capture yet"),
            }
        }
        _ => handle(app, ctx, method, params),
    }
}

/// A file tool's method on the window's project, with file access only below the agent folders:
/// the headless session's own code ([`texturecraft_automation::Headless`]) runs on the window's
/// session for this one request.
#[cfg(not(target_arch = "wasm32"))]
fn agent_files(app: &mut TextureCraftApp, method: &str, params: &Value, scope: &crate::agents::AgentScope) -> Result<Value, String> {
    let replaces = matches!(method, "project.open" | "mesh.import");
    if replaces && app.session.modified {
        return Err(UNSAVED.into());
    }

    if app.save_job.is_some() && method == "project.save" {
        return Err("A manual project save is already running".into());
    }

    let workspace = &scope.workspace;
    let mut params = params.clone();
    // The project's own file, when it is in the write folder.
    if method == "project.save" && params.get("path").is_none_or(Value::is_null) {
        let own = app.session.path.clone().ok_or("the project has no file yet: give `path`, relative to the write folder (agent_folders)")?;
        let rel = relative_in(workspace.write_folder(), std::path::Path::new(&own))
            .ok_or("the project's own file is outside the folder agents can save to: give `path`, relative to the write folder (agent_folders)")?;
        params["path"] = json!(rel);
    }
    let path_before = app.session.path.clone();
    let closed = texturecraft_engine::Session::closed().map_err(|e| e.to_string())?;
    let session = std::mem::replace(&mut app.session, closed);
    let mut headless = texturecraft_automation::Headless::confined(session, workspace.clone());
    let result = headless.handle(method, &params);
    app.session = headless.into_session();
    // Workspace paths are relative; the window keeps the file's real path, so Save and the title
    // name the file the agent opened or saved, even when it has the name the old path had.
    if (app.session.path != path_before || (result.is_ok() && matches!(method, "project.open" | "project.save")))
        && let Some(rel) = app.session.path.clone().filter(|p| std::path::Path::new(p).is_relative())
    {
        let folder = if method == "project.save" { workspace.write_folder() } else { workspace.read_folder() };
        app.session.path = folder.map(|f| f.join(&rel).display().to_string());
    }
    if replaces && result.is_ok() {
        project_replaced(app);
    }
    result.map_err(|e| e.to_string())
}

/// `path` relative to `folder` with forward slashes, when it lies below it.
#[cfg(not(target_arch = "wasm32"))]
fn relative_in(folder: Option<&std::path::Path>, path: &std::path::Path) -> Option<String> {
    let rel = path.strip_prefix(folder?).ok()?;
    let parts: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// Work from the old project must not reach its replacement.
fn project_replaced(app: &mut TextureCraftApp) {
    // A glide still running would carry the old project's camera into the new one
    app.camera_glide = None;
    app.resize = None;
    app.pbr_import = None;
    app.layer_panel = Default::default();
}

pub(crate) fn encode_png(w: u32, h: u32, rgba: Vec<u8>) -> Option<(u32, u32, Vec<u8>)> {
    let image = craft_image_codecs::Image::from_u8(w, h, craft_image_codecs::ChannelLayout::Rgba, rgba).ok()?;
    Some((w, h, encode_png_image(&image)?))
}

pub(crate) fn encode_png_image(image: &craft_image_codecs::Image) -> Option<Vec<u8>> {
    craft_image_codecs::encode(image, craft_image_codecs::Format::Png, &Default::default()).ok()
}

fn refresh_draft_preferences(draft: &mut Prefs, previous: &Prefs, current: &Prefs) {
    // Exhaustive destructuring requires reconciliation for every new preference
    macro_rules! refresh_fields {
        ($($field:ident),+ $(,)?) => {
            let Prefs { $($field),+ } = current;

            $(
                if &previous.$field != $field {
                    draft.$field.clone_from($field);
                }
            )+
        };
    }

    refresh_fields!(
        ui_scale,
        autosave_minutes,
        recent_projects_limit,
        language,
        viewport_texture,
        gpu_compositing,
        gpu_memory_budget_mb,
        material_start_preview,
        brightness,
        accent,
        system_title_bar,
        data_folder,
        reserved_cores,
        project_open_limit_gib,
        save_ram_percent,
        work_threads,
        undo_history_steps,
        cache_budget_mib,
        rotation_speed,
        zoom_speed,
        zoom_inverse,
        wheel_speed,
        wheel_inverse,
        gpu_raytracing,
        libraries,
        background,
        show_world_axes,
        show_keyboard_helper,
        only_selected_material_when_painting,
        save_preprocessed_scene_files,
        live_preview_baking,
        local_cache_directory,
    );
}

pub fn handle(app: &mut TextureCraftApp, ctx: &egui::Context, method: &str, params: &Value) -> Value {
    app.ui.prefs.apply_resource_limits();

    // These direct control jobs bypass the engine command availability check
    if !app.session.project_open && matches!(method, "ui.bake.start" | "debug.paintTest") {
        return err("no project is open");
    }

    match method {
        "ping" => ok(json!("pong")),
        "ui.resize" => {
            let size = |key: &str| params.get(key).and_then(Value::as_f64).filter(|value| value.is_finite()).map(|value| value.clamp(640.0, 7680.0) as f32);
            match (size("width"), size("height")) {
                (Some(w), Some(h)) => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(w, h)));
                    ok(Value::Null)
                }
                _ => err("`width` and `height` (points, 640..7680) are required"),
            }
        }
        "debug.frames" => ok(app.profiler.report()),
        "debug.paintTest" => match crate::profile::start_paint_test(app, params) {
            Ok(()) => ok(Value::Null),
            Err(error) => err(error),
        },
        "command.run" => {
            let Some(id) = params.get("id").and_then(Value::as_str) else { return err("`id` is required") };

            #[cfg(not(target_arch = "wasm32"))]
            if app.save_job.is_some() && crate::manual_save::is_save(id) {
                return err("A manual project save is already running");
            }

            let command_params = params.get("params").unwrap_or(&Value::Null);
            let before = app.session.camera;
            match texturecraft_engine::execute(&mut app.session, id, command_params) {
                Ok(value) => {
                    if matches!(id, "brush.preset.store" | "brush.preset.rename" | "brush.preset.delete") {
                        app.thumbs.forget_saved_files();
                    }

                    // Work from the old project must not reach its replacement
                    if matches!(id, "file.open" | "file.new" | "file.close" | "project.new" | "project.sample") {
                        project_replaced(app);
                    }

                    // The Export dialog cannot operate after Close
                    if id == "file.close" {
                        app.ui.windows.export = false;
                    }

                    // A command that moved the camera takes over from a glide in progress; a projection switch joins it
                    app.settle_camera_glide(id, before);

                    #[cfg(not(target_arch = "wasm32"))]
                    let value = app.recover_file_open(id, value);

                    ok(value)
                }
                Err(error) => err(error),
            }
        }
        "command.list" => ok(texturecraft_engine::commands::list(&app.session, params.get("filter").and_then(Value::as_str))),
        "session.inspect" => ok(texturecraft_engine::inspect::session(&app.session)),
        "ui.inspect" => {
            let viewport = app.viewport_rect;
            ok(json!({
                "state": app.ui,
                "viewport": [viewport.min.x, viewport.min.y, viewport.width(), viewport.height()],
                "fps": app.fps,
                "uiMs": app.ui_ms,
                "titleBar": app.title_bar.name(),
                "baking": app.bake_progress(),
                "bakeStatus": app.bake_status(),
                "bakePreview": texturecraft_engine::bake_preview::preview_json(&app.session),
                "toasts": app.toasts.iter().map(|toast| json!({"text": toast.text, "error": toast.error})).collect::<Vec<_>>(),
                "agents": agents_state(app),
                "shaderCompile": crate::shader_compile_notice::current(app),
            }))
        }
        "ui.bake.start" => {
            // Bake in the background like the Bake button: the 3D view shows the maps as they finish
            let count = app.session.doc.project.texture_sets.len();
            let sets: Vec<usize> = match params.get("ts") {
                Some(value) => match serde_json::from_value::<Vec<usize>>(if value.is_array() { value.clone() } else { json!([value]) }) {
                    Ok(list) if list.iter().all(|&index| index < count) => list,
                    _ => return err(format!("`ts` must be texture set indices below {count}")),
                },
                None => app
                    .session
                    .doc
                    .project
                    .texture_sets
                    .iter()
                    .enumerate()
                    .filter(|(_, texture_set)| texture_set.bake.common.is_enabled)
                    .map(|(index, _)| index)
                    .collect(),
            };
            if app.bake.is_some() {
                return err("a bake is already running");
            }

            if sets.is_empty() {
                return err("no texture set to bake: tick one in Bake mode or pass `ts`");
            }

            app.ui.mode = crate::state::Mode::Baking;
            app.start_bake(sets);
            ok(texturecraft_engine::bake_preview::preview_json(&app.session))
        }
        "ui.bake.cancel" => {
            app.cancel_bake();
            ok(Value::Null)
        }
        "ui.menu.list" => ok(json!(
            crate::menus::CATALOG
                .iter()
                .filter(|item| item.label != "-" && crate::menus::visible_in_workspace(app.account_project(), item.id))
                .map(|item| json!({
                    "menu": item.menu, "submenu": item.sub, "label": item.label, "id": item.id, "shortcut": crate::keymap::shortcut_of(&app.ui.keymap, item.id),
                    "implemented": crate::menus::implemented(item.id), "enabled": crate::menus::enabled(app, item.id),
                    "checked": crate::menus::checked(app, item.id),
                }))
                .collect::<Vec<_>>()
        )),
        "ui.menu.invoke" => {
            let Some(id) = params.get("id").and_then(Value::as_str) else { return err("`id` is required") };
            if id == "ui.layout.apply" {
                let Some(name) = params.get("name").and_then(Value::as_str) else { return err("`name` is required") };
                return if app.ui.apply_named_layout(name) { ok(Value::Null) } else { err(format!("no saved layout named `{name}`")) };
            }

            if !crate::menus::implemented(id) {
                return err(format!("menu item `{id}` is not implemented"));
            }

            crate::menus::invoke(app, ctx, id);
            ok(Value::Null)
        }

        // What Window > Reset UI does once the question is answered with Reset
        "ui.reset" => {
            app.ui.reset_ui();
            ok(Value::Null)
        }
        "ui.set" => {
            let mut current_state = serde_json::to_value(&app.ui).unwrap_or(Value::Null);
            if let (Some(object), Some(patch)) = (current_state.as_object_mut(), params.as_object()) {
                for (key, value) in patch {
                    object.insert(key.clone(), value.clone());
                }
            }

            match serde_json::from_value::<crate::UiState>(current_state) {
                Ok(mut ui) => {
                    let previous_autosave_minutes = app.ui.prefs.autosave_minutes;
                    if ui.prefs.libraries != app.ui.prefs.libraries {
                        app.library = None;
                    }

                    // Pending dialogs and editor text do not appear in the serialized state
                    if params.get("windows").is_none() {
                        ui.windows = std::mem::take(&mut app.ui.windows);
                    } else {
                        ui.windows.mesh_export_options = app.ui.windows.mesh_export_options;
                        if ui.windows.settings {
                            ui.windows.settings_draft = app.ui.windows.settings_draft.take();
                        }
                    }
                    ui.bake_preset_name = std::mem::take(&mut app.ui.bake_preset_name);

                    // Live changes take precedence only for the fields they affect
                    if params.get("prefs").is_some()
                        && let Some(draft) = &mut ui.windows.settings_draft
                    {
                        refresh_draft_preferences(&mut draft.prefs, &app.ui.prefs, &ui.prefs);
                    }

                    ui.trim_recent();
                    app.ui = ui;
                    app.reschedule_autosave_if_changed(previous_autosave_minutes);
                    app.ui.prefs.apply_resource_limits();
                    ok(Value::Null)
                }
                Err(error) => err(format!("invalid UI state: {error}")),
            }
        }
        "viewport.screenshot" => {
            let view = if params.get("view").and_then(Value::as_str) == Some("2d") { crate::viewport::VIEW_2D } else { crate::viewport::VIEW_3D };
            match screenshot(app, view) {
                Some((w, h, png)) => ok(json!({ "width": w, "height": h, "png": base64::engine::general_purpose::STANDARD.encode(png) })),
                None => err("no rendered view to capture yet"),
            }
        }
        other => err(format!("unknown method `{other}`")),
    }
}

/// Agents in the open window: where the link stands (`port`, `launchFlags`, `error`), the suite's
/// `AI-MCP` flag and whether the launcher's switch lets agents in now; `null` without a link.
#[cfg(not(target_arch = "wasm32"))]
fn agents_state(app: &TextureCraftApp) -> Value {
    app.agents.as_ref().map_or(Value::Null, crate::agents::Agents::inspect)
}

#[cfg(target_arch = "wasm32")]
fn agents_state(_: &TextureCraftApp) -> Value {
    Value::Null
}

/// This frame's requests from the agent link (the ArtCraft Launcher's switch).
#[cfg(not(target_arch = "wasm32"))]
fn agent_requests(app: &mut TextureCraftApp, ctx: &egui::Context) -> Vec<ControlRequest> {
    app.agents.as_mut().map(|agents| agents.sync(ctx)).unwrap_or_default()
}

#[cfg(target_arch = "wasm32")]
fn agent_requests(_: &mut TextureCraftApp, _: &egui::Context) -> Vec<ControlRequest> {
    Vec::new()
}

/// Encode a rendered view as PNG.
pub fn screenshot(app: &TextureCraftApp, view: u64) -> Option<(u32, u32, Vec<u8>)> {
    if !app.session.project_open {
        return None;
    }

    let rs = app.render_state.as_ref()?;
    let renderer = rs.renderer.read();
    let gpu = renderer.callback_resources.get::<crate::gpu::GpuState>()?;
    let (w, h, rgba) = gpu.renderer.read_view(&rs.device, &rs.queue, view)?;
    encode_png(w, h, rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_rgba_buffer_to_png() {
        let (w, h, png) = encode_png(2, 1, vec![255, 0, 0, 255, 0, 255, 0, 255]).unwrap();
        assert_eq!((w, h), (2, 1));
        let decoded = craft_image_codecs::decode(&png).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (2, 1));
        assert_eq!(decoded.to_rgba8(), vec![255, 0, 0, 255, 0, 255, 0, 255]);
        assert!(encode_png(2, 1, vec![0; 3]).is_none());
    }

    #[test]
    fn a_live_background_change_reaches_an_open_settings_draft() {
        let previous = Prefs::default();
        let mut current = previous.clone();
        current.background = [[0.5, 0.0, 0.0], [0.0, 0.0, 0.5]];

        let mut draft = previous.clone();
        draft.language = "de".into();
        refresh_draft_preferences(&mut draft, &previous, &current);
        assert_eq!(draft.background, current.background, "the control change shows in the open window");
        assert_eq!(draft.language, "de", "the window's own edit stays");

        // A background edited in the window and not by the control stays as edited
        let mut edited = previous.clone();
        edited.background[0] = [0.1, 0.2, 0.3];
        let mut language_only = previous.clone();
        language_only.language = "fr".into();
        refresh_draft_preferences(&mut edited, &previous, &language_only);
        assert_eq!(edited.background[0], [0.1, 0.2, 0.3]);
    }
}
