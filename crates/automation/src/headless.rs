//! The headless backend: a [`Session`] plus file I/O and windowless renders. Synchronous and
//! UI-free; the MCP server, the RPC server and the CLI all drive it.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use texturecraft_engine::core::PROJECT_EXT;
use texturecraft_engine::geom::primitives;
use texturecraft_engine::{Session, commands, file_cmds, inspect};
use texturecraft_render::ViewKind;

use texturecraft_render::trace::{DEFAULT_BOUNCES, MAX_BOUNCES, MAX_TRACE_SAMPLES};

use crate::budgets::{check_png, encode_png};
use crate::desktop_prefs::find_saved_library_file;
use crate::render::Gpu;
use crate::workspace::{authorize_command, read_file};
use crate::{AuthorizedWorkspace, AutomationError, DesktopPrefs, bad};

/// Where file paths given to [`Headless`] may point.
pub enum Filesystem {
    /// No file access (an MCP server started without roots).
    Denied,
    /// Host paths as given: the local CLI user typed them.
    TrustedLocal,
    /// Relative paths under the authorized roots (remote or agent callers).
    Workspace(AuthorizedWorkspace),
}

/// What [`Headless::render_png`] draws.
#[derive(Clone, Debug, Default)]
pub struct RenderOptions {
    /// `3d` (default) or `2d`/`uv` (the UV view of the active texture set).
    pub view: Option<String>,
    /// Pixels; default the session viewport (the space `tool.stroke` points live in).
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// Camera overrides in degrees (the session camera is not changed).
    pub yaw: Option<f32>,
    pub pitch: Option<f32>,
    /// Path trace with this many samples per pixel (Rendering mode) instead of the GPU view.
    pub samples: Option<u32>,
    /// Light bounces for path tracing (default [`DEFAULT_BOUNCES`], at most [`MAX_BOUNCES`]).
    pub bounces: Option<u32>,
    /// Path trace on the CPU even when a GPU with compute shaders exists.
    pub cpu: bool,
}

/// A PNG render and what drew it (the GPU adapter, or the CPU path tracer).
pub struct Rendered {
    pub width: u32,
    pub height: u32,
    pub png: Vec<u8>,
    pub by: String,
}

/// The smallest render side, in pixels
const MIN_RENDER_SIDE: u32 = 16;

pub struct Headless {
    pub session: Session,
    fs: Filesystem,
    /// Created on the first render; `Err` once no adapter was found.
    gpu: Option<Result<Gpu, String>>,
    /// The plain background of renders at Environment Opacity 0 (Settings > General > Background color)
    pub background: [[f32; 3]; 2],
    /// The folders of the user's saved smart materials and masks (local sessions only)
    library_folders: Vec<PathBuf>,
}

fn ext_of(path: &str) -> String {
    Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase()
}

/// Give `material.load` or `mask.smart.apply` the `path` of the saved asset its `name` names in the
/// libraries, as a click on the shelf's row does; a built-in smart mask keeps its name
fn name_library_file(folders: &[PathBuf], id: &str, params: &mut Value) {
    let masks = match id {
        "material.load" => false,
        "mask.smart.apply" => true,
        _ => return,
    };
    let Some(object) = params.as_object_mut() else { return };
    if object.contains_key("path") {
        return;
    }

    let Some(name) = object.get("name").and_then(Value::as_str) else { return };
    if masks && texturecraft_engine::smart_masks::find(name).is_some() {
        return;
    }

    if let Some(file) = find_saved_library_file(folders, name, masks) {
        object.remove("name");
        object.insert("path".into(), json!(file.display().to_string()));
    }
}

fn join(dir: &str, name: &str) -> String {
    if dir == "." { name.to_string() } else { format!("{}/{name}", dir.trim_end_matches('/')) }
}

impl Headless {
    /// A session with the app's default settings
    pub fn new(session: Session, fs: Filesystem) -> Headless {
        Self::with_prefs(session, fs, &DesktopPrefs::default())
    }

    /// A session working like the desktop app with `prefs`: a local user's brushes, project
    /// templates and export templates come from its data folder, its library locations name saved
    /// smart materials and masks, renders use its background
    pub fn with_prefs(session: Session, fs: Filesystem, prefs: &DesktopPrefs) -> Headless {
        let data_dir = prefs.data_dir();
        let mut headless = Self::new_with_brush_dir(session, fs, data_dir.join("brushes"));
        headless.background = prefs.background;

        // Agents reach only their roots, so the user's folders stay with local use
        if headless.trusted() {
            headless.library_folders = prefs.library_folders();

            let session = &mut headless.session;
            if session.templates.dir.is_none() {
                let skipped = session.load_templates(data_dir.join("templates"));
                session
                    .log
                    .warnings(texturecraft_engine::log::LIBRARY_SOURCE, skipped.into_iter().map(|warning| format!("Project template skipped: {warning}")));
            }
            if session.export_presets.dir.is_none() {
                let skipped = session.load_export_presets(data_dir.join("export-presets"));
                session
                    .log
                    .warnings(texturecraft_engine::log::LIBRARY_SOURCE, skipped.into_iter().map(|warning| format!("Export template skipped: {warning}")));
            }
        }
        headless
    }

    fn new_with_brush_dir(mut session: Session, fs: Filesystem, brush_dir: std::path::PathBuf) -> Headless {
        if matches!(fs, Filesystem::TrustedLocal) && session.brush_presets.dir.is_none() {
            let warnings = session.load_brush_presets(brush_dir);
            session.log.warnings(texturecraft_engine::log::LIBRARY_SOURCE, warnings.into_iter().map(|warning| format!("Brush preset skipped: {warning}")));
        } else if !matches!(fs, Filesystem::TrustedLocal) {
            session.brush_presets.dir = None;
            for preset in &mut session.brush_presets.list {
                preset.file = None;
            }
        }

        // CLI and MCP bakes use GPU rays when available
        texturecraft_engine::bake::install_gpu_tracer(std::sync::Arc::new(texturecraft_render::gpu_bake::GpuBaker::new()));

        // Coverage uses the CPU even when the session arrived with a flatten device
        session.flatten_device = if cfg!(coverage) { None } else { Some(std::sync::Arc::new(crate::headless_flattener::HeadlessFlattener::default())) };

        Headless { session, fs, gpu: None, background: texturecraft_render::DEFAULT_BACKGROUND, library_folders: Vec::new() }
    }

    /// The `agent_folders` answer for this session: the roots its file tools use.
    pub fn folders_answer(&self) -> Value {
        match &self.fs {
            Filesystem::Workspace(workspace) => crate::agents::folders_answer(workspace),
            Filesystem::Denied => json!({
                "read_folder": null,
                "write_folder": null,
                "confined": true,
                "note": "This session has no file access: start it with --read-root and --write-root.",
            }),
            Filesystem::TrustedLocal => json!({
                "read_folder": null,
                "write_folder": null,
                "confined": false,
                "note": "File tools take this computer's paths as given.",
            }),
        }
    }

    /// The open window's `session` for one agent request, with file access only below the agent
    /// folders in `workspace`. Unlike [`Self::new`] it leaves the session as the window has it (its
    /// brush presets, the window's GPU baker); [`Self::into_session`] hands it back.
    pub fn confined(session: Session, workspace: AuthorizedWorkspace) -> Headless {
        // Agents reach only their folders, so the user's library folders stay with local use
        Headless { session, fs: Filesystem::Workspace(workspace), gpu: None, background: DesktopPrefs::default().background, library_folders: Vec::new() }
    }

    /// The session, for the window to keep after [`Self::confined`].
    pub fn into_session(self) -> Session {
        self.session
    }

    /// The session a fresh server starts with: the material ball at 1024.
    pub fn default_session() -> Result<Session, AutomationError> {
        let mesh = primitives::material_ball().map_err(texturecraft_engine::EngineError::from)?;
        Ok(Session::new_project("Untitled", mesh, "builtin:material_ball", None, 1024)?)
    }

    fn trusted(&self) -> bool {
        matches!(self.fs, Filesystem::TrustedLocal)
    }

    /// Commands that act on the project refuse after `file.close`, as in the app
    fn require_project(&self) -> Result<(), AutomationError> {
        if self.session.project_open { Ok(()) } else { Err(bad("no project is open")) }
    }

    fn read(&self, path: &str) -> Result<Vec<u8>, AutomationError> {
        match &self.fs {
            Filesystem::Denied => Err(bad("file access is not granted: start the server with --read-root <dir>")),
            Filesystem::TrustedLocal => {
                let file = std::fs::File::open(path).map_err(|e| AutomationError::Io(format!("cannot read {path}: {e}")))?;
                let len = file.metadata().map_err(|e| AutomationError::Io(format!("cannot read {path}: {e}")))?.len();
                read_file(file, len, path)
            }
            Filesystem::Workspace(w) => w.read(path),
        }
    }

    fn write(&self, path: &str, bytes: &[u8]) -> Result<(), AutomationError> {
        match &self.fs {
            Filesystem::Denied => Err(bad("file access is not granted: start the server with --write-root <dir>")),
            Filesystem::TrustedLocal => {
                // Replace the project only after the temporary file has been written
                let tmp = format!("{path}.tmp");
                let res = std::fs::write(&tmp, bytes).and_then(|()| std::fs::rename(&tmp, path));
                if res.is_err() {
                    let _ = std::fs::remove_file(&tmp);
                }
                res.map_err(|e| AutomationError::Io(format!("cannot write {path}: {e}")))
            }
            Filesystem::Workspace(w) => w.write(path, bytes),
        }
    }

    fn create_dir_all(&self, dir: &str) -> Result<(), AutomationError> {
        match &self.fs {
            _ if dir == "." => Ok(()),
            Filesystem::Denied => Err(bad("file access is not granted: start the server with --write-root <dir>")),
            Filesystem::TrustedLocal => std::fs::create_dir_all(dir).map_err(|e| AutomationError::Io(format!("cannot create {dir}: {e}"))),
            Filesystem::Workspace(w) => w.create_dir_all(dir),
        }
    }

    /// Replace the project, keeping the viewport size and user libraries.
    fn replace(&mut self, next: Session) -> Value {
        self.session.switch_to(next);
        self.inspect()
    }

    pub fn inspect(&self) -> Value {
        inspect::session(&self.session)
    }

    pub fn command_list(&self, filter: Option<&str>) -> Value {
        commands::list(&self.session, filter)
    }

    /// Run an engine command. Untrusted callers can't reach host paths through it. A local session
    /// takes the name of a saved smart material or mask in the user's libraries for its `path`.
    pub fn command_run(&mut self, id: &str, mut params: Value) -> Result<Value, AutomationError> {
        if self.trusted() {
            name_library_file(&self.library_folders, id, &mut params);
        } else {
            authorize_command(id, &params)?;
        }
        Ok(texturecraft_engine::execute(&mut self.session, id, &params)?)
    }

    /// Run `[{id, params?}]` in order, stopping at the first error (reported with its index).
    pub fn batch(&mut self, steps: &[Value]) -> Value {
        let mut results = Vec::new();
        for (i, step) in steps.iter().enumerate() {
            let id = step.get("id").and_then(Value::as_str).unwrap_or_default();
            match self.command_run(id, step.get("params").cloned().unwrap_or(Value::Null)) {
                Ok(v) => results.push(v),
                Err(e) => return batch_reply(results, Some((i, id, e.to_string()))),
            }
        }
        batch_reply(results, None)
    }

    /// Open a `.tcraft` project or a mesh file (a new project at 2048).
    pub fn open(&mut self, path: &str) -> Result<Value, AutomationError> {
        if ext_of(path) != PROJECT_EXT {
            return self.import_mesh(path, None, None);
        }

        if matches!(self.fs, Filesystem::TrustedLocal) {
            return Ok(self.replace(file_cmds::open_path(path)?));
        }

        let mut next = Session::from_project_bytes(&self.read(path)?)?;
        next.path = Some(path.to_string());
        next.modified = false;

        Ok(self.replace(next))
    }

    /// A new project from a mesh file: one texture set per material.
    pub fn import_mesh(&mut self, path: &str, resolution: Option<u32>, name: Option<&str>) -> Result<Value, AutomationError> {
        let f = self.read_mesh(path)?;
        let stem = Path::new(path).file_stem().and_then(|s| s.to_str()).unwrap_or("Untitled");
        let mut next = Session::from_mesh_bytes(&f.name, &f.bytes, resolution.unwrap_or(2048), name.unwrap_or(stem))?;
        next.log.warnings("Importer", f.warnings);
        Ok(self.replace(next))
    }

    /// Mesh file `path` with the files it references next to it (a `.gltf`'s buffers and images, a
    /// loose USD layer's textures), read under the same access rules.
    fn read_mesh(&self, path: &str) -> Result<texturecraft_formats::MeshFile, AutomationError> {
        let bytes = self.read(path)?;
        let dir = Path::new(path).parent().and_then(|d| d.to_str()).filter(|d| !d.is_empty()).unwrap_or(".");

        // The references stay in the mesh's folder: a link out of it is not followed, under either access
        let mut read = |rel: &str, limit: u64| match &self.fs {
            Filesystem::Workspace(w) => w.read_reference_within(dir, rel, limit),
            Filesystem::TrustedLocal => texturecraft_formats::read_mesh_reference_within(Path::new(dir), rel, limit),
            Filesystem::Denied => Ok(texturecraft_formats::MeshReference::Missing),
        };
        texturecraft_formats::self_contained_mesh_bounded(path, bytes, &mut read).map_err(|e| bad(format!("{path}: {e}")))
    }

    /// Add a high-definition mesh for baking from `path` (or, with `cage`, set the bake cage).
    pub fn add_bake_mesh(&mut self, path: &str, cage: bool) -> Result<Value, AutomationError> {
        self.require_project()?;

        let f = self.read_mesh(path)?;
        Ok(self.session.add_bake_mesh(f, cage)?)
    }

    /// Reimport the mesh from `path`, or from the project's own copy, keeping the project.
    pub fn reimport_mesh(&mut self, path: Option<&str>, preserve_strokes: bool) -> Result<Value, AutomationError> {
        self.require_project()?;
        let file = path.map(|p| self.read_mesh(p)).transpose()?;
        Ok(self.session.reimport_mesh(file, preserve_strokes)?)
    }

    /// Export the working mesh to `path` (obj, glb, usda, usdc or usdz, from `format` or the
    /// extension); obj writes its .mtl and textures, usda and usdc their textures, next to it.
    pub fn export_mesh(&mut self, path: &str, format: Option<&str>, recompute_normals: bool) -> Result<Value, AutomationError> {
        self.require_project()?;
        let out = self.session.mesh_export_with_normals(path, format, recompute_normals)?;
        let dir = Path::new(&out.path).parent().and_then(|d| d.to_str()).filter(|d| !d.is_empty()).unwrap_or(".");
        self.create_dir_all(dir)?;
        let mut textures = Vec::new();
        for (name, bytes) in &out.textures {
            let file = join(dir, name);
            self.write(&file, bytes)?;
            textures.push(file);
        }
        self.write(&out.path, &out.bytes)?;
        Ok(out.reply(textures))
    }

    /// Import an image file as a project resource (for `layer.add.image`, `tool.stencil`).
    pub fn import_resource(&mut self, path: &str) -> Result<Value, AutomationError> {
        self.require_project()?;
        let bytes = self.read(path)?;

        // The same share of RAM as the app's resource.import
        let budget = texturecraft_engine::formats::configured_ram_budget();

        Ok(json!({ "name": self.session.import_resource_bytes_within(path, bytes, budget)? }))
    }

    /// Save a layer (default: the selected one) as a smart material file (`.tcmat`).
    pub fn material_save(&mut self, p: &Value) -> Result<Value, AutomationError> {
        self.require_project()?;
        let path = p.get("path").and_then(Value::as_str).ok_or_else(|| bad("`path` is required"))?;
        let s = &self.session;
        let id = match p.get("layer").and_then(Value::as_u64) {
            Some(i) => texturecraft_engine::core::LayerId(i),
            None => s.selected_layer().ok_or_else(|| bad("no layer selected and no `layer` given"))?,
        };
        let name = match p.get("name").and_then(Value::as_str) {
            Some(n) => n.to_string(),
            None => s.doc.project.layer(id).map(|l| l.name.clone()).map_err(|_| bad(format!("no layer {}", id.0)))?,
        };
        let bytes = s.smart_material_bytes(id, &name)?;
        let ext = texturecraft_engine::material_lib::SMART_MATERIAL_EXT;
        let path = if ext_of(path) == ext { path.to_string() } else { format!("{path}.{ext}") };
        self.write(&path, &bytes)?;
        Ok(json!({ "path": path }))
    }

    /// Add a smart material from a `.tcmat` file above the selection.
    pub fn material_load(&mut self, path: &str) -> Result<Value, AutomationError> {
        self.require_project()?;
        let bytes = self.read(path)?;
        Ok(json!({ "layer": self.session.add_smart_material_bytes(&bytes)?.0 }))
    }

    /// Save as `.tcraft` to `path`, or to the project's own file.
    pub fn save(&mut self, path: Option<&str>) -> Result<Value, AutomationError> {
        self.require_project()?;

        let target = match path.or(self.session.path.as_deref()) {
            Some(p) if ext_of(p) == PROJECT_EXT => p.to_string(),
            Some(p) => format!("{p}.{PROJECT_EXT}"),
            None => return Err(bad("the project has no file yet: give `path`")),
        };

        if matches!(self.fs, Filesystem::TrustedLocal) {
            self.session.save_task(&target, false).run(None)?;
        } else {
            self.write(&target, &self.session.to_project_bytes()?)?;
        }

        self.session.path = Some(target.clone());
        self.session.modified = false;

        Ok(json!({ "path": target }))
    }

    /// Export textures to `dir` (`file.exportTextures` params: preset, ts, format, padding, size…).
    pub fn export(&mut self, params: &Value) -> Result<Value, AutomationError> {
        use texturecraft_engine::shader_parameters::{check_shader_parameters_name, shader_parameters, shader_parameters_file, shader_parameters_param};
        use texturecraft_formats::export::StagedExport;

        self.require_project()?;
        let dir = params.get("dir").and_then(Value::as_str).filter(|dir| !dir.is_empty()).ok_or_else(|| bad("`dir` is required"))?;
        let options = file_cmds::export_options(&self.session, params, "textures.export")?;
        let set_count = self.session.set_count();
        let sets: Vec<usize> = match params.get("ts") {
            None | Some(Value::Null) => (0..set_count).collect(),
            Some(Value::String(selection)) if selection == "all" => (0..set_count).collect(),
            Some(value) => vec![
                value
                    .as_u64()
                    .and_then(|index| usize::try_from(index).ok())
                    .filter(|index| *index < set_count)
                    .ok_or_else(|| bad(format!("invalid `ts` {value}")))?,
            ],
        };
        let shader_sets = shader_parameters_param(&self.session.doc.project, params, &sets, "textures.export")?;

        let (mut export, workspace) = match &self.fs {
            Filesystem::Denied => return Err(bad("file access is not granted: start the server with --write-root <dir>")),
            Filesystem::TrustedLocal => (StagedExport::new(Path::new(dir)).map_err(|error| AutomationError::Io(error.to_string()))?, None),
            Filesystem::Workspace(workspace) => (StagedExport::in_dir(workspace.open_export_dir(dir)?, Path::new(dir)), Some(workspace)),
        };
        let mut names = Vec::new();
        let mut warnings = Vec::new();
        self.session.stream_export_files(&sets, &options, |files| {
            for file in files {
                if let Some(workspace) = workspace {
                    workspace.check_export_target(&join(dir, &file.name)).map_err(|error| texturecraft_formats::FormatError::Invalid(error.to_string()))?;
                }

                export.stage(&file)?;
                names.push(file.name);
                warnings.extend(file.warnings);
            }

            Ok(())
        })?;
        export.publish().map_err(|error| AutomationError::Io(error.to_string()))?;
        let mut written: Vec<_> = names.iter().map(|name| join(dir, name)).collect();

        if let Some(sets) = shader_sets {
            let result = (|| -> Result<String, String> {
                let project = &self.session.doc.project;
                let name = shader_parameters_file(&project.name);
                check_shader_parameters_name(&name, names.iter().map(String::as_str))?;

                let bytes = serde_json::to_vec_pretty(&shader_parameters(project, &sets)).map_err(|error| error.to_string())?;
                let path = join(dir, &name);
                self.write(&path, &bytes).map_err(|error| error.to_string())?;
                Ok(path)
            })();
            match result {
                Ok(path) => written.push(path),
                Err(error) => warnings.push(format!("The shader settings file was not written: {error}")),
            }
        }

        Ok(json!({ "files": written, "warnings": warnings }))
    }

    /// Render the session to PNG. The viewport needs a GPU adapter; path tracing (`samples`)
    /// runs on the GPU when it has compute shaders and falls back to the CPU.
    pub fn render_png(&mut self, options: &RenderOptions) -> Result<Rendered, AutomationError> {
        self.require_project()?;

        let session = &self.session;
        let kind = match options.view.as_deref().unwrap_or("3d") {
            "3d" => ViewKind::Scene,
            "2d" | "uv" => ViewKind::Uv { ts: session.ts(), zoom: 1.0, pan: [0.0, 0.0], rotation: 0.0 },
            other => return Err(bad(format!("unknown view `{other}` (3d, 2d or uv)"))),
        };

        // The GPU's own texture limit bounds GPU renders; the CPU path tracer takes any size memory allows
        let checked_side = |v: Option<u32>, d: f32| {
            let v = v.unwrap_or(d.round() as u32);
            if v >= MIN_RENDER_SIDE { Ok(v) } else { Err(bad(format!("render size {v} must be at least {MIN_RENDER_SIDE} pixels"))) }
        };
        let size = [checked_side(options.width, session.viewport.x)?, checked_side(options.height, session.viewport.y)?];
        let mut camera = session.camera;
        for (v, slot, max_degrees) in [(options.yaw, &mut camera.yaw, 1e6), (options.pitch, &mut camera.pitch, 89.0)] {
            if let Some(v) = v {
                if !v.is_finite() {
                    return Err(bad("camera angles must be finite"));
                }

                *slot = v.clamp(-max_degrees, max_degrees).to_radians();
            }
        }
        if let Some(samples) = options.samples {
            if !(1..=MAX_TRACE_SAMPLES).contains(&samples) || options.view.as_deref().is_some_and(|v| v != "3d") {
                return Err(bad(format!("path tracing renders the 3D view with 1 to {MAX_TRACE_SAMPLES} samples")));
            }

            let settings = texturecraft_render::trace::TraceSettings { bounces: options.bounces.unwrap_or(DEFAULT_BOUNCES).clamp(1, MAX_BOUNCES) };
            let background = self.background;
            let mut traced = None;
            let mut by = "CPU path tracer".to_string();
            if !options.cpu
                && let Ok(gpu) = self.gpu.get_or_insert_with(Gpu::new)
            {
                // Last-resort guard, as for viewport renders below
                let session = &mut self.session;
                let max_side = gpu.max_texture_side();
                let traced_on_gpu = if size.iter().any(|&side| side > max_side) {
                    Ok(Err(format!("{} pixels a side is more than this GPU's {max_side}", size[0].max(size[1]))))
                } else {
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| gpu.path_trace(session, size, camera, samples, &settings, background)))
                };
                match traced_on_gpu {
                    Ok(Ok(px)) => {
                        by = format!("{} (GPU path tracer)", gpu.adapter());
                        traced = Some(px);
                    }
                    Ok(Err(error)) if texturecraft_render::gpu_memory::is_device_error(&error) => return Err(AutomationError::Other(error)),
                    Ok(Err(e)) => by = format!("CPU path tracer ({e})"),
                    Err(_) => {
                        self.gpu = None;
                        return Err(AutomationError::Other("the GPU path tracer failed".into()));
                    }
                }
            }
            let (w, h, rgba) = match traced {
                Some(px) => px,
                None => crate::render::path_trace(&mut self.session, size, camera, samples, &settings, background).map_err(AutomationError::Other)?,
            };
            let png = encode_png(w, h, rgba)?;
            if !self.trusted() {
                check_png(png.len())?;
            }
            return Ok(Rendered { width: w, height: h, png, by });
        }

        let gpu = match self.gpu.get_or_insert_with(Gpu::new) {
            Ok(g) => g,
            Err(e) => return Err(AutomationError::Other(format!("cannot render: {e}; path tracing (`samples`) needs no GPU"))),
        };

        let max_side = gpu.max_texture_side();
        if let Some(&side) = size.iter().find(|&&side| side > max_side) {
            return Err(bad(format!(
                "render size {side} is more than this GPU's {max_side} pixels; path tracing (`samples`) with `cpu` takes any size that fits in memory"
            )));
        }

        // Last-resort guard: wgpu panics on device errors; drop the device and report instead
        let session = &mut self.session;
        let background = self.background;
        let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| gpu.render(session, kind, size, camera, background)));
        let (w, h, rgba) = match out {
            Ok(Ok(px)) => px,
            Ok(Err(error)) => return Err(AutomationError::Other(format!("cannot render: {error}"))),
            Err(_) => {
                self.gpu = None;
                return Err(AutomationError::Other("the GPU renderer failed".into()));
            }
        };
        let png = encode_png(w, h, rgba)?;
        if !self.trusted() {
            check_png(png.len())?;
        }

        Ok(Rendered { width: w, height: h, png, by: self.adapter().unwrap_or("GPU").to_string() })
    }

    /// The GPU adapter used for renders, if one was created.
    pub fn adapter(&self) -> Option<&str> {
        self.gpu.as_ref().and_then(|g| g.as_ref().ok()).map(Gpu::adapter)
    }
}

/// `{completed, results, failed: {index, id, error} | null}` for `command_batch`.
pub fn batch_reply(results: Vec<Value>, failed: Option<(usize, &str, String)>) -> Value {
    json!({
        "completed": results.len(),
        "results": results,
        "failed": failed.map(|(index, id, error)| json!({ "index": index, "id": id, "error": error })),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A link in the mesh's folder to another folder of the same workspace is not followed:
    /// the references stay in the mesh's folder, not just in the read root
    #[cfg(unix)]
    #[test]
    fn a_mesh_reference_cannot_leave_the_mesh_folder_through_a_link() {
        let root = std::env::temp_dir().join(format!("tc-headless-mesh-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("mesh")).unwrap();
        std::fs::create_dir_all(root.join("other")).unwrap();
        std::fs::write(root.join("other/secret.bin"), b"private").unwrap();
        std::os::unix::fs::symlink("../other/secret.bin", root.join("mesh/linked.bin")).unwrap();
        std::fs::write(root.join("mesh/m.gltf"), br#"{"asset": {"version": "2.0"}, "buffers": [{"uri": "linked.bin", "byteLength": 7}]}"#).unwrap();
        let workspace = crate::workspace::AuthorizedWorkspace::new(Some(&root), None).unwrap();
        let client = Headless::new(Session::closed().unwrap(), Filesystem::Workspace(workspace));

        let mesh = client.read_mesh("mesh/m.gltf").unwrap();

        let _ = std::fs::remove_dir_all(&root);

        assert!(!String::from_utf8_lossy(&mesh.bytes).contains("cHJpdmF0ZQ"), "the linked file outside the mesh folder was inlined");
        assert!(mesh.warnings.iter().any(|w| w.contains("linked.bin is outside the mesh's folder")), "{:?}", mesh.warnings);
    }

    #[test]
    fn closed_session_rejects_bake_mesh_before_reading_it() {
        let mut client = Headless::new(Session::closed().unwrap(), Filesystem::Denied);

        let error = client.add_bake_mesh("missing.obj", false).unwrap_err();

        assert!(error.to_string().contains("no project is open"), "{error}");
    }

    #[test]
    fn closed_session_rejects_render_before_view_validation() {
        let mut client = Headless::new(Session::closed().unwrap(), Filesystem::Denied);
        let options = RenderOptions { view: Some("unknown".into()), ..RenderOptions::default() };

        let error = client.render_png(&options).err().unwrap();

        assert!(error.to_string().contains("no project is open"), "{error}");
    }

    #[test]
    fn a_failed_gpu_composite_reaches_the_render_caller() {
        let mesh = primitives::plane(2.0, 1);
        let mut session = Session::new_project("Test", mesh, "plane", None, 128).unwrap();
        commands::execute(&mut session, "layer.add.fill", &json!({"color": [0.75, 0.42, 0.23]})).unwrap();
        let mut client = Headless::new(session, Filesystem::Denied);
        let gpu = match Gpu::new() {
            Ok(gpu) => gpu,
            Err(error) if std::env::var_os("TC_CI_LAVAPIPE").is_some() => panic!("{error}"),
            Err(_) => return,
        };

        client.gpu = Some(Ok(gpu));
        for samples in [None, Some(1)] {
            client.gpu.as_mut().unwrap().as_mut().unwrap().fail_next_composite();
            let options = RenderOptions { width: Some(32), height: Some(32), samples, ..Default::default() };
            let result = client.render_png(&options);

            let error = result.err().expect("the failed composite produced an image");
            assert!(error.to_string().contains("Not enough GPU memory"), "{error}");
            assert!(!client.session.caches[0].dirty.is_empty(), "the CPU recomposited the set");
        }

        let cpu = RenderOptions { width: Some(32), height: Some(32), samples: Some(1), cpu: true, ..Default::default() };
        let rendered = client.render_png(&cpu).unwrap();

        assert_eq!(rendered.by, "CPU path tracer");
        assert!(!rendered.png.is_empty());
    }

    #[test]
    fn fresh_headless_session_loads_saved_brushes() {
        let brush_dir = std::env::temp_dir().join(format!("tc-headless-brush-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&brush_dir);

        let mut first_client = Headless::new_with_brush_dir(Headless::default_session().unwrap(), Filesystem::TrustedLocal, brush_dir.clone());
        first_client.command_run("brush.preset.store", json!({"name": "Ink"})).unwrap();
        let mut restarted_client = Headless::new_with_brush_dir(Headless::default_session().unwrap(), Filesystem::TrustedLocal, brush_dir.clone());

        let listed = restarted_client.command_run("brush.preset.list", Value::Null).unwrap();

        assert!(listed.as_array().unwrap().iter().any(|item| item["label"] == "Ink"));
        restarted_client.command_run("brush.preset.apply", json!({"preset": "Ink"})).unwrap();
        let _ = std::fs::remove_dir_all(&brush_dir);
    }

    #[test]
    fn a_local_session_uses_the_export_templates_of_the_chosen_data_folder() {
        let data_dir = std::env::temp_dir().join(format!("tc-headless-data-folder-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data_dir);
        let prefs = DesktopPrefs { data_folder: data_dir.display().to_string(), ..DesktopPrefs::default() };
        let template = json!({"name": "Studio", "maps": [{"file": "$mesh_R", "format": "Png", "bit_depth": 8, "channels": [["L", {"Channel": {"channel": "Roughness", "component": 0}}]]}]});

        let mut first_client = Headless::with_prefs(Headless::default_session().unwrap(), Filesystem::TrustedLocal, &prefs);
        first_client.command_run("export.preset.save", json!({"preset": template})).unwrap();
        let mut restarted_client = Headless::with_prefs(Headless::default_session().unwrap(), Filesystem::TrustedLocal, &prefs);
        let agent_client = Headless::with_prefs(Headless::default_session().unwrap(), Filesystem::Denied, &prefs);

        assert!(restarted_client.command_run("export.preset.get", json!({"name": "Studio"})).is_ok(), "the saved template is there after a restart");
        assert!(agent_client.session.export_presets.list.is_empty(), "an agent session does not read the user's folders");
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn a_local_session_names_saved_materials_of_the_added_library_locations() {
        let root = std::env::temp_dir().join(format!("tc-headless-libraries-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let location = root.join("studio");
        let ui_json = json!({"prefs": {"data_folder": root.join("data").display().to_string(), "libraries": [{"name": "Studio", "path": location.display().to_string()}]}});
        let prefs = DesktopPrefs::from_ui_json(ui_json.to_string().as_bytes()).unwrap();

        // A material saved into the added location, as the desktop app's shelf finds it
        let mut author = Headless::new_with_brush_dir(Headless::default_session().unwrap(), Filesystem::TrustedLocal, root.join("brushes"));
        author.command_run("layer.add.fill", json!({"color": [1.0, 0.0, 0.0]})).unwrap();
        author.command_run("material.save", json!({"path": location.join("Plate.tcmat").display().to_string()})).unwrap();

        let mut local_client = Headless::with_prefs(Headless::default_session().unwrap(), Filesystem::TrustedLocal, &prefs);
        let mut no_prefs_client = Headless::with_prefs(Headless::default_session().unwrap(), Filesystem::TrustedLocal, &DesktopPrefs::default());
        let mut agent_client = Headless::with_prefs(Headless::default_session().unwrap(), Filesystem::Denied, &prefs);

        let loaded_layers = local_client.session.doc.project.layers.len();
        local_client.command_run("material.load", json!({"name": "Plate"})).unwrap();

        assert!(local_client.session.doc.project.layers.len() > loaded_layers, "the saved material was added");
        assert!(no_prefs_client.command_run("material.load", json!({"name": "Plate"})).is_err(), "without the saved settings the location is unknown");
        assert!(agent_client.command_run("material.load", json!({"name": "Plate"})).is_err(), "an agent session does not read the user's libraries");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn headless_project_switch_keeps_saved_brushes() {
        let brush_dir = std::env::temp_dir().join(format!("tc-headless-switch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&brush_dir);

        let mut client = Headless::new_with_brush_dir(Headless::default_session().unwrap(), Filesystem::TrustedLocal, brush_dir.clone());
        client.command_run("brush.preset.store", json!({"name": "Ink"})).unwrap();
        client.replace(Headless::default_session().unwrap());

        let listed = client.command_run("brush.preset.list", Value::Null).unwrap();
        assert!(listed.as_array().unwrap().iter().any(|item| item["label"] == "Ink"));
        let _ = std::fs::remove_dir_all(&brush_dir);
    }

    #[test]
    fn export_does_not_let_a_later_texture_set_replace_an_earlier_ones_file() {
        let dir = std::env::temp_dir().join(format!("tc-headless-same-name-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let session = texturecraft_engine::sample_session(128, 64).unwrap();
        let mut client = Headless::new_with_brush_dir(session, Filesystem::TrustedLocal, dir.join("brushes"));
        let sets = client.session.set_count();
        assert!(sets >= 2);

        // A template without $textureSet gives every set the same file name
        let preset =
            json!({"name": "same", "maps": [{"file": "same", "format": "Png", "bit_depth": 8, "channels": [["L", {"Channel": {"channel": "Roughness"}}]]}]});
        let r = client.export(&json!({"dir": dir.join("tex").display().to_string(), "preset": preset, "ts": "all"})).unwrap();
        assert_eq!(r["files"].as_array().unwrap().len(), 1, "only the first set's file is written: {r}");
        let warned = r["warnings"].as_array().unwrap().iter().filter(|w| w.as_str().unwrap().contains("so it was not written")).count();
        assert_eq!(warned, sets - 1, "{r}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn untrusted_headless_keeps_brushes_in_memory_only() {
        let brush_dir = std::env::temp_dir().join(format!("tc-headless-denied-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&brush_dir);
        let mut trusted_client = Headless::new_with_brush_dir(Headless::default_session().unwrap(), Filesystem::TrustedLocal, brush_dir.clone());
        trusted_client.command_run("brush.preset.store", json!({"name": "Ink"})).unwrap();

        let mut untrusted_client = Headless::new_with_brush_dir(Headless::default_session().unwrap(), Filesystem::Denied, brush_dir.clone());

        assert!(untrusted_client.session.brush_presets.dir.is_none());
        assert!(untrusted_client.session.brush_presets.list.is_empty());
        let listed = untrusted_client.command_run("brush.preset.list", Value::Null).unwrap();
        assert!(!listed.as_array().unwrap().iter().any(|item| item["label"] == "Ink"));
        untrusted_client.command_run("brush.preset.store", json!({"name": "Session only"})).unwrap();
        assert!(untrusted_client.session.brush_presets.find("Session only").is_some());
        assert!(!brush_dir.join("Session_only.tcbrush").exists());

        let mut preloaded_session = Headless::default_session().unwrap();
        preloaded_session.load_brush_presets(brush_dir.clone());
        let mut preloaded_client = Headless::new_with_brush_dir(preloaded_session, Filesystem::Denied, brush_dir.clone());
        assert!(preloaded_client.session.brush_presets.dir.is_none());
        assert!(preloaded_client.session.brush_presets.list.iter().all(|preset| preset.file.is_none()));
        preloaded_client.command_run("brush.preset.store", json!({"name": "Still private"})).unwrap();
        assert!(!brush_dir.join("Still_private.tcbrush").exists());
        preloaded_client.command_run("brush.preset.delete", json!({"name": "Ink"})).unwrap();
        assert!(brush_dir.join("Ink.tcbrush").exists());
        let _ = std::fs::remove_dir_all(&brush_dir);
    }
}
