//! Headless TextureCraft command line: inspect, script, bake, export and render projects, and
//! serve agents over MCP or JSON lines. Never opens a window. `run` is the whole program, so it can
//! be tested in-process as well as through the binary; `texturecraft-cli --help` lists the
//! subcommands. The conventions are RFC-0018's: exit 0, 1 (a command failed) or 2 (a usage error),
//! results on stdout, `error: <message>` on stderr.
#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

mod args;
mod error;

use std::ffi::OsString;
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};

use clap::CommandFactory;
use serde_json::{Value, json};
use texturecraft_automation::agents;
use texturecraft_automation::security::{client_token, server_token};
use texturecraft_automation::{AuthorizedWorkspace, BridgeClient, DesktopPrefs, Filesystem, Headless, RenderOptions, TexturecraftMcp, rpc};
use texturecraft_engine::formats::{self, ImportedMesh, MeshReport, import_mesh, import_mesh_bytes, mesh_report};

use args::{
    BakeArgs, BatchArgs, Cli, Command, CommandsArgs, ExportArgs, InfoArgs, McpArgs, NewArgs, RenderArgs, RootArgs, RunArgs, ServeArgs, is_project, parse,
};
use error::{CliError, unicode};

/// Writes a line. A closed pipe (`texturecraft-cli info x | head`) is not worth an error: the rest
/// of the output is dropped.
macro_rules! outln {
    ($to:expr, $($arg:tt)*) => {
        drop(writeln!($to, $($arg)*))
    };
}

/// The version `--version` prints after the program's name: `<version> (<commit> <date>)`.
fn version() -> String {
    let sha = env!("TEXTURECRAFT_BUILD_SHA");
    let short = sha.get(..7).unwrap_or(sha);
    let date = env!("TEXTURECRAFT_BUILD_DATE");
    match (short.is_empty(), date.is_empty()) {
        (true, true) => texturecraft_engine::VERSION.to_string(),
        (true, false) => format!("{} ({date})", texturecraft_engine::VERSION),
        _ => format!("{} ({short} {date})", texturecraft_engine::VERSION),
    }
}

/// The command line's clap definition.
pub fn command() -> clap::Command {
    Cli::command().version(version())
}

/// The desktop app's Nightly launch options. The CLI never takes them: a Nightly install ships the
/// GUI only, and a script that passes them to the CLI has the wrong program.
fn launch_profile_argument(args: &[OsString]) -> Option<String> {
    args.iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .find(|arg| ["--launch-profile", "--profile-root"].iter().any(|flag| arg == flag || arg.starts_with(&format!("{flag}="))))
}

/// Run the CLI on its arguments (without the program name), writing results to `out` and
/// diagnostics to `err`. Returns the process exit code: 0 on success, 1 on failure, 2 for a usage
/// error. Help and the version go to `out`, exit 0. `mcp` and `serve` speak on the process's own
/// stdin and stdout.
pub fn run<I, T>(args: I, out: &mut dyn Write, err: &mut dyn Write) -> i32
where
    I: IntoIterator<Item = T>,
    T: Into<OsString>,
{
    run_with(args, out, err, &window_reachable)
}

/// [`run`] as on a computer where `mcp` never finds the open window (no AI-MCP flag and agents not
/// turned on in TextureCraft): what the in-process tests check, whatever the machine running them has.
#[doc(hidden)]
pub fn run_without_window<I, T>(args: I, out: &mut dyn Write, err: &mut dyn Write) -> i32
where
    I: IntoIterator<Item = T>,
    T: Into<OsString>,
{
    run_with(args, out, err, &|| false)
}

/// Whether plain `mcp` can find the open window: the app has a settings folder to publish its
/// connection in, and the suite's AI-MCP flag is on (the launcher's switch decides) or, without it,
/// TextureCraft's own consent is saved there (Edit › Settings › AI Agents › *Let AI agents use this
/// window*) with Allow Agent Control on. Otherwise plain `mcp` works without a window and needs both
/// roots.
fn window_reachable() -> bool {
    agents::settings_dir().is_some_and(|dir| agents::mcp_flag() || agents::own_consent_allows(&dir))
}

fn run_with<I, T>(args: I, out: &mut dyn Write, err: &mut dyn Write, window: &dyn Fn() -> bool) -> i32
where
    I: IntoIterator<Item = T>,
    T: Into<OsString>,
{
    let args: Vec<OsString> = args.into_iter().map(Into::into).collect();
    if let Some(flag) = launch_profile_argument(&args) {
        outln!(err, "error: `{flag}` is a TextureCraft desktop launch option, not a CLI argument");
        return 2;
    }

    // Cache window discovery across validation and dispatch
    let window = {
        let asked = std::cell::OnceCell::new();
        move || *asked.get_or_init(window)
    };
    let cli = match parse(&args, &window) {
        Ok(cli) => cli,
        Err(e) => {
            let to: &mut dyn Write = if e.use_stderr() { err } else { out };
            let _ = write!(to, "{}", e.render());
            return e.exit_code();
        }
    };

    // Work like the desktop app: its saved settings, then the flags, before the first parallel job
    let prefs = cli.prefs.prefs();
    prefs.apply_work_threads();
    prefs.apply_resource_limits();

    match dispatch(cli.command, &prefs, &window, out, err) {
        Ok(()) => 0,
        Err(e) => {
            outln!(err, "error: {e}");
            1
        }
    }
}

fn dispatch(command: Command, prefs: &DesktopPrefs, window: &dyn Fn() -> bool, out: &mut dyn Write, err: &mut dyn Write) -> Result<(), CliError> {
    match command {
        Command::Info(args) => info(&args, prefs, out),
        Command::Commands(args) => commands(&args, prefs, out),
        Command::Run(args) => run_command(&args, prefs, out, err),
        Command::Batch(args) => batch(&args, prefs, out, err),
        Command::Bake(args) => bake(&args, prefs, out, err),
        Command::Export(args) => export(&args, prefs, out, err),
        Command::Render(args) => render(&args, prefs, err),
        Command::New(args) => new(&args, prefs, err),
        Command::Mcp(args) => mcp(&args, prefs, window(), err),
        Command::Serve(args) => serve(&args, prefs, err),
    }
}

fn print(out: &mut dyn Write, v: &Value) {
    outln!(out, "{}", serde_json::to_string_pretty(v).unwrap_or_else(|e| format!("{{\"error\": \"{e}\"}}")));
}

/// A trusted local session on `input`: a project, a mesh file or `builtin:<id>`.
fn open(input: &Path, resolution: Option<u32>, prefs: &DesktopPrefs) -> Result<Headless, CliError> {
    const DEFAULT_BUILTIN_RESOLUTION: u32 = 1024;

    let mut headless = Headless::with_prefs(Headless::default_session()?, Filesystem::TrustedLocal, prefs);
    match input.to_str().and_then(|text| text.strip_prefix("builtin:")) {
        Some(id) => {
            headless.command_run("project.new", json!({"mesh": id, "resolution": resolution.unwrap_or(DEFAULT_BUILTIN_RESOLUTION), "name": id})).map(|_| ())?
        }
        None if is_project(input) => headless.open(unicode(input)?).map(|_| ())?,
        None => headless.import_mesh(unicode(input)?, resolution, None).map(|_| ())?,
    }

    Ok(headless)
}

fn save(h: &mut Headless, out: &Path, err: &mut dyn Write) -> Result<(), CliError> {
    let reply = h.save(Some(unicode(out)?))?;

    outln!(err, "saved {}", reply["path"].as_str().unwrap_or_default());
    if let Some(warning) = reply["warning"].as_str() {
        outln!(err, "warning: {warning}");
    }
    Ok(())
}

fn report_json(r: &MeshReport) -> Value {
    json!({
        "triangles": r.triangles, "vertices": r.vertices, "materials": r.materials, "uvsGenerated": r.uvs_generated,
        "uvOutOfRange": r.uv_out_of_range, "overlapRatio": r.overlap_ratio, "zeroAreaUvTriangles": r.zero_area_uv_triangles, "warnings": r.warnings,
    })
}

fn info(args: &InfoArgs, prefs: &DesktopPrefs, out: &mut dyn Write) -> Result<(), CliError> {
    let file = unicode(&args.input)?;
    if let Some(id) = file.strip_prefix("builtin:") {
        let mesh = texturecraft_engine::geom::primitives::builtin(id).ok_or_else(|| CliError::UnknownBuiltin(id.to_string()))?;
        let report = mesh_report(&mesh).map_err(|e| CliError::Read { path: args.input.clone(), message: e.to_string() })?;
        print(
            out,
            &json!({
                "file": file, "kind": "mesh", "triangles": mesh.triangle_count(), "vertices": mesh.vertex_count(),
                "materials": mesh.materials, "textureSets": mesh.materials, "uv": report_json(&report),
            }),
        );
        return Ok(());
    }

    if !is_project(&args.input) {
        let mesh = import_mesh(&args.input).map_err(|e| CliError::Read { path: args.input.clone(), message: e.to_string() })?;
        print(
            out,
            &json!({
                "file": file, "kind": "mesh", "triangles": mesh.mesh.triangle_count(), "vertices": mesh.mesh.vertex_count(),
                "materials": mesh.mesh.materials, "textureSets": mesh.mesh.materials, "uv": report_json(&mesh.report),
            }),
        );
        return Ok(());
    }

    project_info(open(&args.input, None, prefs)?, file, out, import_mesh_bytes)
}

fn project_info(
    mut headless: Headless,
    file: &str,
    out: &mut dyn Write,
    import: impl FnOnce(&str, &[u8]) -> formats::Result<ImportedMesh>,
) -> Result<(), CliError> {
    let mut inspection = headless.inspect();
    inspection["file"] = json!(file);
    inspection["kind"] = json!("project");
    inspection["uv"] = Value::Null;

    // Release the working layout and secondary UV sets before reporting on the original asset
    let source = headless.session.mesh_source.take();
    drop(headless);
    if let Some((ext, bytes)) = source {
        match import(&format!("mesh.{ext}"), &bytes) {
            Ok(mesh) => inspection["uv"] = report_json(&mesh.report),
            Err(error) => {
                print(out, &inspection);
                return Err(CliError::Read { path: file.into(), message: error.to_string() });
            }
        }
    }
    print(out, &inspection);

    Ok(())
}

fn commands(args: &CommandsArgs, prefs: &DesktopPrefs, out: &mut dyn Write) -> Result<(), CliError> {
    let headless = open(Path::new("builtin:cube"), Some(128), prefs)?;
    let list = headless.command_list(args.filter.as_deref());
    if args.json {
        print(out, &list);
        return Ok(());
    }

    for command in list.as_array().into_iter().flatten() {
        let field = |key: &str| command.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
        outln!(out, "{:<28} {:<36} {}", field("id"), field("label"), field("params"));
    }

    Ok(())
}

fn run_command(args: &RunArgs, prefs: &DesktopPrefs, out: &mut dyn Write, err: &mut dyn Write) -> Result<(), CliError> {
    let mut headless = open(&args.input, None, prefs)?;
    print(out, &headless.command_run(&args.id, args.params.clone().unwrap_or_else(|| json!({})))?);
    match &args.output {
        Some(path) => save(&mut headless, path, err),
        None => Ok(()),
    }
}

fn batch(args: &BatchArgs, prefs: &DesktopPrefs, out: &mut dyn Write, err: &mut dyn Write) -> Result<(), CliError> {
    let text = std::fs::read_to_string(&args.script).map_err(|e| CliError::Read { path: args.script.clone(), message: e.to_string() })?;
    let script: Value = serde_json::from_str(&text).map_err(|source| CliError::Script { path: args.script.clone(), source })?;
    let steps = script.as_array().or_else(|| script.get("steps").and_then(Value::as_array)).ok_or(CliError::ScriptShape)?;
    let path_field = |field: &'static str| -> Result<Option<&str>, CliError> {
        match script.get(field) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(path)) => Ok(Some(path.as_str())),
            Some(_) => Err(CliError::ScriptField(field)),
        }
    };
    let input = path_field("open")?.unwrap_or("builtin:material_ball");
    let output = path_field("save")?;

    let mut headless = open(Path::new(input), None, prefs)?;
    let reply = headless.batch(steps);
    print(out, &reply);
    if let Some(failure) = reply.get("failed").filter(|failure| !failure.is_null()) {
        return Err(CliError::BatchStopped {
            index: failure["index"].to_string(),
            id: failure["id"].as_str().unwrap_or_default().to_string(),
            message: failure["error"].as_str().unwrap_or_default().to_string(),
        });
    }

    match output {
        Some(path) => save(&mut headless, Path::new(path), err),
        None => Ok(()),
    }
}

fn bake(args: &BakeArgs, prefs: &DesktopPrefs, out: &mut dyn Write, err: &mut dyn Write) -> Result<(), CliError> {
    // `check` has seen to it: a project without -o is saved in place (--in-place), a mesh has -o
    let target = args.output.as_deref().unwrap_or(&args.input);
    let mut params = json!({"ts": "all"});
    if let Some(resolution) = args.resolution {
        params["resolution"] = json!(resolution);
    }
    if !args.maps.is_empty() {
        params["maps"] = json!(args.maps.iter().map(|m| m.trim()).filter(|m| !m.is_empty()).collect::<Vec<_>>());
    }
    let mut headless = open(&args.input, None, prefs)?;
    headless.command_run("bake.run", params)?;
    save(&mut headless, target, err)?;
    print(out, &headless.inspect()["textureSets"]);

    Ok(())
}

fn export(args: &ExportArgs, prefs: &DesktopPrefs, out: &mut dyn Write, err: &mut dyn Write) -> Result<(), CliError> {
    let mut params = json!({"dir": unicode(&args.dir)?});
    for (key, value) in [("preset", &args.preset), ("format", &args.format), ("padding", &args.padding)] {
        if let Some(v) = value {
            params[key] = json!(v);
        }
    }
    if let Some(v) = args.size {
        params["size"] = json!(v);
    }
    let mut headless = open(&args.input, None, prefs)?;
    let reply = headless.export(&params)?;
    for w in reply["warnings"].as_array().into_iter().flatten() {
        outln!(err, "warning: {}", w.as_str().unwrap_or_default());
    }
    for f in reply["files"].as_array().into_iter().flatten() {
        outln!(out, "{}", f.as_str().unwrap_or_default());
    }

    Ok(())
}

fn render(args: &RenderArgs, prefs: &DesktopPrefs, err: &mut dyn Write) -> Result<(), CliError> {
    let options = RenderOptions {
        view: args.view.clone(),
        width: args.size.map(|s| s.width),
        height: args.size.map(|s| s.height),
        yaw: args.yaw,
        pitch: args.pitch,
        samples: args.samples,
        bounces: args.bounces,
        cpu: args.cpu,
    };
    let mut headless = open(&args.input, None, prefs)?;
    if let Some(name) = &args.camera {
        headless.command_run("camera.select", json!({ "name": name }))?;
    }
    let started = std::time::Instant::now();
    let rendered = headless.render_png(&options)?;
    let secs = started.elapsed().as_secs_f64();
    std::fs::write(&args.output, &rendered.png).map_err(|source| CliError::Write { path: args.output.clone(), source })?;
    outln!(err, "wrote {} ({}x{}, {}, {secs:.2} s)", args.output.display(), rendered.width, rendered.height, rendered.by);

    Ok(())
}

fn new(args: &NewArgs, prefs: &DesktopPrefs, err: &mut dyn Write) -> Result<(), CliError> {
    if is_project(&args.input) {
        return Err(CliError::AlreadyProject(args.input.clone()));
    }

    let mut headless = open(&args.input, args.resolution, prefs)?;
    if args.sample {
        const SAMPLE_BAKE_RESOLUTION: u32 = 1024;
        let bake_resolution =
            headless.session.doc.project.texture_sets.first().map_or(SAMPLE_BAKE_RESOLUTION, |set| set.resolution.min(SAMPLE_BAKE_RESOLUTION));
        headless.command_run("bake.run", json!({"ts": "all", "resolution": bake_resolution}))?;
        for ts in 0..headless.session.set_count() {
            headless.command_run("textureSet.select", json!({"ts": ts}))?;
            headless.command_run("material.apply", json!({"material": "steel_painted_worn"}))?;
        }
        headless.command_run("textureSet.select", json!({"ts": 0}))?;
    }
    save(&mut headless, &args.output, err)
}

/// File access for servers: none without roots, else only below them
fn workspace(roots: &RootArgs) -> Result<Filesystem, CliError> {
    if roots.read_root.is_none() && roots.write_root.is_none() {
        return Ok(Filesystem::Denied);
    }

    Ok(Filesystem::Workspace(AuthorizedWorkspace::new(roots.read_root.as_deref(), roots.write_root.as_deref())?))
}

/// `mcp`: the open window when [`window_reachable`] and agents may use it, else headless in the roots (always with `--headless`); `--bridge` (deprecated) a `--control` app
fn mcp(args: &McpArgs, prefs: &DesktopPrefs, window: bool, err: &mut dyn Write) -> Result<(), CliError> {
    // Agent sessions write only inside their roots, so they keep no prepared high polys
    texturecraft_engine::bake::set_prepared_cache(None);
    let server = match args.bridge {
        Some(port) => {
            outln!(
                err,
                "texturecraft-cli: `mcp --bridge` is deprecated and goes away in the next release: turn on Let AI agents use this window in TextureCraft's Edit › Settings › AI Agents (or turn on AI agents for it in the ArtCraft settings) and run plain `texturecraft-cli mcp`, which finds the open window by itself"
            );
            TexturecraftMcp::bridge(BridgeClient::new(port, client_token(port, args.token.clone())?))
        }
        None if args.live(window) => TexturecraftMcp::live(live_config(args, prefs)?),
        None => TexturecraftMcp::headless(Headless::with_prefs(Headless::default_session()?, workspace(&args.roots)?, prefs)),
    };
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().map_err(CliError::Serve)?;
    rt.block_on(server.serve_stdio()).map_err(|e| CliError::Automation(texturecraft_automation::AutomationError::Other(e.to_string())))
}

/// Plain `mcp`: the app's settings folder (its connection file, token and agent settings), the
/// closed-app override, the app beside this CLI to start, and the command's roots for a session
/// without the window.
fn live_config(args: &McpArgs, prefs: &DesktopPrefs) -> Result<texturecraft_automation::live::LiveConfig, CliError> {
    use texturecraft_automation::live::LiveConfig;
    let dir = agents::settings_dir().ok_or_else(|| {
        CliError::Automation(texturecraft_automation::AutomationError::Other(
            "can't find TextureCraft's settings folder (no home folder; set TEXTURECRAFT_DATA_DIR)".into(),
        ))
    })?;

    // Validate agent roots before the server starts accepting requests
    workspace(&args.roots)?;
    let mut config = LiveConfig::new(dir);
    config.prefs = prefs.clone();
    config.when_closed = args.when_closed;
    config.read_root.clone_from(&args.roots.read_root);
    config.write_root.clone_from(&args.roots.write_root);
    config.launch = std::env::current_exe().ok().and_then(|exe| agents::launcher(&exe));

    Ok(config)
}

fn serve(args: &ServeArgs, prefs: &DesktopPrefs, err: &mut dyn Write) -> Result<(), CliError> {
    // Servers reach files only inside their roots, so they keep no prepared high polys either
    texturecraft_engine::bake::set_prepared_cache(None);
    let h = Arc::new(Mutex::new(Headless::with_prefs(Headless::default_session()?, workspace(&args.roots)?, prefs)));
    match args.port {
        None => rpc::serve_lines(&h, std::io::stdin().lock(), std::io::stdout().lock()).map_err(CliError::Serve)?,
        Some(port) => {
            // Bind first: a port in use must not replace its server's token file
            let listener = rpc::bind_tcp(port)?;
            let addr = listener.local_addr().map_err(CliError::Serve)?;
            let (token, file) = server_token(addr.port())?;
            match file {
                Some(f) => outln!(err, "texturecraft-cli: serving on {addr}; token in {}", f.display()),
                None => outln!(err, "texturecraft-cli: serving on {addr}; token from TEXTURECRAFT_CONTROL_TOKEN"),
            }
            rpc::serve_listener(listener, h, token)?;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project_with_saved_layout() -> Result<Headless, Box<dyn std::error::Error>> {
        let original = b"v 0 0 0\nv 1 0 0\nv 1 1 0\nf 1 2 3\n".to_vec();
        let mut mesh = import_mesh_bytes("mesh.obj", &original)?.mesh;

        // Give the session a second layout while the original still needs unwrapping
        mesh.extra_uvs.push(mesh.uvs.clone());
        let session = texturecraft_engine::Session::new_project("test", mesh, "mesh.obj", Some(("obj".into(), original)), 128)?;
        Ok(Headless::new(session, Filesystem::Denied))
    }

    #[test]
    fn project_info_releases_saved_layouts_before_reporting_the_original() -> Result<(), Box<dyn std::error::Error>> {
        let project = project_with_saved_layout()?;
        let working = Arc::downgrade(&project.session.mesh);
        let mut output = Vec::new();
        project_info(project, "test.tcraft", &mut output, |name, bytes| {
            assert!(working.upgrade().is_none());
            import_mesh_bytes(name, bytes)
        })?;

        let info: Value = serde_json::from_slice(&output)?;
        assert_eq!(info["mesh"]["uvSets"], 2);
        assert_eq!(info["uv"]["uvsGenerated"], true);
        Ok(())
    }

    #[test]
    fn project_info_keeps_inspection_and_reports_a_failed_uv_import() -> Result<(), Box<dyn std::error::Error>> {
        let project = project_with_saved_layout()?;
        let mut output = Vec::new();
        let result = project_info(project, "test.tcraft", &mut output, |_, _| Err(formats::FormatError::TooLarge("UV budget".into())));
        assert!(matches!(result, Err(CliError::Read { message, .. }) if message.contains("UV budget")));

        let info: Value = serde_json::from_slice(&output)?;
        assert_eq!(info["mesh"]["uvSets"], 2);
        assert_eq!(info.get("uv"), Some(&Value::Null));
        Ok(())
    }
}
