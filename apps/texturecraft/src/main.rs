//! TextureCraft desktop app.
//!
//! Usage: `texturecraft [project.tcraft | mesh.glb] [--control <port> [--read-root <dir>] [--write-root <dir>]] [--empty] [--version]`
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]
#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

#[cfg(test)]
mod build_channel;
mod build_flavor;
mod gpu;
mod gpu_restart;
mod launch_profile;
mod nightly_session;
mod process_identity;
mod profile_root;
#[cfg(target_os = "linux")]
mod xwayland_pen;

use std::ffi::OsString;

use launch_profile::Profile;
use texturecraft_automation::AuthorizedWorkspace;
use texturecraft_engine::Session;
use texturecraft_ui_egui::os_window::{self, LaunchIdentity};
use texturecraft_ui_egui::titlebar::TitleBar;
use texturecraft_ui_egui::ui_state_store;
use texturecraft_ui_egui::{Banner, TextureCraftApp, UiState};

/// The app name eframe keeps the settings under (`eframe::storage_dir`).
const APP_NAME: &str = "TextureCraft";

/// The data folder Dylan's #801 packaging lets a Stable wrapper set. A Nightly launch never reads
/// it: its profile arrives as the Launcher's literal selector/root pair, and nothing else.
const DATA_DIR_ENV: &str = "TEXTURECRAFT_DATA_DIR";

/// The window's size when it opens, in points.
const DEFAULT_SIZE: [f32; 2] = [1600.0, 960.0];
/// The smallest size the window can be resized to, in points.
const MIN_SIZE: [f32; 2] = [960.0, 600.0];

const ICON_PNG: &[u8] = include_bytes!("../../../assets/app-icon/hicolor/256x256/apps/ai.storyteller.texturecraft.png");
/// The Nightly window icon: the same artwork on the deeper background the package icon uses.
const NIGHTLY_ICON_PNG: &[u8] = include_bytes!("../../../assets/app-icon/texturecraft-nightly.png");

/// The version line: a Nightly build names its exact feed identity and channel, and every other
/// build keeps the workspace version with the commit and date it was built from.
fn version() -> String {
    if build_flavor::COMPILED == build_flavor::BuildFlavor::NightlyV1 {
        return build_flavor::version(build_flavor::COMPILED);
    }

    let sha = env!("TEXTURECRAFT_BUILD_SHA");
    let short = sha.get(..7).unwrap_or(sha);
    let date = env!("TEXTURECRAFT_BUILD_DATE");
    match (short.is_empty(), date.is_empty()) {
        (true, true) => format!("TextureCraft {}", texturecraft_engine::VERSION),
        (true, false) => format!("TextureCraft {} ({date})", texturecraft_engine::VERSION),
        _ => format!("TextureCraft {} ({short} {date})", texturecraft_engine::VERSION),
    }
}

struct Args {
    file: Option<String>,
    control: Option<u16>,
    /// `--read-root` / `--write-root` (or the `--automation-` spellings): confine the control channel.
    roots: bool,
    /// With `--control`: start with an empty material ball instead of the sample project
    empty: bool,
    gpu: Option<String>,
    power_pref: Option<eframe::wgpu::PowerPreference>,
    /// `--gpu` and `--power-pref` as given, for a restart after a driver reset
    restart_options: Vec<OsString>,
}

fn parse_args_from<I: IntoIterator<Item = String>>(it: I) -> Result<Option<Args>, String> {
    let mut args = Args { file: None, control: None, roots: false, empty: false, gpu: None, power_pref: None, restart_options: Vec::new() };
    let mut it = it.into_iter();

    // The launcher passes file names after the option terminator
    let mut after_delimiter = false;
    while let Some(a) = it.next() {
        if after_delimiter {
            // Open the first file from a multi-file launcher handoff
            if args.file.is_none() {
                args.file = Some(a);
            }
            continue;
        }

        match a.as_str() {
            "--" => after_delimiter = true,
            "--version" | "-V" => {
                println!("{}", version());
                return Ok(None);
            }

            "--help" | "-h" => {
                println!(
                    "{}\n\nUsage: texturecraft [project.tcraft | mesh file] [--control <port> [--read-root <dir>] [--write-root <dir>]] [--gpu <name>] [--power-pref <high|low|none>] [--empty]",
                    version()
                );
                return Ok(None);
            }

            "--control" => {
                let p = it.next().ok_or("--control needs a port")?;
                args.control = Some(p.parse().map_err(|_| format!("invalid port `{p}`"))?);
            }
            "--read-root" | "--write-root" | "--automation-read-root" | "--automation-write-root" => {
                let dir = it.next().ok_or_else(|| format!("{a} needs a directory"))?;

                // Same fail-closed check as `texturecraft-cli serve`: the root must open
                let root = Some(std::path::Path::new(&dir));
                let opened = if a.ends_with("read-root") { AuthorizedWorkspace::new(root, None) } else { AuthorizedWorkspace::new(None, root) };
                opened.map_err(|e| e.to_string())?;
                args.roots = true;
            }
            "--gpu" => {
                let g = it.next().ok_or("--gpu needs a GPU name or pattern")?;
                args.restart_options.extend([a.clone().into(), g.clone().into()]);
                args.gpu = Some(g);
            }
            "--power-pref" => {
                let p = it.next().ok_or("--power-pref needs high, low, or none")?;
                args.power_pref = Some(gpu::parse_power_preference(&p)?);
                args.restart_options.extend([a.clone().into(), p.into()]);
            }
            "--empty" => args.empty = true,
            f if !f.starts_with('-') => args.file = Some(f.to_string()),
            other => return Err(format!("unknown option `{other}`")),
        }
    }

    Ok(Some(args))
}

fn initial_session(args: &Args) -> Session {
    if let Some(path) = &args.file {
        match texturecraft_engine::file_cmds::open_path(path) {
            Ok(session) => return session,
            Err(error) => eprintln!("texturecraft: could not open {path}: {error}"),
        }
    }

    // Control runs retain their sample project; interactive runs start empty
    if args.control.is_some() {
        if !args.empty
            && let Ok(session) = texturecraft_engine::sample_session(2048, 512)
        {
            return session;
        }

        let sample = texturecraft_engine::geom::primitives::material_ball()
            .map_err(texturecraft_engine::EngineError::from)
            .and_then(|mesh| Session::new_project("Untitled", mesh, "builtin:material_ball", None, 2048));
        return match sample {
            Ok(session) => session,
            Err(error) => {
                eprintln!("texturecraft: {error}");
                std::process::exit(1);
            }
        };
    }

    match Session::closed() {
        Ok(session) => session,
        Err(error) => {
            eprintln!("texturecraft: {error}");
            std::process::exit(1);
        }
    }
}

fn icon() -> Option<egui::IconData> {
    let macos = cfg!(target_os = "macos");
    let executable = if macos { std::env::current_exe().ok() } else { None };
    window_icon(macos, executable.as_deref(), build_flavor::COMPILED == build_flavor::BuildFlavor::NightlyV1)
}

fn window_icon(macos: bool, executable: Option<&std::path::Path>, nightly: bool) -> Option<egui::IconData> {
    // An explicit empty icon tells eframe to keep the bundle's ICNS instead of installing its fallback
    if macos && executable.is_some_and(in_app_bundle) {
        return Some(egui::IconData::default());
    }

    let bytes = if nightly { NIGHTLY_ICON_PNG } else { ICON_PNG };
    let image = craft::image_codecs::decode(bytes).ok()?;
    let tile = image::RgbaImage::from_raw(image.width(), image.height(), image.to_rgba8())?;
    let image = if macos {
        // Match the 824/1024 tile in packaging/icons.sh for standalone launches
        let side = tile.width();
        let inset = side * 100 / 1024;
        let inner = side - inset * 2;
        let scaled = image::imageops::resize(&tile, inner, inner, image::imageops::FilterType::Lanczos3);
        let mut canvas = image::RgbaImage::new(side, side);
        image::imageops::replace(&mut canvas, &scaled, inset.into(), inset.into());
        canvas
    } else {
        tile
    };
    let (width, height) = image.dimensions();
    Some(egui::IconData { rgba: image.into_raw(), width, height })
}

fn in_app_bundle(executable: &std::path::Path) -> bool {
    let Some(directory) = executable.parent() else { return false };
    directory.ends_with("Contents/MacOS")
        && directory.ancestors().nth(2).and_then(std::path::Path::extension).is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
}

/// Windows shows a window's big icon (`ICON_BIG`) in the taskbar and Alt+Tab; eframe sets only the
/// small one, so the taskbar would show a generic icon. Set the big one too.
#[cfg(windows)]
fn set_taskbar_icon(w: &winit::window::Window) {
    use winit::platform::windows::WindowExtWindows as _;
    // An icon that can't be made leaves the generic one: nothing else depends on it.
    if let Some(i) = icon().and_then(|i| winit::window::Icon::from_rgba(i.rgba, i.width, i.height).ok()) {
        w.set_taskbar_icon(Some(i));
    }
}

/// Directory for saved settings, UI state, and error logs: a Nightly launch's validated profile,
/// else `TEXTURECRAFT_DATA_DIR` (when non-empty, as a Stable package wrapper sets it), else
/// eframe's own folder for this app.
fn storage_dir() -> Option<std::path::PathBuf> {
    settings_folder(
        launch_profile::current().root(),
        std::env::var_os(DATA_DIR_ENV).filter(|v| !v.is_empty()).map(std::path::PathBuf::from),
        eframe::storage_dir(APP_NAME),
    )
}

/// The settings folder, in the order a launch decides it: a Nightly profile, a Stable wrapper's
/// `TEXTURECRAFT_DATA_DIR`, else eframe's own folder for this app.
///
/// The last one is passed in rather than left to eframe. With `with_app_id` set (the Linux window
/// class the Stable entry needs), eframe derives its folder from the app id, so Stable's `app.ron`
/// — window state and the user's export presets — would move to `ai.storyteller.texturecraft` while
/// `ui.json` and `errors.log` stayed behind. `persistence_path` therefore names the file explicitly.
fn settings_folder(
    profile: Option<&std::path::Path>,
    wrapper_dir: Option<std::path::PathBuf>,
    legacy: Option<std::path::PathBuf>,
) -> Option<std::path::PathBuf> {
    profile.map(std::path::Path::to_path_buf).or(wrapper_dir).or(legacy)
}

/// Preferences needed before opening the initial project or window, with legacy storage fallback.
fn saved_prefs(ui_file: Option<&std::path::Path>, persistence_path: Option<&std::path::Path>) -> texturecraft_ui_egui::state::Prefs {
    if let Some(ui) = ui_file.and_then(ui_state_store::read) {
        return ui.prefs;
    }

    let file = persistence_path.map(std::path::Path::to_path_buf).or_else(|| storage_dir().map(|folder| folder.join("app.ron")));
    let saved = file.and_then(|file| std::fs::read_to_string(file).ok());
    let entries = saved.and_then(|text| ron::from_str::<std::collections::HashMap<String, String>>(&text).ok());
    entries.and_then(|entries| ron::from_str::<UiState>(entries.get("ui")?).ok()).map(|ui| ui.prefs).unwrap_or_default()
}

/// The app with what only the desktop process owns: the hook that ends the Nightly session record.
struct Shell {
    app: TextureCraftApp,
    /// Runs once when the window closes. On macOS that is the only place a clean quit is handled:
    /// Cmd+Q ends the process inside AppKit's terminate, after eframe's `on_exit` and before
    /// `eframe::run_native` returns, so the Nightly session record is finished here, not there.
    exit_hook: Option<Box<dyn FnOnce()>>,
    /// The pen reader for the main window (craft-tablet); `None` without a window.
    tablet: Option<craft::tablet::egui::Tablet>,
    #[cfg(windows)]
    pen_contacts: texturecraft_ui_egui::framework::PenContacts,
    /// The options a restart after a driver reset starts with ([`launch_options`])
    restart_options: Vec<OsString>,
    restart_host: Box<dyn gpu_restart::RestartHost>,
}

impl Shell {
    /// After a driver reset the app has saved the project and the window cannot draw: tell the
    /// user, end this run as a close would and start TextureCraft again
    fn restart_after_gpu_reset(&mut self) {
        let Some(reset) = self.app.gpu_reset().cloned() else {
            return;
        };

        // The pipeline cache is not saved: it would read from the lost device
        let exit_hook = self.exit_hook.take();
        let finish = || {
            texturecraft_engine::link_cmds::stop_running_cooks();
            if let Some(hook) = exit_hook {
                hook();
            }
        };
        let restarted = gpu_restart::restart(&reset, &self.restart_options, self.restart_host.as_mut(), finish);
        log::logger().flush();
        std::process::exit(if restarted { 0 } else { 1 });
    }
}

impl eframe::App for Shell {
    fn auto_save_interval(&self) -> std::time::Duration {
        self.app.auto_save_interval()
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.app.save(storage);
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        // Deliver pen pressure and Wayland pointer input before the app handles input
        if let Some(tablet) = self.tablet.as_mut() {
            #[cfg(windows)]
            self.pen_contacts.mark_input(raw);
            tablet.raw_input_hook(ctx, raw);
        }

        // The app's own hook: input held back while a released stroke commits replays in order
        self.app.raw_input_hook(ctx, raw);

        // The app's hook is the first to see a driver reset, before anything draws
        self.restart_after_gpu_reset();
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.app.logic(ctx, frame);
        self.restart_after_gpu_reset();
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        texturecraft_ui_egui::framework::before_ui(ui.ctx(), &*frame);
        self.app.ui(ui, frame);
        self.restart_after_gpu_reset();
    }

    fn on_exit(&mut self) {
        // The app's background jobs stop before the cooks they may be waiting on
        self.app.end_jobs();
        // A normal quit: what this run autosaved needs no recovery
        self.app.finish_session();

        // MaterialCraft cooks must not outlive the desktop process
        texturecraft_engine::link_cmds::stop_running_cooks();

        self.app.save_shader_cache();

        if let Some(hook) = self.exit_hook.take() {
            hook();
        }
    }
}

/// Agents in the open window: while agents may use TextureCraft (with the suite's `AI-MCP` flag the
/// ArtCraft Launcher's switch, Settings › AI agents; without it Edit › Settings › AI Agents › *Let AI
/// agents use this window*), the agent link serves the control channel for `texturecraft-cli mcp` and publishes
/// `agent-connection.json` in the settings folder `dir` (`texturecraft_ui_egui::agents`), with the
/// agent settings Edit › Settings › AI Agents saves there. `--control` manages its own server for the
/// whole run instead.
fn agents(ctx: &egui::Context, dir: Option<std::path::PathBuf>, control: Option<u16>) -> texturecraft_ui_egui::agents::Agents {
    use texturecraft_automation::agents::{LAUNCHER_APP_ID, read_agents_file, write_settings};
    // A file a crashed (or, on macOS, quit) launch left behind names a port nothing serves.
    if let Some(dir) = &dir {
        craft::control::agents::remove_stale_connection(dir);
    }
    let wake = ctx.clone();
    let switch = craft::control::agents::AgentSwitch::watch(LAUNCHER_APP_ID, move || wake.request_repaint());
    // The settings and the consent from one read, so they come from the same saved revision.
    let (settings, connect_agents) = dir.as_deref().map(read_agents_file).unwrap_or_default();
    let save_dir = dir.clone();
    let save: texturecraft_ui_egui::agents::SaveFn = Box::new(move |settings, connect_agents| match &save_dir {
        Some(dir) => write_settings(dir, settings, connect_agents),
        None => Err("TextureCraft has no settings folder, so the agent settings can't be saved".into()),
    });
    let agents = texturecraft_ui_egui::agents::Agents::new(dir, version(), switch, settings, connect_agents, save);
    match control {
        Some(port) => agents.launched_with_control(port),
        None => agents,
    }
}

/// The `--control <port>` server on `127.0.0.1:port`: one JSON request per line, after an `auth` request with the
/// token from `TEXTURECRAFT_CONTROL_TOKEN` or the owner-only token file `texturecraft-cli` reads. The port is bound
/// before the token is made, so an app that cannot listen never replaces a running server's token file. A failure is
/// printed and leaves the app without a control channel.
fn start_control_server(
    port: u16,
    ctx: &egui::Context,
) -> Option<(std::sync::mpsc::Receiver<craft::automation::ControlRequest>, craft::automation::server::Listening)> {
    let listener = match std::net::TcpListener::bind(("127.0.0.1", port)) {
        Ok(listener) => listener,
        Err(e) => {
            eprintln!("texturecraft: control server failed to bind 127.0.0.1:{port}: {e}");
            return None;
        }
    };
    let token = match texturecraft_automation::security::server_token(port) {
        Ok((token, Some(path))) => {
            eprintln!("texturecraft: control token written to {}", path.display());
            token
        }
        Ok((token, None)) => token,
        Err(e) => {
            eprintln!("texturecraft: control server disabled: {e}");
            return None;
        }
    };
    // Production took requests up to 8 MiB (a `ui.set` dock or a large batch); the framework's default is 1 MiB.
    let limits = craft::automation::server::ServerLimits::default().max_request(8 << 20);
    match craft::automation::server::serve_with(listener, token, craft::ui::runtime::windows::WindowHost::of(ctx), limits) {
        Ok(served) => {
            eprintln!("texturecraft: control server listening on {}", served.1.addr);
            Some(served)
        }
        Err(e) => {
            eprintln!("texturecraft: control server disabled: {e}");
            None
        }
    }
}

/// The options a restart starts with: this launch's Nightly profile (with the terminator the
/// profile pair needs before other options) and `--gpu` / `--power-pref`
fn launch_options(profile: &Profile, restart_options: Vec<OsString>) -> Vec<OsString> {
    let mut options = Vec::new();
    if let Profile::NightlyV1(root) = profile {
        options.extend([craft::nightly::LAUNCH_PROFILE_FLAG.into(), craft::nightly::NIGHTLY_V1_CONTRACT.into(), craft::nightly::PROFILE_ROOT_FLAG.into()]);
        options.extend([root.as_os_str().to_owned(), "--".into()]);
    }
    options.extend(restart_options);
    options
}

/// A script driving the app gets no network check and no update prompt over its window.
fn checks_for_updates_at_start(control: Option<u16>) -> bool {
    control.is_none()
}

/// The AppUserModelID a Nightly window is grouped under, set before any native window exists.
fn initialize_nightly_process_identity() -> Result<(), process_identity::IdentityError> {
    process_identity::initialize(build_flavor::COMPILED == build_flavor::BuildFlavor::NightlyV1, os_window::id_for(LaunchIdentity::NightlyV1))
}

/// Whether a refusal may also open a native message box. Standard error always carries the reason;
/// this only adds a box where one renders without the app's event loop. Never on macOS: rfd's alert
/// there needs the AppKit run loop this start has not reached, so a refused nightly launch hung in
/// an invisible modal instead of exiting (GridCraft Mac smoke, 2026-11-26).
fn refusal_dialog(flavor: build_flavor::BuildFlavor, desktop_session: bool, macos: bool) -> bool {
    build_flavor::needs_native_error(flavor, desktop_session) && !macos
}

/// A refused Nightly start explains itself in a dialog where the desktop shows one without the
/// app's run loop (Windows, X11/Wayland); macOS gets the standard-error line only.
fn report_launch_profile_error(error: &str) {
    eprintln!("texturecraft: {error}");
    let desktop_session = cfg!(windows)
        || cfg!(target_os = "macos")
        || (cfg!(target_os = "linux") && ["DISPLAY", "WAYLAND_DISPLAY"].into_iter().any(|key| std::env::var_os(key).is_some_and(|v| !v.is_empty())));
    if refusal_dialog(build_flavor::COMPILED, desktop_session, cfg!(target_os = "macos")) {
        if let Err(error) = initialize_nightly_process_identity() {
            eprintln!("texturecraft: {error}");
            return;
        }

        #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
        let _ = rfd::MessageDialog::new()
            .set_title(os_window::name_for(LaunchIdentity::NightlyV1))
            .set_description(error)
            .set_level(rfd::MessageLevel::Error)
            .set_buttons(rfd::MessageButtons::Ok)
            .show();
    }
}

/// Select the immutable launch profile before any startup service or side effect, and answer
/// version queries before root validation, logging, IPC or a window. `None` means the launch is
/// already answered and the process returns.
fn prepare_launch() -> Option<Vec<OsString>> {
    let argv: Vec<OsString> = std::env::args_os().skip(1).collect();
    // Plain `--version` / `-V` is answered immediately with nothing but standard output written,
    // even in a minimal environment without home/data variables.
    if build_flavor::COMPILED == build_flavor::BuildFlavor::NightlyV1 && build_flavor::version_query(&argv) {
        use std::io::Write as _;
        let _ = writeln!(std::io::stdout(), "{}", build_flavor::version(build_flavor::COMPILED));
        return None;
    }

    let early = launch_profile::prepare(build_flavor::COMPILED, argv).unwrap_or_else(|error| {
        report_launch_profile_error(&error.to_string());
        std::process::exit(2)
    });
    // Launcher's `--launch-profile nightly-v1 --profile-root <dir> --version`: `craft-nightly`
    // skips root validation and profile installation for version queries.
    if build_flavor::COMPILED == build_flavor::BuildFlavor::NightlyV1 && early.is_version_query() {
        use std::io::Write as _;
        let _ = writeln!(std::io::stdout(), "{}", build_flavor::version(build_flavor::COMPILED));
        return None;
    }

    let identity = if early.profile.is_nightly() { LaunchIdentity::NightlyV1 } else { LaunchIdentity::Stable };
    if let Err(error) = initialize_nightly_process_identity().map_err(|error| error.to_string()).and_then(|()| os_window::select_identity(identity)) {
        report_launch_profile_error(&error);
        std::process::exit(2);
    }
    if let Profile::NightlyV1(root) = launch_profile::current() {
        // Every data folder follows the profile before the first one is used.
        texturecraft_ui_egui::set_data_root(root.clone());
        texturecraft_ui_egui::os_window::set_display_version(build_flavor::BUILT_VERSION.to_owned());
    }
    Some(early.passthrough_args)
}

/// The launch arguments as text. A Nightly protocol argument is a path the app opens, so a value
/// that is not valid Unicode is refused rather than silently replaced.
fn launch_arguments(arguments: Vec<OsString>) -> Result<Vec<String>, String> {
    arguments.into_iter().map(|value| value.into_string().map_err(|_| "an argument is not valid Unicode".to_string())).collect()
}

fn main() {
    // Stable handles --finish-update on Windows while the launcher updates Nightly
    #[cfg(windows)]
    if build_flavor::COMPILED == build_flavor::BuildFlavor::Stable
        && let Some(result) = craft::update::self_update::finish(&texturecraft_ui_egui::UPDATE_APP, &std::env::args_os().skip(1).collect::<Vec<_>>())
    {
        std::process::exit(i32::from(result.is_err()));
    }

    let Some(arguments) = prepare_launch() else {
        return;
    };

    let nightly = launch_profile::current().is_nightly();
    let args = match launch_arguments(arguments).and_then(parse_args_from) {
        Ok(Some(a)) => a,
        Ok(None) => return,
        Err(e) => {
            eprintln!("texturecraft: {e}");
            std::process::exit(2);
        }
    };

    // Keep the control token out of the shared temp folder for a private Nightly profile
    if nightly && args.control.is_some() {
        eprintln!("texturecraft: TextureCraft Nightly cannot start a control server (--control); use the stable app or texturecraft-cli");
        std::process::exit(2);
    }

    // Errors before the window opens speak the system's language; the app then applies the saved one
    texturecraft_ui_egui::i18n::set_language(texturecraft_ui_egui::i18n::os_language());
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // A message box needs the main thread on macOS; other threads' panics are only logged
        fatal(&format!("internal error: {info}{}", texturecraft_ui_egui::gpu_incident::crash_report()), std::thread::current().name() == Some("main"));
        previous_hook(info);
    }));

    // Scripted runs use temporary files to protect saved settings
    let no_prefs_path =
        std::env::var_os("TEXTURECRAFT_NO_PREFS").map(|_| std::env::temp_dir().join(format!("texturecraft-noprefs-{}.ron", std::process::id())));

    // An explicit eframe path keeps app.ron beside ui.json despite the app ID
    let persistence_path = no_prefs_path.clone().or_else(|| storage_dir().map(|dir| dir.join("app.ron")));
    let ui_file = no_prefs_path.as_ref().map(|path| path.with_extension("json")).or_else(|| storage_dir().map(|folder| folder.join("ui.json")));
    let diagnostic_log = texturecraft_engine::log::gpu_diagnostics_enabled()
        .then(|| std::env::var_os("TEXTURECRAFT_GPU_DIAGNOSTICS_LOG"))
        .flatten()
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from);
    if let Some(log) = diagnostic_log.or_else(|| {
        ui_file.as_ref().map(|file| if persistence_path.is_some() { file.with_extension("performance.log") } else { file.with_file_name("performance.log") })
    }) {
        texturecraft_engine::log::set_performance_log_path(log);
    }
    if let Some(file) = &ui_file {
        let _ = ui_state_store::FILE.set(file.clone());
    }
    let prefs = saved_prefs(ui_file.as_deref(), persistence_path.as_deref());

    // The worker pool's size can only be set before its first job
    prefs.apply_work_threads();
    prefs.apply_resource_limits();
    let session = initial_session(&args);

    // Xwayland can forward pen input as pointer events on Wayland desktops
    #[cfg(target_os = "linux")]
    let use_xwayland_for_pen = xwayland_pen::opens_through_xwayland();
    #[cfg(not(target_os = "linux"))]
    let use_xwayland_for_pen = false;
    let backend = if use_xwayland_for_pen { craft::host::target::Backend::X11 } else { craft::host::target::Backend::from_env() };
    let frame_decision = TitleBar::decide(prefs.system_title_bar, backend);
    let title_bar = TitleBar::of(&frame_decision.frame);

    let mut viewport = egui::ViewportBuilder::default()
        .with_app_id(os_window::app_id())
        .with_title(os_window::name())
        .with_inner_size(DEFAULT_SIZE)
        .with_min_inner_size(MIN_SIZE);
    if let Some(i) = icon() {
        viewport = viewport.with_icon(i);
    }

    let viewport = texturecraft_ui_egui::titlebar::viewport(&frame_decision, viewport);
    let mut options = eframe::NativeOptions { viewport, renderer: eframe::Renderer::Wgpu, persistence_path, ..Default::default() };
    #[cfg(target_os = "linux")]
    if use_xwayland_for_pen {
        use winit::platform::x11::EventLoopBuilderExtX11 as _;

        options.event_loop_builder = Some(Box::new(|builder| {
            builder.with_x11();
        }));
        let notice = texturecraft_ui_egui::i18n::trf(
            "Opening the window through Xwayland for pen input. Set {variable}=1 to keep Wayland.",
            &[("variable", &xwayland_pen::NATIVE_WAYLAND_VARIABLE)],
        );
        eprintln!("texturecraft: {notice}");
    }

    if let Err(e) = gpu::configure(&mut options, args.gpu, args.power_pref) {
        fatal(&e.to_string(), true);
        std::process::exit(2);
    }

    let control = args.control;
    let confined = args.roots;
    let restart_options = launch_options(launch_profile::current(), args.restart_options);
    let restart_host = Box::new(gpu_restart::SystemRestart { controlled: control.is_some() });

    // Agent discovery applies only to the persistent non-nightly profile
    let agents_dir = (!nightly && no_prefs_path.is_none()).then(storage_dir);

    // A per-profile owner record detects unclean exits without recording document details
    let (nightly_session, session_health_warning) = match nightly_session::Session::begin_with_health(
        launch_profile::current().root(),
        build_flavor::BUILT_VERSION,
        Some(env!("TEXTURECRAFT_BUILD_SHA")),
    ) {
        Ok(state) => state,
        Err(error) => {
            log::warn!("Nightly session health is unavailable: {error}");
            (None, true)
        }
    };
    let previous_nightly_unclean = nightly_session.as_ref().is_some_and(nightly_session::Session::previous_unclean);

    // Keep the record until a window has posted the interruption notice
    let unclean_notice_shown = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let notice_shown_in_window = unclean_notice_shown.clone();
    let nightly_session: nightly_session::Shared = std::sync::Arc::new(std::sync::Mutex::new(nightly_session));

    // AppKit terminates the process without returning from run_native, so macOS needs the exit hook
    let finish_at_exit = {
        let shared = nightly_session.clone();
        let shown = unclean_notice_shown.clone();
        move || nightly_session::finish_once(&shared, shown.load(std::sync::atomic::Ordering::Relaxed))
    };
    let window_name = os_window::name();
    let result = eframe::run_native(
        window_name,
        options,
        Box::new(move |cc| {
            #[cfg(windows)]
            if let Some(w) = cc.winit_window() {
                set_taskbar_icon(w);
            }

            texturecraft_ui_egui::framework::install(&cc.egui_ctx, frame_decision, backend)?;
            TextureCraftApp::configure_shader_cache(build_flavor::BUILT_VERSION);
            let mut app = TextureCraftApp::new(cc, session);
            app.title_bar = title_bar;
            app.set_startup_update_check(checks_for_updates_at_start(control));
            if let Some(port) = control {
                if let Some((requests, listening)) = start_control_server(port, &cc.egui_ctx) {
                    app.control = Some(craft::automation::ControlChannel::new(requests));
                    app.control_server = Some(listening);
                    app.control_confined = confined;
                }
            } else {
                // A scripted run gets no recovery dialog over its window
                app.watch_sessions();
            }
            if let Some(dir) = agents_dir {
                app.agents = Some(agents(&cc.egui_ctx, dir, control));
            }
            if previous_nightly_unclean || session_health_warning {
                app.banner = Some(if previous_nightly_unclean { Banner::NightlyUnclean } else { Banner::NightlyHealth });
                notice_shown_in_window.store(previous_nightly_unclean, std::sync::atomic::Ordering::Relaxed);
            }
            let tablet = craft::tablet::egui::Tablet::start(&cc.egui_ctx, cc.winit_window().cloned(), craft::tablet::egui::Options::new("texturecraft"));
            Ok(Box::new(Shell {
                app,
                exit_hook: Some(Box::new(finish_at_exit)),
                tablet: Some(tablet),
                #[cfg(windows)]
                pen_contacts: Default::default(),
                restart_options,
                restart_host,
            }))
        }),
    );

    // Close the session record on controlled return, including handled startup errors
    nightly_session::finish_once(&nightly_session, unclean_notice_shown.load(std::sync::atomic::Ordering::Relaxed));
    if let Err(e) = result {
        fatal(&e.to_string(), true);
        std::process::exit(1);
    }
}

/// The file startup errors and crashes are appended to, beside the saved settings.
fn error_log() -> Option<std::path::PathBuf> {
    storage_dir().map(|d| d.join("errors.log"))
}

/// Append a line with the time (Unix seconds) and the app version; true when it was written.
fn append_line(file: &std::path::Path, msg: &str) -> bool {
    use std::io::Write as _;
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let open = || std::fs::OpenOptions::new().create(true).append(true).open(file);
    file.parent().is_some_and(|d| std::fs::create_dir_all(d).is_ok()) && open().and_then(|mut f| writeln!(f, "[{secs}] {}: {msg}", version())).is_ok()
}

/// An error that ends the app: printed, logged, and (with `dialog`) shown in a message box, since
/// the Windows desktop app has no console and would otherwise close without a word.
fn fatal(msg: &str, dialog: bool) {
    eprintln!("texturecraft: {msg}");
    let log = error_log().filter(|f| append_line(f, msg));
    if dialog {
        use texturecraft_ui_egui::i18n::{tr, trf};
        let saved = log.map(|f| format!("\n\n{}", trf("Details saved to {file}", &[("file", &f.display())]))).unwrap_or_default();
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title(os_window::name())
            .set_description(format!("{}\n\n{msg}{saved}", tr("TextureCraft had to close:")))
            .set_buttons(rfd::MessageButtons::Ok)
            .show();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_bundles_keep_their_own_icon_and_standalone_runs_leave_a_margin() {
        use std::path::Path;
        let bundled = Path::new("/Applications/TextureCraft Nightly.app/Contents/MacOS/texturecraft");
        let standalone = Path::new("target/release/texturecraft");

        for nightly in [false, true] {
            let bundle = window_icon(true, Some(bundled), nightly).unwrap();
            let dock = window_icon(true, Some(standalone), nightly).unwrap();
            let desktop = window_icon(false, Some(bundled), nightly).unwrap();

            assert!(bundle.is_empty(), "eframe must leave the bundle icon in place");
            let opaque_span = |icon: &egui::IconData| {
                let middle = icon.rgba.chunks_exact(icon.width as usize * 4).nth(icon.height as usize / 2).unwrap();
                let mut pixels = middle.as_chunks::<4>().0.iter();
                let left = pixels.position(|pixel| pixel[3] > 0).unwrap();
                let right = pixels.rev().position(|pixel| pixel[3] > 0).unwrap();
                assert_eq!(left, right, "the icon stays centred");
                icon.width as usize - left - right
            };
            assert!(opaque_span(&dock) < dock.width as usize);
            assert_eq!(opaque_span(&desktop), desktop.width as usize);
        }
    }

    /// `texturecraft-cli mcp` finds the window's connection file in the folder the app keeps its
    /// settings in; it looks it up without eframe, so the two must name the same folder.
    #[test]
    fn the_cli_looks_for_agents_in_the_apps_settings_folder() {
        assert_eq!(texturecraft_automation::agents::stable_settings_dir(), eframe::storage_dir(APP_NAME));
    }

    #[test]
    fn parses_gpu_and_power_preference_args() {
        let args = parse_args_from(["--gpu".to_string(), "nvidia".to_string()]).unwrap().unwrap();

        assert_eq!(args.gpu.as_deref(), Some("nvidia"));
        assert_eq!(args.power_pref, None);

        let args = parse_args_from(["--power-pref".to_string(), "high".to_string()]).unwrap().unwrap();

        assert_eq!(args.power_pref, Some(eframe::wgpu::PowerPreference::HighPerformance));

        let args = parse_args_from(["--power-pref".to_string(), "low".to_string(), "--gpu".to_string(), "3080".to_string()]).unwrap().unwrap();

        assert_eq!(args.power_pref, Some(eframe::wgpu::PowerPreference::LowPower));
        assert_eq!(args.gpu.as_deref(), Some("3080"));
    }

    #[test]
    fn parses_and_validates_control_roots() {
        let dir = std::env::current_dir().unwrap().to_string_lossy().into_owned();
        let file = std::env::current_exe().unwrap().to_string_lossy().into_owned();

        assert!(!parse_args_from(["--empty".to_owned()]).unwrap().unwrap().roots);
        for flag in ["--read-root", "--write-root", "--automation-read-root", "--automation-write-root"] {
            let args = parse_args_from([flag.to_owned(), dir.clone()]).unwrap().unwrap();
            assert!(args.roots, "{flag}");
            assert!(parse_args_from([flag.to_owned()]).is_err(), "{flag} needs a directory");
            assert!(parse_args_from([flag.to_owned(), file.clone()]).is_err(), "{flag} rejects files");
        }
    }

    #[test]
    fn stable_settings_stay_in_the_folder_eframe_used_before_the_app_id() {
        let legacy = std::path::PathBuf::from("/legacy/TextureCraft");
        // Stable, no wrapper folder: the folder eframe picked for `APP_NAME` before `with_app_id`
        // existed, so `app.ron` (window state and the export presets stored in it) does not move.
        let folder = settings_folder(None, None, Some(legacy.clone())).expect("a legacy folder");
        assert_eq!(folder.join("app.ron"), legacy.join("app.ron"));
        // A Stable wrapper's data folder still wins, which is what #801's packaging expects.
        let wrapper = std::path::PathBuf::from("/wrapper/data");
        assert_eq!(settings_folder(None, Some(wrapper.clone()), Some(legacy.clone())), Some(wrapper.clone()));
        // A Nightly profile wins over both, so no Stable folder is ever read.
        assert_eq!(settings_folder(Some(std::path::Path::new("/profile")), Some(wrapper), Some(legacy)), Some(std::path::PathBuf::from("/profile")));
        // Nothing resolvable: there is no folder to fall back to and eframe keeps its own default.
        assert_eq!(settings_folder(None, None, None), None);
        // The app's wiring: with no profile and no wrapper folder, `app.ron` sits beside `ui.json`
        // in eframe's folder for `APP_NAME`, not in the folder of the app id `with_app_id` sets.
        if std::env::var_os(DATA_DIR_ENV).is_none()
            && !launch_profile::current().is_nightly()
            && let Some(stable) = eframe::storage_dir(APP_NAME)
        {
            assert_eq!(storage_dir(), Some(stable.clone()));
            assert_eq!(storage_dir().map(|dir| dir.join("app.ron")), Some(stable.join("app.ron")));
        }
    }

    #[test]
    fn a_file_after_the_delimiter_is_a_file_even_when_it_looks_like_an_option() {
        let args = parse_args_from(["--".to_string(), "--version".to_string()]).unwrap().unwrap();
        assert_eq!(args.file.as_deref(), Some("--version"));
        let args = parse_args_from(["--".to_string(), "--launch-profile".to_string()]).unwrap().unwrap();
        assert_eq!(args.file.as_deref(), Some("--launch-profile"));
        // Options before the delimiter still parse as options.
        let args = parse_args_from(["--gpu".to_string(), "nvidia".to_string(), "--".to_string(), "a.glb".to_string()]).unwrap().unwrap();
        assert_eq!((args.gpu.as_deref(), args.file.as_deref()), (Some("nvidia"), Some("a.glb")));
        // One window opens one project: extra files after the delimiter are ignored, in that order.
        let args = parse_args_from(["--".to_string(), "a.glb".to_string(), "b.glb".to_string()]).unwrap().unwrap();
        assert_eq!(args.file.as_deref(), Some("a.glb"));
    }

    #[test]
    fn launch_arguments_refuse_a_name_that_is_not_unicode() {
        assert_eq!(launch_arguments(vec![OsString::from("--version")]).unwrap(), vec!["--version".to_string()]);
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt as _;
            assert!(launch_arguments(vec![OsString::from_vec(vec![b'a', 0xff, b'b'])]).is_err());
        }
    }

    /// After a driver reset the new process must start in the same profile, on the same GPU, with the saved project
    #[test]
    fn a_restart_keeps_the_profile_and_the_gpu_choice_and_opens_the_project() {
        use launch_profile::{BuildFlavor, StartupOptions};

        let spec = profile_root::spec();
        let root = std::path::PathBuf::from(if cfg!(windows) { r"C:\NightlyData\profiles\texturecraft" } else { "/nightly-data/profiles/texturecraft" });
        for (flavor, profile) in [(BuildFlavor::Stable, Profile::Stable), (BuildFlavor::NightlyV1, Profile::NightlyV1(root))] {
            for gpu in [Vec::new(), vec![OsString::from("--gpu"), OsString::from("nvidia")]] {
                let arguments = gpu_restart::restart_arguments(&launch_options(&profile, gpu.clone()), Some(std::path::Path::new("--copy.tcraft")));

                let launch = craft::nightly::parse_startup(flavor, &spec, arguments.clone(), &StartupOptions::new()).unwrap();
                let args = parse_args_from(launch_arguments(launch.passthrough_args).unwrap()).unwrap().unwrap();

                assert_eq!(launch.profile, profile, "{arguments:?}");
                assert_eq!(args.file.as_deref(), Some("--copy.tcraft"), "{arguments:?}");
                assert_eq!(args.restart_options, gpu, "{arguments:?}");
            }
        }
    }

    #[test]
    fn rejects_missing_or_invalid_gpu_args() {
        assert!(parse_args_from(["--gpu".to_string()]).is_err());
        assert!(parse_args_from(["--power-pref".to_string()]).is_err());
        assert!(parse_args_from(["--power-pref".to_string(), "unrecognized".to_string()]).is_err());
    }

    #[test]
    fn errors_are_appended_to_the_log_in_a_new_folder() {
        let dir = std::env::temp_dir().join(format!("texturecraft-errlog-test-{}", std::process::id()));
        let file = dir.join("nested").join("errors.log");
        assert!(append_line(&file, "first"));
        assert!(append_line(&file, "second"));
        let text = std::fs::read_to_string(&file).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].ends_with(&format!("{}: first", version())) && lines[1].ends_with(": second"), "{text}");
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(!append_line(std::path::Path::new(""), "no folder"), "a path without a folder is refused");
    }

    #[test]
    fn startup_preferences_use_ui_json_then_legacy_storage_then_defaults() {
        let ron_path = std::env::temp_dir().join(format!("texturecraft-titlebar-test-{}.ron", std::process::id()));
        let json_path = ron_path.with_extension("json");
        for on in [false, true] {
            let mut ui = UiState::default();
            ui.prefs.system_title_bar = on;
            ui.prefs.project_open_limit_gib = 16;

            // Written as eframe writes it: a pretty RON map of RON strings
            let kv = std::collections::HashMap::from([("ui".to_string(), ron::to_string(&ui).unwrap())]);
            std::fs::write(&ron_path, ron::Options::default().to_string_pretty(&kv, Default::default()).unwrap()).unwrap();

            let legacy = saved_prefs(None, Some(&ron_path));
            assert_eq!(legacy.system_title_bar, on);
            assert_eq!(legacy.project_open_limit_gib, 16);

            ui.prefs.system_title_bar = !on;
            ui.prefs.project_open_limit_gib = 32;
            std::fs::write(&json_path, serde_json::to_vec(&ui).unwrap()).unwrap();

            let current = saved_prefs(Some(&json_path), Some(&ron_path));
            assert_eq!(current.system_title_bar, !on, "ui.json comes first");
            assert_eq!(current.project_open_limit_gib, 32);
        }

        std::fs::write(&json_path, "not json").unwrap();
        std::fs::write(&ron_path, "not ron").unwrap();
        assert_eq!(saved_prefs(Some(&json_path), Some(&ron_path)), texturecraft_ui_egui::state::Prefs::default());
        std::fs::remove_file(&json_path).unwrap();
        std::fs::remove_file(&ron_path).unwrap();
        assert_eq!(saved_prefs(Some(&json_path), Some(&ron_path)), texturecraft_ui_egui::state::Prefs::default());
    }

    /// How far the test's drag moves the mouse in one frame, in points
    const DRAG_STEP: egui::Vec2 = egui::vec2(80.0, 0.0);

    /// Points within which a put-back lands on the press point (the system rounds it to whole pixels)
    const PUT_BACK_REACH: f32 = 1.0;

    /// One frame of the window: the system's events go through the window's raw input hook (the harness runs it before
    /// every pass, as eframe does); returns what the app asked of the window
    fn window_frame(harness: &mut egui_kittest::Harness<'static, Shell>, events: Vec<egui::Event>) -> Vec<egui::ViewportCommand> {
        harness.input_mut().events.extend(events);
        harness.step();
        harness.output().viewport_output.get(&egui::ViewportId::ROOT).map(|viewport| viewport.commands.clone()).unwrap_or_default()
    }

    /// Holding the fill's preview square in the window holds the system's pointer: put back to the press point every frame, or locked where the system
    /// locks it. The pad asks the framework for the hold; the window's commands are where the user sees it.
    #[test]
    fn the_window_holds_the_pointer_while_the_preview_square_is_held() {
        let session = Session::new_project("Hold", texturecraft_engine::geom::primitives::sphere(1.0, 48, 24), "builtin:sphere", None, 128).unwrap();
        let builder = egui_kittest::Harness::builder()
            .with_size(egui::vec2(DEFAULT_SIZE[0], DEFAULT_SIZE[1]))
            .with_context_setup(texturecraft_ui_egui::framework::install_headless);
        let mut harness = builder.build_eframe(|cc| Shell {
            app: TextureCraftApp::new(cc, session),
            exit_hook: None,
            tablet: None,
            #[cfg(windows)]
            pen_contacts: Default::default(),
            restart_options: Vec::new(),
            restart_host: Box::new(gpu_restart::SystemRestart { controlled: true }),
        });
        harness.run_steps(4);
        let layer = harness.state_mut().app.run("layer.add.fill", serde_json::json!({})).unwrap()["layer"].clone();
        harness.state_mut().app.run("layer.fill.projection", serde_json::json!({"layer": layer, "projection": "triplanar"})).unwrap();
        harness.run_steps(2);

        let pad = egui_kittest::kittest::Queryable::get_by_label(&harness, "Move on model").rect().center();
        let press = egui::Event::PointerButton { pos: pad, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE };
        let pressed = window_frame(&mut harness, vec![egui::Event::PointerMoved(pad), press]);
        let locked = pressed.contains(&egui::ViewportCommand::CursorGrab(egui::CursorGrab::Locked));

        // A locked pointer stays still and the system reports only its raw motion
        let mut moves = vec![egui::Event::MouseMoved(DRAG_STEP)];
        if !locked {
            moves.push(egui::Event::PointerMoved(pad + DRAG_STEP));
        }
        let moved = window_frame(&mut harness, moves);
        let put_back = moved.iter().any(|command| matches!(command, egui::ViewportCommand::CursorPosition(to) if to.distance(pad) <= PUT_BACK_REACH));

        assert!(locked || put_back, "the window puts the pointer back where the press began, so it never leaves: {moved:?}");
        let seen = harness.ctx.input(|input| input.pointer.latest_pos());
        assert!(seen.is_some_and(|seen| seen.distance(pad + DRAG_STEP) <= PUT_BACK_REACH), "the app reads the whole move: {seen:?}");
    }
}

#[cfg(test)]
mod refusal_dialog_tests {
    use super::refusal_dialog;
    use crate::build_flavor::BuildFlavor;

    #[test]
    fn a_refusal_never_blocks_on_a_modal_before_the_event_loop_on_macos() {
        assert!(refusal_dialog(BuildFlavor::NightlyV1, true, false), "a desktop refusal still shows the box where one renders");
        assert!(!refusal_dialog(BuildFlavor::NightlyV1, true, true), "macOS has no run loop yet: the modal would hang");
        assert!(!refusal_dialog(BuildFlavor::NightlyV1, false, false), "a headless session has no box");
        assert!(!refusal_dialog(BuildFlavor::Stable, true, false), "only a nightly refusal explains itself in a box");
    }
}

#[cfg(test)]
mod control_server_tests {
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::net::{TcpListener, TcpStream};
    use std::time::Duration;

    use serde_json::{Value, json};

    /// A token the app accepts that is not the framework's 64 hex digits: any 16 to 1024 printable characters
    const TOKEN: &str = "Tc-control_Token.20!";

    fn connect(addr: std::net::SocketAddr) -> (TcpStream, BufReader<TcpStream>) {
        let stream = TcpStream::connect(addr).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let reader = BufReader::new(stream.try_clone().unwrap());
        (stream, reader)
    }

    /// Sends `line` and reads one reply; `None` once the server has closed the connection
    fn call(w: &mut TcpStream, r: &mut BufReader<TcpStream>, line: &str) -> Option<Value> {
        writeln!(w, "{line}").ok()?;
        let mut reply = String::new();
        (r.read_line(&mut reply).ok()? > 0).then(|| serde_json::from_str(&reply).unwrap())
    }

    fn auth(id: u32, token: &str) -> String {
        json!({"id": id, "method": "auth", "params": {"token": token}}).to_string()
    }

    /// Production's `requests_need_the_token` (`control_server.rs`), against the framework server the app now serves
    /// its `--control` port with, guarded by a token the app accepts: nothing before `auth` is answered, a wrong token
    /// or the token in another case gets no second try, and the token itself unlocks the connection.
    #[test]
    fn requests_need_the_token() {
        let token = texturecraft_automation::security::client_token(0, Some(TOKEN.into())).expect("the app accepts the token");
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let host = craft::ui::runtime::windows::WindowHost::of(&egui::Context::default());
        let (requests, served) =
            craft::automation::server::serve_with(listener, token.clone(), host, craft::automation::server::ServerLimits::default()).unwrap();
        // The app side answers every request with its method name
        std::thread::spawn(move || {
            for request in requests {
                let _ = request.reply.send(json!({"ok": true, "result": request.method}));
            }
        });

        // Anything before `auth` is refused and the connection closed
        let (mut w, mut r) = connect(served.addr);
        let denied = call(&mut w, &mut r, r#"{"id":1,"method":"command.run","params":{"id":"file.open"}}"#).unwrap();
        assert_eq!((denied["ok"].clone(), denied["id"].clone()), (json!(false), json!(1)));
        assert!(call(&mut w, &mut r, r#"{"id":2,"method":"ping"}"#).is_none(), "closed after a refused request");

        // A wrong token of the same length, or the token in another case, is refused and gets no second try
        let wrong = format!("{}?", &token[..token.len() - 1]);
        for refused in [wrong, token.to_ascii_lowercase(), token.to_ascii_uppercase()] {
            assert_eq!(refused.len(), token.len());
            assert_ne!(refused, token);
            let (mut w, mut r) = connect(served.addr);
            assert_eq!(call(&mut w, &mut r, &auth(1, &refused)).unwrap()["ok"], false, "{refused} is refused");
            assert!(call(&mut w, &mut r, &auth(2, &token)).is_none(), "closed after {refused}");
        }

        // The token unlocks the connection
        let (mut w, mut r) = connect(served.addr);
        let ok = call(&mut w, &mut r, &auth(2, &token)).unwrap();
        assert_eq!((ok["ok"].clone(), ok["id"].clone()), (json!(true), json!(2)));
        let pong = call(&mut w, &mut r, r#"{"id":3,"method":"ping"}"#).unwrap();
        assert_eq!((pong["result"].clone(), pong["id"].clone()), (json!("ping"), json!(3)));
    }
}
