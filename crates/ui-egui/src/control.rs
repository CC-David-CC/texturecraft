//! The JSON control channel: agents drive the running app with the same commands as the menus,
//! inspect session and UI state, invoke menu items, paint strokes and take screenshots.
//!
//! Methods (params as JSON objects):
//! - `command.run {id, params?}`: run an engine command (programmatic: never opens a dialog).
//! - `command.list {filter?}`: every command with params docs and enabled state.
//! - `session.inspect`: project, texture sets, layer stack, tool, camera, display, history.
//! - `ui.inspect`: the UI state (panels, windows, mode, layout, viewport rect, who draws the title
//!   bar, notices, banner, the pending file pick, open dialogs, the dock, the render state).
//! - `ui.menu.list`: the menu catalog with ids, shortcuts and whether each is live.
//! - `ui.menu.invoke {id}`: behave like a menu click (may open a window; `ui.resetUi` asks first).
//!   `{id: "ui.layout.apply", name}` switches to the saved panel layout `name` (an error when there is none).
//! - `ui.reset`: reset the panels, view settings and interface language at once, without the question the menu asks.
//! - `ui.set {...}`: merge fields into the UI state (e.g. `{"layout":"Only3D"}`).
//! - `viewport.screenshot {view?: "3d"|"2d"}`: PNG of a viewport, base64.
//! - `ui.screenshot {path?, region?}`: PNG of the window (replies after the window drew it).
//! - `ui.banner {key}`, `ui.pbr.open {path} | {files}`, `ui.eyedropper {bar}`, `ui.export.drop
//!   {output, channel, source}`, `ui.update.status {status, version?}`, `ui.resources.check`,
//!   `debug.holdProgress {kind, fraction}`, `debug.holdPreviews {on}`, `debug.previewGpuError {id,
//!   error}`, `debug.renderFault {kind, error}`: put the window in the state a person or a failure
//!   would.
//! - The library's methods: synthetic input (`ui.click`, `ui.key`, ...), `ui.find`,
//!   `ui.accessTree`, `ui.window`, `ui.pick`, `ui.dialog.*`, `ui.dock.*`, `ui.notice` and
//!   `ui.preferences.page` (`craft_automation`).
//!
//! Requests from agents (the ArtCraft Launcher's switch, [`crate::agents`]) also have
//! `agent.folders` and the file tools' methods (`project.open`, `project.save`, `mesh.import`, ...),
//! which open and save files only below the agent folders; host paths, menu items that write the
//! project's own file and preference changes are refused for them ([`handle_agent`]).

use std::sync::atomic::{AtomicU64, Ordering};

use base64::Engine as _;
use craft::automation::screenshot::{ScreenshotForm, ScreenshotParams, settle_ms};
use craft::automation::{ControlChannel, ControlRequest, Reply};
use craft::ui::dialog::DialogHost;
use craft::ui::runtime::motion;
use craft::ui::runtime::windows::WindowHost;
use egui::ViewportId;
use serde_json::{Value, json};

use crate::TextureCraftApp;
use crate::state::Prefs;

/// The channel a request came from, which decides what it may reach.
pub(crate) enum Scope {
    /// The person's own channel: `--control` on the desktop, the page's command API on the web.
    /// `confined` while `--read-root`/`--write-root` hold its file access.
    Control { confined: bool },
    /// The agent link, held to the agent folders.
    #[cfg(not(target_arch = "wasm32"))]
    Agent(std::sync::Arc<crate::agents::AgentScope>),
}

impl Scope {
    /// Whether the channel keeps to folders, so a request that names a file on this computer is refused.
    fn held(&self) -> bool {
        match self {
            Scope::Control { confined } => *confined,
            #[cfg(not(target_arch = "wasm32"))]
            Scope::Agent(_) => true,
        }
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

/// The limits of the `--control` server. Requests may be up to 8 MiB (a `ui.set` dock or a large batch). One that
/// arrives while a project loads waits for the load ([`poll`]), as long as a reply may take: the framework's own limit
/// for a request no frame picks up is far shorter than a large project's load.
#[cfg(not(target_arch = "wasm32"))]
pub fn server_limits() -> craft::automation::server::ServerLimits {
    craft::automation::server::ServerLimits::default().max_request(8 << 20).pickup_deadline(craft::automation::REPLY_DEADLINE)
}

/// Once per pass: runs the requests of the person's channel and of the agent link, each with what
/// its channel may reach, then answers what waited on input, access trees, held dialog OKs and
/// screenshots. Requests are drained from their queues, so a second pass in one frame runs only
/// those that arrived since the first.
pub fn poll(app: &mut TextureCraftApp, ctx: &egui::Context) {
    let settle = settle_ms(ctx.global_style().animation_time);
    let own = Scope::Control { confined: app.control_confined };
    // Keep native control requests in order behind desktop project replacement
    #[cfg(not(target_arch = "wasm32"))]
    let wait_for_load = app.loading();
    #[cfg(target_arch = "wasm32")]
    let wait_for_load = false;
    let requests = if wait_for_load { Vec::new() } else { app.control.as_mut().map(take_requests).unwrap_or_default() };
    let outcomes = run_requests(app, ctx, &own, requests);
    if let Some(channel) = app.control.as_mut() {
        settle_requests(channel, &app.framework_dialogs, ctx, outcomes, settle, &own);
    }

    #[cfg(not(target_arch = "wasm32"))]
    poll_agents(app, ctx, settle);
}

/// The agent link's part of [`poll`]: the link follows the switch, then its requests run held to
/// the agent folders.
#[cfg(not(target_arch = "wasm32"))]
fn poll_agents(app: &mut TextureCraftApp, ctx: &egui::Context, settle: f64) {
    let Some(agents) = app.agents.as_mut() else { return };
    agents.sync(ctx);
    let Some((requests, scope)) = agents.channel().map(|(channel, scope)| (take_requests(channel), scope)) else { return };
    let scope = Scope::Agent(scope);
    let outcomes = run_requests(app, ctx, &scope, requests);
    // A request may have turned the link off; its requests' senders then go with the channel.
    if let Some((channel, _)) = app.agents.as_mut().and_then(crate::agents::Agents::channel) {
        settle_requests(channel, &app.framework_dialogs, ctx, outcomes, settle, &scope);
    }
}

/// Every request the channel holds now, claimed for running.
fn take_requests(channel: &mut ControlChannel) -> Vec<ControlRequest> {
    std::iter::from_fn(|| channel.next_request()).collect()
}

fn run_requests(app: &mut TextureCraftApp, ctx: &egui::Context, scope: &Scope, requests: Vec<ControlRequest>) -> Vec<(ControlRequest, Reply)> {
    requests
        .into_iter()
        .map(|request| {
            let outcome = dispatch(app, ctx, &request, scope);
            (request, outcome)
        })
        .collect()
}

/// Replies to `outcomes` or parks them on what they wait for, then answers the waiters this pass
/// settles: injected input, access trees, held dialog OKs and finished screenshots.
// PLAN: hub-lib calls `poll` a second time inside one pass while the paint replay has input (lib.rs:1681); that call counts a second screenshot settle pass (`note_pass`). Call `poll` once per pass.
fn settle_requests(
    channel: &mut ControlChannel,
    dialogs: &DialogHost,
    ctx: &egui::Context,
    outcomes: Vec<(ControlRequest, Reply)>,
    settle: f64,
    scope: &Scope,
) {
    for (request, outcome) in outcomes {
        channel.settle(request, outcome, None, settle);
    }
    let host = WindowHost::of(ctx);
    channel.poll_input(&host);
    channel.poll_access_trees(ctx);
    channel.poll_held(dialogs);
    let now = motion::now();
    channel.captures.note_windows(&host, None);
    channel.captures.note_pass();
    let mut finished = channel.captures.issue(&host, now, None);
    finished.extend(channel.captures.drain(now, None));
    channel.finish_captures(finished, &mut |path, bytes| write_capture(scope, path, bytes));
}

/// Writes a `ui.screenshot` PNG to the `path` its request named. Only the unconfined person's
/// channel names one: [`dispatch`] refuses a path from every held channel before the capture.
fn write_capture(scope: &Scope, path: &str, bytes: &[u8]) -> Result<(), String> {
    match scope {
        #[cfg(not(target_arch = "wasm32"))]
        Scope::Control { confined: false } => std::fs::write(path, bytes).map_err(|e| format!("couldn't write {path}: {e}")),
        #[cfg(target_arch = "wasm32")]
        Scope::Control { confined: false } => {
            let _ = bytes;
            Err(format!("the browser has no file {path} to write: leave out `path` for the PNG in the reply"))
        }
        _ => Err(host_path_refusal("ui.screenshot")),
    }
}

/// The next `ui.screenshot` token: distinct from every pending one.
fn next_capture_token() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Whether a UI method names a file on this computer, which a held channel may not reach: a picker
/// answer, a file drop, a PBR source or a screenshot's target file.
fn names_host_paths(method: &str, params: &Value) -> bool {
    match method {
        "ui.pick" => ["files", "folder", "save"].iter().any(|field| params.get(*field).is_some()),
        "ui.drop" | "ui.pbr.open" => true,
        "ui.screenshot" => params.get("path").is_some(),
        _ => false,
    }
}

/// Why a held channel may not send `method` with a host path.
fn host_path_refusal(method: &str) -> String {
    format!("`{method}` with a file on this computer is not allowed on this channel: use the file actions in the application window")
}

/// One request: the library's methods whose reply waits (synthetic input, dialog confirms, access
/// trees, screenshots) first, then the app's table through [`handle_agent`] for an agent and
/// [`handle`] for the person's channel.
pub(crate) fn dispatch(app: &mut TextureCraftApp, ctx: &egui::Context, req: &ControlRequest, scope: &Scope) -> Reply {
    let (method, params) = (req.method.as_str(), &req.params);
    if scope.held() && names_host_paths(method, params) {
        return Reply::from_result(Err(host_path_refusal(method)));
    }

    let host = WindowHost::of(ctx);
    // TextureCraft's canvases take no document coordinates: requests place input in window points.
    if let Some(queued) = craft::automation::synthetic::input_method(method, params, &host, ViewportId::ROOT, &|_, _| None) {
        return match queued {
            Ok(()) => Reply::AfterInput,
            Err(e) => Reply::from_result(Err(e)),
        };
    }

    if let Some(reply) = craft::automation::dialogs::dialog_reply(&mut app.framework_dialogs, ctx, method, params) {
        return reply;
    }

    match method {
        "ui.screenshot" => {
            return match ScreenshotParams::from_params(params) {
                // The reply also carries `png`, the key docs/control-protocol.md documents; an agent's fits the size it reads
                Ok(shot) => {
                    let form = ScreenshotForm::default().png_key();
                    #[cfg(not(target_arch = "wasm32"))]
                    let form = if matches!(scope, Scope::Agent(_)) { form.fit(texturecraft_automation::budgets::MAX_PNG_SIDE) } else { form };
                    Reply::screenshot(next_capture_token(), shot.form(form), ViewportId::ROOT)
                }
                Err(e) => Reply::from_result(Err(e)),
            };
        }
        craft::automation::protocol::ACCESS_TREE_METHOD => return Reply::access_tree(),
        _ => {}
    }

    let reply = match scope {
        #[cfg(not(target_arch = "wasm32"))]
        Scope::Agent(agent) => handle_agent(app, ctx, method, params, agent),
        #[cfg(not(target_arch = "wasm32"))]
        Scope::Control { confined: true } if method == "command.run" => match confined_refusal(params) {
            Some(refusal) => err(refusal),
            None => handle(app, ctx, method, params),
        },
        Scope::Control { .. } => handle(app, ctx, method, params),
    };
    ctx.request_repaint();
    Reply::Done(reply)
}

/// Why a confined `--control` channel may not run this `command.run`: its desktop file actions
/// belong to the window. `None` when the command names no host path.
#[cfg(not(target_arch = "wasm32"))]
fn confined_refusal(params: &Value) -> Option<String> {
    let id = params.get("id").and_then(Value::as_str).unwrap_or_default();
    texturecraft_automation::workspace::authorize_command(id, params.get("params").unwrap_or(&Value::Null)).err().map(|_| {
        format!(
            "`{id}` with host paths is disabled on this control channel while --read-root/--write-root is set; use the file actions in the application window"
        )
    })
}

/// A screenshot reply: `{width, height, png}` with the PNG in base64. `fit` downscales it to the
/// size an agent's reply may have (the agent link's server sends at most 8 MiB per reply).
#[cfg(not(target_arch = "wasm32"))]
fn png_reply(w: u32, h: u32, png: Vec<u8>, fit: bool) -> Result<Value, String> {
    let (w, h, png) = if fit {
        use texturecraft_automation::budgets::{MAX_PNG_SIDE, fit_png};
        let png = fit_png(png, MAX_PNG_SIDE).map_err(|e| e.to_string())?;
        // The size from the refit PNG's header (IHDR: width and height, big-endian, at bytes 16 and 20)
        let at = |i: usize| png.get(i..i + 4).and_then(|b| b.try_into().ok()).map(u32::from_be_bytes);
        (at(16).unwrap_or(w), at(20).unwrap_or(h), png)
    } else {
        (w, h, png)
    };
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

/// Every command that replaces or closes the open project, on any platform
const REPLACING_IDS: [&str; 5] = ["file.open", "file.new", "file.close", "project.new", "project.sample"];

/// The [`REPLACING_IDS`] an agent may run: `command.run` already refuses `file.open` and `file.new` (`authorize_command`)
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

/// Why the open project may not be replaced now: a bake the person started, else unsaved changes
#[cfg(not(target_arch = "wasm32"))]
fn replace_refusal(app: &TextureCraftApp) -> Option<&'static str> {
    if crate::bake_running::holds_project(app) { Some(crate::bake_running::BAKE_RUNNING) } else { app.session.modified.then_some(UNSAVED) }
}

/// An agent's request: agent-folder file tools plus the common methods, refusing files outside the agent folders ([`handle`] is the person's own channel)
#[cfg(not(target_arch = "wasm32"))]
pub fn handle_agent(app: &mut TextureCraftApp, ctx: &egui::Context, method: &str, params: &Value, scope: &crate::agents::AgentScope) -> Value {
    texturecraft_engine::bake::without_prepared_cache(|| handle_agent_request(app, ctx, method, params, scope))
}

#[cfg(not(target_arch = "wasm32"))]
fn handle_agent_request(app: &mut TextureCraftApp, ctx: &egui::Context, method: &str, params: &Value, scope: &crate::agents::AgentScope) -> Value {
    let id = params.get("id").and_then(Value::as_str).unwrap_or_default();
    match method {
        texturecraft_automation::agents::FOLDERS_METHOD => ok(texturecraft_automation::agents::folders_answer(&scope.workspace)),
        m if AGENT_FILE_METHODS.contains(&m) => agent_files(app, m, params, scope).map_or_else(err, ok),
        m if names_host_paths(m, params) => err(host_path_refusal(m)),
        "command.run" => {
            if let Err(e) = texturecraft_automation::workspace::authorize_command(id, params.get("params").unwrap_or(&Value::Null)) {
                return err(e);
            }

            if WRITES_LIBRARY.contains(&id) {
                return library_refusal(id);
            }

            if let Some(refusal) = REPLACES_PROJECT.contains(&id).then(|| replace_refusal(app)).flatten() {
                return err(refusal);
            }

            handle(app, ctx, method, params)
        }
        "ui.menu.invoke" if WRITES_LIBRARY.contains(&id) => library_refusal(id),
        "ui.menu.invoke" if REPLACES_PROJECT.contains(&id) => match replace_refusal(app) {
            Some(refusal) => err(refusal),
            None => handle(app, ctx, method, params),
        },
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

/// A file tool's method on the window's project, files only below the agent folders: [`texturecraft_automation::Headless`] runs on the window's session for this request
#[cfg(not(target_arch = "wasm32"))]
fn agent_files(app: &mut TextureCraftApp, method: &str, params: &Value, scope: &crate::agents::AgentScope) -> Result<Value, String> {
    if app.loading() {
        return Err("A project is loading; try again when it is open".into());
    }

    let replaces = matches!(method, "project.open" | "mesh.import");
    if let Some(refusal) = replaces.then(|| replace_refusal(app)).flatten() {
        return Err(refusal.into());
    }

    if replaces {
        crate::auto_rebake::stop(app);
    }

    if app.save_job.is_some() && method == "project.save" {
        return Err("A manual project save is already running".into());
    }

    let workspace = &scope.workspace;
    let mut params = params.clone();

    // Implicit Save is allowed only inside the write folder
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

    // Save and the window title need the absolute path even if the old file had the same name
    if (app.session.path != path_before || (result.is_ok() && matches!(method, "project.open" | "project.save")))
        && let Some(rel) = app.session.path.clone().filter(|p| std::path::Path::new(p).is_relative())
    {
        let folder = if method == "project.save" { workspace.write_folder() } else { workspace.read_folder() };
        app.session.path = folder.map(|f| f.join(&rel).display().to_string());
    }

    if replaces && result.is_ok() {
        app.project_replaced();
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
        zoom_axis,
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

/// Keeps in `ui`, from `current`, each session field that is not serialized and that `patch` does
/// not name: `ui.set` builds `ui` from the serialized state, which leaves these fields at their
/// defaults.
// PLAN: the list is the `skip_serializing` session fields of `UiState` (S-K24): `layer_stack`, `texture_sets` (ly.A4), `filter_picker`, `property_views` (pp.A19) and `uv_view` (vp.A9) are hub-state's fields; a session field added there joins this list.
fn keep_unnamed_session_fields(ui: &mut crate::UiState, current: &mut crate::UiState, patch: &serde_json::Map<String, Value>) {
    macro_rules! keep {
        ($($field:ident),+ $(,)?) => {
            $(
                if !patch.contains_key(stringify!($field)) {
                    std::mem::swap(&mut ui.$field, &mut current.$field);
                }
            )+
        };
    }

    keep!(filter_picker, property_views, layer_stack, texture_sets, log_selection, log_id, history_follow, uv_view);
}

/// The banners `ui.banner` sets, found by their `key`.
const BANNERS: [crate::Banner; 3] = [crate::Banner::NightlyUnclean, crate::Banner::NightlyHealth, crate::Banner::WebGl];

/// `ui.banner {key}`: shows the fixed banner whose key is `key`, or none for `null`.
fn set_banner(app: &mut TextureCraftApp, params: &Value) -> Result<Value, String> {
    app.banner = match params.get("key") {
        Some(Value::Null) => None,
        Some(Value::String(key)) => {
            let known = || BANNERS.iter().map(|banner| banner.key()).collect::<Vec<_>>().join(", ");
            Some(BANNERS.into_iter().find(|banner| banner.key() == key.as_str()).ok_or_else(|| format!("no banner `{key}`: one of {}, or null", known()))?)
        }
        _ => return Err("`key` is required: a banner key or null".into()),
    };
    Ok(Value::Null)
}

/// `debug.holdProgress {kind, fraction}`: holds the status bar's progress of `kind` at `fraction`
/// (0 to 1, `null` for a progress without a fraction) until `{kind: null}` lets it go.
fn hold_progress(app: &mut TextureCraftApp, params: &Value) -> Result<Value, String> {
    let kind = match params.get("kind") {
        Some(Value::Null) => {
            app.status_hold = None;
            return Ok(Value::Null);
        }
        Some(Value::String(kind)) => {
            crate::StatusHold::from_key(kind).ok_or_else(|| format!("no progress `{kind}`: one of save, resize, uvPadding, composite, or null"))?
        }
        _ => return Err("`kind` is required: save, resize, uvPadding, composite, or null".into()),
    };
    let fraction = match params.get("fraction") {
        None | Some(Value::Null) => None,
        Some(value) => Some(value.as_f64().filter(|f| (0.0..=1.0).contains(f)).ok_or("`fraction` must be a number from 0 to 1, or null")? as f32),
    };
    app.status_hold = Some((kind, fraction));
    Ok(Value::Null)
}

/// `ui.update.status {status, version?}`: the updater's next check finds a release `version`
/// (`available`), nothing newer (`none`) or fails (`error`), and the check starts now, without the
/// network.
#[cfg(not(target_arch = "wasm32"))]
fn update_status(app: &mut TextureCraftApp, ctx: &egui::Context, params: &Value) -> Result<Value, String> {
    let status = params.get("status").and_then(Value::as_str).unwrap_or_default().to_owned();
    if !matches!(status.as_str(), "available" | "none" | "error") {
        return Err("`status` must be available, none or error".into());
    }

    let version = params.get("version").and_then(Value::as_str).unwrap_or("99.0.0").to_owned();
    let source: craft::update::updater::CheckSource = std::sync::Arc::new(move || match status.as_str() {
        "available" => Ok(Some(craft::update::Release {
            tag: format!("v{version}"),
            version: craft::update::parse_version(&version),
            name: format!("TextureCraft {version}"),
            html_url: format!("https://github.com/{}/releases/tag/v{version}", crate::UPDATE_APP.repo),
            ..Default::default()
        })),
        "none" => Ok(None),
        _ => Err(craft::update::CheckError::Failed("the check failed (set through automation)".into())),
    });
    // PLAN: chrome-w15 adds `updates_ui::check_with_source(app, ctx, source)`: the updater is private to updates_ui.rs; it replaces the updater's source (`Updater::with_source`) and requests a check.
    crate::updates_ui::check_with_source(app, ctx, source);
    Ok(Value::Null)
}

/// `ui.eyedropper {bar}`: arms the eyedropper of the colour bar whose persistent id (as the
/// automation tree lists it, a number or a decimal string) is `bar`, as its eyedropper button does.
fn arm_eyedropper(app: &mut TextureCraftApp, params: &Value) -> Result<Value, String> {
    let bar = match params.get("bar") {
        Some(Value::Number(id)) => id.as_u64(),
        Some(Value::String(id)) => id.parse::<u64>().ok(),
        _ => None,
    };
    let bar = bar.ok_or("`bar` is required: the colour bar's id from the automation tree")?;
    app.screen_pick.arm(bar);
    Ok(Value::Null)
}

/// `ui.export.drop {output, channel, source}`: a source dropped on channel `channel` (RGB, R, G, B,
/// A or L) of output map `output` of the template being edited, waiting for its source channel as
/// a drop on the swatch does.
fn export_drop(app: &mut TextureCraftApp, params: &Value) -> Result<Value, String> {
    use crate::export_templates::{ChannelTarget, PendingDrop};
    let maps = app
        .ui
        .export
        .draft
        .as_ref()
        .map(|preset| preset.maps.len())
        .ok_or("no output template is being edited: select one of your templates in Export › Output templates")?;
    let map = params
        .get("output")
        .and_then(Value::as_u64)
        .and_then(|index| usize::try_from(index).ok())
        .filter(|&index| index < maps)
        .ok_or_else(|| format!("`output` must be an output map index below {maps}"))?;
    const CHANNELS: &str = "`channel` must be one of RGB, R, G, B, A, L";
    let target = match params.get("channel").and_then(Value::as_str) {
        Some(channel) if channel.eq_ignore_ascii_case("rgb") => ChannelTarget::Rgb,
        Some(channel) => ChannelTarget::One(serde_json::from_value(json!(channel.to_ascii_uppercase())).map_err(|_| CHANNELS)?),
        None => return Err(CHANNELS.into()),
    };
    let source = serde_json::from_value::<texturecraft_engine::formats::SourceRef>(params.get("source").cloned().unwrap_or(Value::Null))
        .map_err(|e| format!("invalid `source`: {e}"))?;
    // A drop opens its source-channel popup at the swatch; a request has no pointer, so it opens mid-window.
    app.ui.export.pending_drop = Some(PendingDrop { map, target, source });
    Ok(Value::Null)
}

/// `debug.renderFault {kind, error}`: the GPU tracer (`gpuTrace`) or the CPU renderer
/// (`cpuRender`) fails with `error`, as a real failure would show.
fn render_fault(app: &mut TextureCraftApp, params: &Value) -> Result<Value, String> {
    use crate::render_mode::Fault;
    let kind = match params.get("kind").and_then(Value::as_str) {
        Some("gpuTrace") => Fault::GpuTrace,
        Some("cpuRender") => Fault::CpuRender,
        _ => return Err("`kind` must be gpuTrace or cpuRender".into()),
    };
    let error = params.get("error").and_then(Value::as_str).ok_or("`error` is required")?.to_owned();
    crate::render_mode::raise_fault(app, kind, error);
    Ok(Value::Null)
}

/// The file picker waiting for an answer (`ui.pick`), or `null`.
fn pending_pick(app: &TextureCraftApp) -> Value {
    app.framework_host.files().pending_pick().map_or(Value::Null, |pick| {
        let request = &pick.request;
        let kind = match request.kind {
            craft::host::PickKind::Open => "open",
            craft::host::PickKind::OpenMany => "openMany",
            craft::host::PickKind::Folder => "folder",
            craft::host::PickKind::Save => "save",
        };
        json!({
            "kind": kind,
            "purpose": request.purpose,
            "filters": request.filters.iter().map(|filter| json!({"name": filter.name, "extensions": filter.extensions})).collect::<Vec<_>>(),
            "directory": request.directory.as_ref().map(|directory| directory.display().to_string()),
            "file_name": request.file_name,
        })
    })
}

/// The dock for `ui.inspect`.
#[cfg(not(target_arch = "wasm32"))]
fn dock_state(app: &TextureCraftApp) -> Value {
    crate::docking::dock_inspect(app)
}

#[cfg(target_arch = "wasm32")]
fn dock_state(_: &TextureCraftApp) -> Value {
    Value::Null
}

/// The library's methods that answer at once, on the app's dialogs, notices, preferences window,
/// file service, dock and window; `None` for a method none of them has.
fn library_method(app: &mut TextureCraftApp, ctx: &egui::Context, method: &str, params: &Value) -> Option<Result<Value, String>> {
    if let Some(done) = craft::automation::dialogs::dialog_method(&mut app.framework_dialogs, ctx, method, params) {
        return Some(done);
    }

    if let Some(done) = craft::automation::notices::notice_method(app.notices.center(), ctx, method, params) {
        return Some(done);
    }

    // PLAN: chrome-w10 adds `settings_window::page_ids() -> Vec<&'static str>`, the page ids its `PreferencesModel::pages` lists (ch.F14 needs them).
    if let Some(done) =
        craft::automation::preferences::preferences_method(&mut app.ui.windows.settings_state, &crate::settings_window::page_ids(), method, params)
    {
        return Some(done);
    }

    // PLAN: on the web `pick_method` answers with paths only (`Picked::Paths`); an answer that carries contents for `ask_contents` (L-14) needs that form in craft-automation files.rs.
    if let Some(done) = craft::automation::files::pick_method(app.framework_host.files(), method, params) {
        return Some(done);
    }

    let host = WindowHost::of(ctx);
    if let Some(done) = craft::automation::access::access_method(method, params, &host, ViewportId::ROOT) {
        return Some(done);
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Some(done) = craft::automation::window::window_method(&host, ViewportId::ROOT, method, params) {
            return Some(done);
        }

        if let Some(done) = crate::docking::dock_method(app, method, params) {
            return Some(done);
        }
    }

    None
}

/// The person's own request (`--control`, the page's command API, and the methods an agent may
/// send as they are): the app's method table, then the library's methods that answer at once.
pub fn handle(app: &mut TextureCraftApp, ctx: &egui::Context, method: &str, params: &Value) -> Value {
    app.ui.prefs.apply_resource_limits();

    #[cfg(not(target_arch = "wasm32"))]
    if app.loading() && matches!(method, "command.run" | "ui.bake.start" | "debug.paintTest" | "ui.menu.invoke") {
        return err("A project is loading; try again when it is open");
    }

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
        "debug.holdProgress" => hold_progress(app, params).map_or_else(err, ok),
        "debug.holdPreviews" => match params.get("on").and_then(Value::as_bool) {
            Some(on) => {
                app.thumbs.hold(on);
                ok(Value::Null)
            }
            None => err("`on` is required: true holds the previews, false lets them finish"),
        },
        "debug.previewGpuError" => match (params.get("id").and_then(Value::as_str), params.get("error").and_then(Value::as_str)) {
            (Some(id), Some(error)) => ok(json!(crate::preview_device::report_error(id, error))),
            _ => err("`id` and `error` are required"),
        },
        "debug.renderFault" => render_fault(app, params).map_or_else(err, ok),
        "command.run" => {
            let Some(id) = params.get("id").and_then(Value::as_str) else { return err("`id` is required") };

            #[cfg(not(target_arch = "wasm32"))]
            if app.save_job.is_some() && crate::manual_save::is_save(id) {
                return err("A manual project save is already running");
            }

            if REPLACING_IDS.contains(&id) {
                if crate::bake_running::holds_project(app) {
                    return err(crate::bake_running::BAKE_RUNNING);
                }

                crate::auto_rebake::stop(app);
            }

            let command_params = params.get("params").unwrap_or(&Value::Null);
            let before = app.session.camera;
            match texturecraft_engine::execute(&mut app.session, id, command_params) {
                Ok(value) => {
                    if matches!(id, "brush.preset.store" | "brush.preset.rename" | "brush.preset.delete") {
                        app.thumbs.refresh_saved_files();
                    }

                    if REPLACING_IDS.contains(&id) {
                        app.project_replaced();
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
            let widgets = craft::automation::access::inspect(&WindowHost::of(ctx), ViewportId::ROOT, params).ok();
            ok(json!({
                "state": app.ui,
                "viewport": [viewport.min.x, viewport.min.y, viewport.width(), viewport.height()],
                "fps": app.fps,
                "uiMs": app.ui_ms,
                "titleBar": app.title_bar.name(),
                "baking": app.bake_progress(),
                "bakeStatus": app.bake_status(),
                "bakePreview": texturecraft_engine::bake_preview::preview_json(&app.session),
                "toasts": app.notices.shown().into_iter().map(|notice| json!({"text": notice.text, "error": notice.error})).collect::<Vec<_>>(),
                "banner": app.banner.map(crate::Banner::key),
                "screenPick": app.screen_pick.armed(),
                "pick": pending_pick(app),
                "dialogs": craft::automation::dialogs::inspect(&app.framework_dialogs),
                "dock": dock_state(app),
                "widgets": widgets,
                "render": {"samples": app.render.samples(), "maxSamples": app.ui.render.max_samples, "gpu": app.render.on_gpu()},
                "agents": agents_state(app),
                "shaderCompile": crate::shader_compile_notice::current(app),
            }))
        }
        "ui.banner" => set_banner(app, params).map_or_else(err, ok),
        "ui.pbr.open" => {
            crate::pbr_import::begin(app, params.clone());
            ok(Value::Null)
        }
        "ui.eyedropper" => arm_eyedropper(app, params).map_or_else(err, ok),
        "ui.export.drop" => export_drop(app, params).map_or_else(err, ok),
        #[cfg(not(target_arch = "wasm32"))]
        "ui.update.status" => update_status(app, ctx, params).map_or_else(err, ok),
        #[cfg(not(target_arch = "wasm32"))]
        "ui.resources.check" => {
            crate::resources_updater::check_files(app);
            ok(Value::Null)
        }
        #[cfg(target_arch = "wasm32")]
        "ui.update.status" | "ui.resources.check" => err(format!("`{method}` is not available in the browser")),
        "ui.screenshot" => err("`ui.screenshot` replies once the window drew the frame: send it over a control channel"),
        "ui.bake.start" => {
            if crate::bake_running::exit_pending(app) {
                return err(crate::bake_running::EXIT_PENDING);
            }

            // Bake in the background like the Bake button: the 3D view shows the maps as they finish
            let count = app.session.doc.project.texture_sets.len();
            let sets: Vec<usize> = match params.get("ts") {
                Some(value) => match serde_json::from_value::<Vec<usize>>(if value.is_array() { value.clone() } else { json!([value]) }) {
                    Ok(list) if list.iter().all(|&index| index < count) => list,
                    _ => return err(format!("`ts` must be texture set indices below {count}")),
                },
                None => app.bakeable_sets(),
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
                    "menu": item.menu, "submenu": item.sub, "label": item.label, "id": item.id, "shortcut": crate::keymap::shortcut_of_for(&app.ui.keymap, item.id, craft::keymap::egui::platform(ctx)),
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

            // A retired id runs the item that replaced it, through the keymap's one alias table
            let id = crate::keymap::current_id(id);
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
            let unnamed = serde_json::Map::new();
            let patch = params.as_object().unwrap_or(&unnamed);
            let mut current_state = serde_json::to_value(&app.ui).unwrap_or(Value::Null);
            if let Some(object) = current_state.as_object_mut() {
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
                    keep_unnamed_session_fields(&mut ui, &mut app.ui, patch);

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
        other => match library_method(app, ctx, other, params) {
            Some(done) => done.map_or_else(err, ok),
            None => err(format!("unknown method `{other}`")),
        },
    }
}

/// Agents in the open window: where the link stands (`port`, `starting`, `launchFlags`, `error`), the suite's
/// `AI-MCP` flag and whether the launcher's switch lets agents in now; `null` without a link.
#[cfg(not(target_arch = "wasm32"))]
fn agents_state(app: &TextureCraftApp) -> Value {
    app.agents.as_ref().map_or(Value::Null, crate::agents::Agents::inspect)
}

#[cfg(target_arch = "wasm32")]
fn agents_state(_: &TextureCraftApp) -> Value {
    Value::Null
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
    let png = craft::automation::screenshot::encode_png(w as usize, h as usize, &rgba).ok()?;
    Some((w, h, png))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sample project in a window-less app.
    fn app() -> TextureCraftApp {
        let session = texturecraft_engine::sample_session(256, 64).unwrap();
        TextureCraftApp::new(&eframe::CreationContext::_new_kittest(egui::Context::default()), session)
    }

    /// The reply of a request that answers at once; `null` for one that waits.
    fn immediate(reply: Reply) -> Value {
        match reply {
            Reply::Done(value) => value,
            _ => Value::Null,
        }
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

    /// Each method family keeps its own rule: a save command waits for the running save, a patch
    /// without `windows` keeps the open windows while it changes what it names, and a menu item
    /// that is not there changes nothing.
    #[test]
    fn the_method_families_keep_their_refusals_and_merges() {
        let ctx = egui::Context::default();
        let mut app = app();
        let folder = tempfile::tempdir().unwrap();

        let first = folder.path().join("first.tcraft");
        assert!(app.start_save(first.to_str().unwrap(), true, false, false));
        let second = folder.path().join("second.tcraft");
        let refused = handle(&mut app, &ctx, "command.run", &json!({"id": "file.saveAs", "params": {"path": second.to_str()}}));
        assert_eq!(refused["ok"], false, "{refused}");
        assert!(!second.exists(), "a second save ran beside the first");

        app.ui.windows.export = true;
        let swap = !app.ui.swap_views;
        let set = handle(&mut app, &ctx, "ui.set", &json!({"swap_views": swap}));
        assert_eq!(set["ok"], true, "{set}");
        assert_eq!(app.ui.swap_views, swap, "the field the patch names changed");
        assert!(app.ui.windows.export, "a patch without `windows` closed an open window");

        let before = app.ui.clone();
        let missing = handle(&mut app, &ctx, "ui.menu.invoke", &json!({"id": "no.such.item"}));
        assert_eq!(missing["ok"], false, "{missing}");
        assert!(app.ui == before, "a menu item that is not there changed the UI");
    }

    /// Session view state is not serialized, so a `ui.set` that names other fields must not reset it.
    #[test]
    fn ui_set_keeps_every_skipped_field_the_patch_does_not_name() {
        let ctx = egui::Context::default();
        let mut app = app();
        app.ui.log_selection = craft::behavior::selection::Selection::new(vec![1, 3], Some(3), Some(1));
        let selection = app.ui.log_selection.clone();
        let swap = !app.ui.swap_views;

        let set = handle(&mut app, &ctx, "ui.set", &json!({"swap_views": swap}));
        assert_eq!(set["ok"], true, "{set}");
        assert_eq!(app.ui.swap_views, swap);
        assert_eq!(app.ui.log_selection, selection, "an unrelated patch reset the Log selection");
    }

    /// With `--read-root`/`--write-root`, the person's `--control` channel refuses commands that
    /// name host paths and points to the window instead, while commands without paths run; without
    /// them the same command reaches the engine.
    #[test]
    fn roots_refuse_host_paths_over_the_control_channel() {
        let ctx = egui::Context::default();
        let mut app = app();
        let open = json!({"id": "file.open", "params": {"path": "fixture.tcraft"}});
        let run = |app: &mut TextureCraftApp, params: &Value, confined: bool| {
            let (request, _reply) = ControlRequest::new("command.run", params.clone());
            immediate(dispatch(app, &ctx, &request, &Scope::Control { confined }))
        };

        let denied = run(&mut app, &open, true);
        assert_eq!(denied["ok"], false, "{denied}");
        let why = denied["error"].as_str().unwrap_or_default();
        assert!(why.contains("application window") && !why.contains("project_open"), "{why}");
        let added = run(&mut app, &json!({"id": "layer.add.fill", "params": {}}), true);
        assert!(added["result"]["layer"].is_u64(), "a command without paths did not run: {added}");

        let forwarded = run(&mut app, &open, false);
        let error = forwarded["error"].as_str().unwrap_or_default();
        assert!(!error.contains("application window"), "the unconfined channel refused it: {forwarded}");
    }
}
