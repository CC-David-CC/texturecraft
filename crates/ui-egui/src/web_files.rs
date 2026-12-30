//! File I/O that works without paths. In the browser, File › Open is the browser's file picker and
//! Save / Export are downloads; on the desktop, the same calls ask the host's file picker and run
//! the path-based engine commands (`file.open`, `file.saveAs`, `file.exportTextures`).
//!
//! Picks go through the host's `Files` service (`file_dialogs.rs`). Files dropped on the window arrive
//! through the framework's file drop target ([`DropPolicy`], [`dropped_files`]); a browser drop
//! arrives with its bytes.

use craft::host::PickRequest;
use craft::ui::contract::{OsFile, OsFiles};
use texturecraft_engine::Session;
use texturecraft_engine::core::PROJECT_EXT;
#[cfg(any(target_arch = "wasm32", test))]
use texturecraft_engine::formats::ExportedFile;
use texturecraft_engine::formats::export::sanitize_file_stem;
use texturecraft_engine::formats::mesh_import::MESH_EXTENSIONS;

use crate::TextureCraftApp;
use crate::file_dialogs::Bound;
use crate::i18n::{tr, trf};

/// What File › Open accepts: projects and meshes.
pub const OPEN_EXTS: &[&str] = &[PROJECT_EXT, "glb", "gltf", "fbx", "dae", "usd", "usda", "usdc", "usdz", "abc", "obj", "ply", "stl"];

/// Images File › Import resources accepts.
pub const IMAGE_EXTS: &[&str] = &["png", "jpg", "jpeg", "tga", "tif", "tiff", "bmp", "webp", "exr", "hdr"];

/// Equirect HDR images Display settings › Import HDR accepts.
pub const ENV_EXTS: &[&str] = &["hdr", "exr"];

/// Materials File › Import material adds as layers: smart materials, MaterialCraft portable
/// materials and MaterialCraft packages.
pub const MATERIAL_EXTS: &[&str] = &["tcmat", "mcmat", "mcraft"];

/// Texture size of a project made from an opened mesh (smaller on the single-threaded web).
const MESH_RESOLUTION: u32 = if cfg!(target_arch = "wasm32") { 1024 } else { 2048 };

/// Bake mode's mesh pick: one cage, or several high-definition meshes.
fn bake_mesh_request(cage: bool) -> PickRequest {
    let request = if cage { PickRequest::open("bake-mesh") } else { PickRequest::open_many("bake-mesh") };
    request.filter(tr("Meshes"), &MESH_EXTENSIONS)
}

/// Display settings › Import HDR's pick.
fn environment_request() -> PickRequest {
    PickRequest::open("environment").filter(tr("HDR environments"), ENV_EXTS)
}

/// Whether a project is open for a picked file to change; reports it when none is. A late answer
/// must not modify the placeholder of a closed project.
fn project_open_for_pick(app: &mut TextureCraftApp) -> bool {
    if !app.session.project_open {
        app.toast(tr("No project is open"), true);
    }
    app.session.project_open
}

/// Bake mode: add high polys (they load on a worker) or load the cage, once the picker answers.
#[cfg(not(target_arch = "wasm32"))]
pub fn import_bake_mesh(app: &mut TextureCraftApp, _ctx: &egui::Context, cage: bool) {
    app.ask_file(bake_mesh_request(cage), Bound::Project, move |app, paths| {
        let mut paths = paths.iter().map(|path| path.display().to_string());
        if !cage {
            app.load_high_polys(paths);
        } else if let Some(path) = paths.next() {
            app.run("bake.cage.set", serde_json::json!({ "path": path }));
        }
    });
}

/// Display settings › Import HDR: pick an equirect `.hdr`/`.exr`, import it as a resource and
/// light the scene with it, on a later frame when the picker answers.
#[cfg(not(target_arch = "wasm32"))]
pub fn import_environment(app: &mut TextureCraftApp, _ctx: &egui::Context) {
    app.ask_file(environment_request(), Bound::Project, |app, paths| {
        if let Some(path) = paths.first() {
            environment_picked(app, path);
        }
    });
}

/// The picked environment image at `path` becomes a resource and lights the scene.
#[cfg(not(target_arch = "wasm32"))]
fn environment_picked(app: &mut TextureCraftApp, path: &std::path::Path) {
    if !project_open_for_pick(app) {
        return;
    }

    if let Some(r) = app.run("resource.import", serde_json::json!({ "path": path.display().to_string() }))
        && let Some(name) = r.get("name").and_then(|n| n.as_str())
    {
        use_environment(app, name);
    }
}

/// New project › Select...: the picked mesh becomes the dialog's file, unless the dialog was
/// closed or opened again since it asked (`opening_id`). A stale pick's bytes are dropped.
#[cfg(any(target_arch = "wasm32", test))]
fn new_project_mesh_picked(app: &mut TextureCraftApp, opening_id: u64, name: String, bytes: std::sync::Arc<Vec<u8>>) {
    if let Some(dialog) = crate::new_project_advanced::dialog_mut(app).filter(|dialog| dialog.opening_id() == opening_id) {
        dialog.set_mesh_file(name, bytes);
    }
}

/// Make image resource `name` the environment.
pub(crate) fn use_environment(app: &mut TextureCraftApp, name: &str) {
    let env = format!("{}{name}", texturecraft_engine::core::project::ENV_RESOURCE_PREFIX);
    if app.run("display.set", serde_json::json!({ "environment": env })).is_some() {
        app.toast(trf("Environment: {name}", &[("name", &name)]), false);
    }
}

/// Import an image as a project resource, or replace the session with a `.tcraft` project or a
/// mesh file's bytes, after asking to save unsaved changes (errors become toasts).
pub fn load(app: &mut TextureCraftApp, name: &str, bytes: Vec<u8>) {
    let path = std::path::Path::new(name);
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if (IMAGE_EXTS.contains(&ext.as_str()) || MATERIAL_EXTS.contains(&ext.as_str())) && !app.session.project_open {
        app.toast(tr("No project is open"), true);
        return;
    }

    if IMAGE_EXTS.contains(&ext.as_str()) {
        match app.session.import_resource_bytes(name, bytes) {
            Ok(res) => {
                app.ui.dock.focus(crate::docking::Panel::Assets);
                app.toast(trf("Imported {name}", &[("name", &res)]), false);
            }
            Err(e) => app.toast(trf("Couldn't import {name}: {error}", &[("name", &name), ("error", &e)]), true),
        }
        return;
    }

    if MATERIAL_EXTS.contains(&ext.as_str()) {
        if let Err(e) = app.session.add_smart_material_bytes(&bytes) {
            app.toast(trf("Couldn't import {name}: {error}", &[("name", &name), ("error", &e)]), true);
        }
        return;
    }
    if app.account_project() {
        app.toast("Open TextureCraft projects from WebOS Files.", true);
        return;
    }
    let bytes = std::sync::Arc::new(bytes);
    if crate::windows::ask_to_save(app, crate::state::Unsaved::Load(name.into(), bytes.clone())) {
        return;
    }

    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Untitled");
    let next = if ext == PROJECT_EXT { Session::from_project_bytes(&bytes) } else { Session::from_mesh_bytes(name, &bytes, MESH_RESOLUTION, stem) };
    match next {
        Ok(next) => {
            app.session.switch_to(next);
            crate::pbr_import::discard(app);
            app.discard_resize();
            app.layers_view = Default::default();
            app.toast(trf("Opened {name}", &[("name", &name)]), false);
        }
        Err(e) => app.toast(trf("Couldn't open {name}: {error}", &[("name", &name), ("error", &e)]), true),
    }
}

/// What the window's file drop takes. Project Configuration holds the window while it is open: only images
/// reach through it, to the Import Resources queue behind it. Otherwise the window takes any file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DropPolicy {
    held: bool,
}

impl DropPolicy {
    /// The policy for the app's state in this pass.
    pub(crate) fn of(app: &TextureCraftApp) -> Self {
        // Project Configuration is a desktop dialog: the browser build has none to hold the window.
        #[cfg(not(target_arch = "wasm32"))]
        let held = app.framework_dialogs.is_open::<crate::project_config::ProjectConfigDialog>();
        #[cfg(target_arch = "wasm32")]
        let held = {
            let _ = app;
            false
        };
        DropPolicy { held }
    }

    /// Whether the window's drop target also takes files while a modal holds the window (desktop only: the
    /// browser has no Import Resources queue).
    pub(crate) fn under_modal(self) -> bool {
        self.held && cfg!(not(target_arch = "wasm32"))
    }

    /// Whether the window takes `file` under this policy.
    pub(crate) fn takes(self, file: &OsFile) -> bool {
        !self.held || is_image_path(file.path.as_deref().unwrap_or_else(|| std::path::Path::new(&file.name)))
    }
}

fn is_image_path(path: &std::path::Path) -> bool {
    path.extension().and_then(|extension| extension.to_str()).is_some_and(|extension| IMAGE_EXTS.iter().any(|image| extension.eq_ignore_ascii_case(image)))
}

/// The files the window's drop target took in this pass. A desktop file is a path; a browser file carries its bytes.
pub(crate) fn dropped_files(app: &mut TextureCraftApp, policy: DropPolicy, files: &OsFiles) {
    #[cfg(not(target_arch = "wasm32"))]
    if app.loading() {
        refuse_drop_while_loading(app);
        return;
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        let paths: Vec<_> = files.files.iter().filter(|file| policy.takes(file)).filter_map(|file| file.path.clone()).collect();
        if paths.is_empty() {
            return;
        }

        // Images accepted by a held window join the resource queue without opening a PBR dialog
        if policy.held {
            dropped_paths(app, paths);
            return;
        }

        // Folders, archives and groups of named PBR maps get first choice of files
        let pbr_indices = crate::pbr_import::dropped(app, &paths);
        let loose_paths = paths.into_iter().enumerate().filter_map(|(index, path)| pbr_indices.binary_search(&index).is_err().then_some(path));
        dropped_paths(app, loose_paths);
    }
    #[cfg(target_arch = "wasm32")]
    for file in files.files.iter().filter(|file| policy.takes(file)) {
        match &file.bytes {
            Some(bytes) => load(app, &file.name, bytes.to_vec()),
            None => log::warn!("couldn't read dropped file {}", file.name),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn dropped_paths(app: &mut TextureCraftApp, paths: impl IntoIterator<Item = std::path::PathBuf>) {
    if app.loading() {
        refuse_drop_while_loading(app);
        return;
    }

    continue_drop(app, paths.into_iter().collect());
}

#[cfg(not(target_arch = "wasm32"))]
fn refuse_drop_while_loading(app: &mut TextureCraftApp) {
    app.toast(tr("A project is loading. Drop the files again when it is open."), true);
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn continue_drop(app: &mut TextureCraftApp, mut paths: std::collections::VecDeque<std::path::PathBuf>) {
    if paths.is_empty() {
        return;
    }

    let queue_before_drop = app.ui.windows.import_resources.as_ref().map(|window| (window.opening_id, window.rows.len()));

    let mut rejection_announced = false;
    let mut images = Vec::new();
    while let Some(path) = paths.pop_front() {
        if is_image_path(&path) {
            images.push(path);
            continue;
        }

        crate::import_resources::queue_dropped_images(app, std::mem::take(&mut images), &mut rejection_announced);

        let display_path = path.display().to_string();
        let extension = path.extension().and_then(|extension| extension.to_str()).unwrap_or("");
        if MATERIAL_EXTS.iter().any(|material| extension.eq_ignore_ascii_case(material)) {
            app.run("material.load", serde_json::json!({ "path": display_path }));
            continue;
        }

        // Keep subsequent paths with the request that can establish their destination
        crate::windows::open_dropped_path(app, display_path, paths);
        if !app.loading() {
            crate::import_resources::announce_drop_additions(app, queue_before_drop);
        }
        return;
    }

    crate::import_resources::queue_dropped_images(app, images, &mut rejection_announced);
    crate::import_resources::announce_drop_additions(app, queue_before_drop);
}

/// The project's download / suggested file name.
pub fn project_file_name(app: &TextureCraftApp) -> String {
    format!("{}.{PROJECT_EXT}", sanitize_file_stem(&app.session.doc.project.name))
}

/// Pack exported textures into one zip archive.
#[cfg(any(target_arch = "wasm32", test))]
fn zip_files(files: Vec<ExportedFile>) -> Result<Vec<u8>, String> {
    let mut zip = craft::zip::Writer::new();
    for f in files {
        // Reserve ZIP64 headers up front, even for small entries
        zip.add_with(&f.name, craft::zip::Compression::Deflated, |out| out.write_all(&f.bytes)).map_err(|e| e.to_string())?;
    }
    zip.finish().map_err(|e| e.to_string())
}

#[cfg(any(target_arch = "wasm32", test))]
use texturecraft_engine::shader_parameters::shader_parameters_sidecar;

#[cfg(target_arch = "wasm32")]
pub use web::{
    download, export_mesh, export_textures, import_bake_mesh, import_environment, import_images, import_material, open, open_sample_project,
    pick_new_project_mesh, save_project, sync_unsaved, unsaved,
};

#[cfg(target_arch = "wasm32")]
mod web {
    use super::*;
    use serde_json::Value;
    use wasm_bindgen::JsCast as _;

    /// Whether the project has unsaved changes, for the page's `beforeunload` listener.
    static UNSAVED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    /// Refresh [`unsaved`] (once per frame).
    pub fn sync_unsaved(app: &TextureCraftApp) {
        UNSAVED.store(app.session.modified, std::sync::atomic::Ordering::Relaxed);
    }

    /// Whether closing or reloading the page would lose unsaved changes.
    pub fn unsaved() -> bool {
        UNSAVED.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Loads every picked file.
    fn load_all(app: &mut TextureCraftApp, files: Vec<(String, Vec<u8>)>) {
        for (name, bytes) in files {
            load(app, &name, bytes);
        }
    }

    /// File › Open: the browser's file picker; the file loads on a later frame.
    pub fn open(app: &mut TextureCraftApp) {
        app.ask_contents(PickRequest::open("project").filter(tr("Projects and meshes"), OPEN_EXTS), Bound::App, load_all);
    }

    /// File > Open Sample Project: choose a saved TextureCraft project.
    pub fn open_sample_project(app: &mut TextureCraftApp) {
        app.ask_contents(PickRequest::open("project").filter(tr("TextureCraft project"), &[PROJECT_EXT]), Bound::App, load_all);
    }

    /// File › Import material: pick materials; they add as layers on a later frame.
    pub fn import_material(app: &mut TextureCraftApp) {
        app.ask_contents(PickRequest::open_many("material").filter(tr("Materials"), MATERIAL_EXTS), Bound::App, load_all);
    }

    /// File › Import resources: pick images; they import on a later frame.
    pub fn import_images(app: &mut TextureCraftApp) {
        app.ask_contents(PickRequest::open_many("resource").filter(tr("Images"), IMAGE_EXTS), Bound::App, load_all);
    }

    /// Display settings › Import HDR: pick an equirect image; it becomes the environment on a
    /// later frame.
    pub fn import_environment(app: &mut TextureCraftApp, _ctx: &egui::Context) {
        app.ask_contents(environment_request(), Bound::Project, |app, files| {
            for (name, bytes) in files {
                environment_bytes(app, &name, bytes);
            }
        });
    }

    fn environment_bytes(app: &mut TextureCraftApp, name: &str, bytes: Vec<u8>) {
        if !project_open_for_pick(app) {
            return;
        }

        match app.session.import_resource_bytes(name, bytes) {
            Ok(res) => use_environment(app, &res),
            Err(e) => app.toast(trf("Couldn't import {name}: {error}", &[("name", &name), ("error", &e)]), true),
        }
    }

    /// Bake mode: pick high-definition meshes (or the cage); they load on a later frame.
    pub fn import_bake_mesh(app: &mut TextureCraftApp, _ctx: &egui::Context, cage: bool) {
        app.ask_contents(bake_mesh_request(cage), Bound::Project, move |app, files| {
            for (name, bytes) in files {
                if !project_open_for_pick(app) {
                    return;
                }

                if cage {
                    match app.session.set_cage_bytes(&name, bytes) {
                        Ok(n) => app.toast(trf("Cage: {name}", &[("name", &n)]), false),
                        Err(e) => app.toast(trf("Couldn't import {name}: {error}", &[("name", &name), ("error", &e)]), true),
                    }
                } else {
                    match app.session.add_high_poly_bytes(&name, bytes) {
                        Ok(n) => app.toast(trf("High poly: {name}", &[("name", &n)]), false),
                        Err(e) => app.toast(trf("Couldn't import {name}: {error}", &[("name", &name), ("error", &e)]), true),
                    }
                }
            }
        });
    }

    /// New project › Select...: pick the mesh file for the dialog opening `opening_id`; Create
    /// reads it once it has arrived.
    pub fn pick_new_project_mesh(app: &mut TextureCraftApp, opening_id: u64) {
        let request = PickRequest::open("mesh").filter(tr("3D meshes"), &MESH_EXTENSIONS);
        app.ask_contents(request, Bound::App, move |app, files| {
            if let Some((name, bytes)) = files.into_iter().next() {
                new_project_mesh_picked(app, opening_id, name, std::sync::Arc::new(bytes));
            }
        });
    }

    /// File › Save: download the project as `<name>.tcraft`.
    pub fn save_project(app: &mut TextureCraftApp) {
        let name = project_file_name(app);

        match app.session.to_project_bytes().map_err(|e| e.to_string()).and_then(|bytes| download(&name, &bytes)) {
            Ok(()) => {
                if !app.account_project() {
                    app.session.modified = false;
                }
                app.session.log.info("Project", format!("Saved {name}"));
                app.toast(trf("Downloaded {name}", &[("name", &name)]), false);
            }
            Err(e) => app.toast(trf("Couldn't save {name}: {error}", &[("name", &name), ("error", &e)]), true),
        }
    }

    /// File › Export Mesh: download the working mesh as `ext`: `glb` or `usdz` with its
    /// textures inside, else OBJ.
    pub fn export_mesh(app: &mut TextureCraftApp, ext: &str) {
        let name = format!("{}.{ext}", sanitize_file_stem(&app.session.doc.project.name));
        let bytes = match ext {
            "glb" => app.session.mesh_glb_bytes_with_normals(app.ui.mesh_recompute_normals),
            "usdz" => app.session.mesh_usd_with_normals(texturecraft_engine::formats::UsdFormat::Usdz, app.ui.mesh_recompute_normals).map(|u| u.bytes),
            _ => app.session.mesh_obj_bytes_with_normals(app.ui.mesh_recompute_normals),
        };
        match bytes.map_err(|e| e.to_string()).and_then(|b| download(&name, &b)) {
            Ok(()) => app.toast(trf("Downloaded {name}", &[("name", &name)]), false),
            Err(e) => app.toast(trf("Couldn't export the mesh: {error}", &[("error", &e)]), true),
        }
    }

    /// Export each texture set with its own `file.exportTextures` params (minus `dir`): one file
    /// downloads as is, several as `<project>_textures.zip`.
    pub fn export_textures(app: &mut TextureCraftApp, jobs: &[(usize, Value)]) {
        match export(app, jobs) {
            Ok(name) => app.toast(trf("Downloaded {name}", &[("name", &name)]), false),
            Err(e) => app.toast(trf("Couldn't export textures: {error}", &[("error", &e)]), true),
        }
    }

    fn export(app: &mut TextureCraftApp, jobs: &[(usize, Value)]) -> Result<String, String> {
        let options = jobs
            .iter()
            .map(|(_, params)| texturecraft_engine::file_cmds::export_options(&app.session, params, "file.exportTextures"))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;
        let jobs_with_options = jobs.iter().zip(&options).map(|((set_index, _), options)| (*set_index, options));
        let mut files = app.session.export_file_jobs(jobs_with_options).map_err(|error| error.to_string())?;

        if app.ui.export.shader_parameters {
            let sets: Vec<usize> = jobs.iter().map(|(set_index, _)| *set_index).collect();
            match shader_parameters_sidecar(&app.session.doc.project, &sets, &files) {
                Ok(sidecar) => files.push(sidecar),
                Err(error) => {
                    app.session.log.warnings("MapExporter", [format!("The shader settings file was not written: {error}")]);
                    app.toast(trf("The shader settings file was not written: {error}", &[("error", &error)]), true);
                }
            }
        }
        app.session.log.warnings("MapExporter", files.iter().flat_map(|file| file.warnings.iter().cloned()));
        let file_count = files.len();

        let name = match files.as_slice() {
            [] => return Err("the preset produced no files".into()),
            [f] => {
                download(&f.name, &f.bytes)?;
                f.name.clone()
            }
            _ => {
                let name = format!("{}_textures.zip", sanitize_file_stem(&app.session.doc.project.name));
                download(&name, &zip_files(files)?)?;
                name
            }
        };

        app.session.log.info("MapExporter", format!("Exported {file_count} textures ({name})"));
        Ok(name)
    }

    /// Start a browser download of `bytes` named `name` (Blob + a temporary `<a download>`).
    pub fn download(name: &str, bytes: &[u8]) -> Result<(), String> {
        let js = |e: wasm_bindgen::JsValue| format!("{e:?}");
        let window = web_sys::window().ok_or("no window")?;
        let document = window.document().ok_or("no document")?;
        let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes));
        let opts = web_sys::BlobPropertyBag::new();
        opts.set_type(if name.ends_with(".zip") { "application/zip" } else { "application/octet-stream" });
        let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &opts).map_err(js)?;
        let anchor: web_sys::HtmlAnchorElement = document.create_element("a").map_err(js)?.dyn_into().map_err(|_| "not an anchor")?;
        anchor.set_download(name);
        anchor.style().set_property("display", "none").map_err(js)?;
        let body = document.body().ok_or("no body")?;

        let url = web_sys::Url::create_object_url_with_blob(&blob).map_err(js)?;
        anchor.set_href(&url);
        if let Err(error) = body.append_with_node_1(&anchor) {
            let _ = web_sys::Url::revoke_object_url(&url);
            return Err(js(error));
        }

        let download_url = url.clone();
        let revoke = wasm_bindgen::closure::Closure::once(move || {
            let _ = web_sys::Url::revoke_object_url(&download_url);
        });

        // The download keeps its own reference once the click dispatches
        const DOWNLOAD_URL_LIFETIME_MS: i32 = 10_000;
        if let Err(error) = window.set_timeout_with_callback_and_timeout_and_arguments_0(revoke.as_ref().unchecked_ref(), DOWNLOAD_URL_LIFETIME_MS) {
            anchor.remove();
            let _ = web_sys::Url::revoke_object_url(&url);
            return Err(js(error));
        }

        // The timer owns the callback now, so release its Wasm reference slot
        drop(revoke.into_js_value());
        anchor.click();
        anchor.remove();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    use egui_kittest::Harness;

    fn harness(session: Session) -> Harness<'static, TextureCraftApp> {
        Harness::builder().with_context_setup(crate::framework::install_headless).build_eframe(|context| TextureCraftApp::new(context, session))
    }

    fn opening(app: &mut TextureCraftApp) -> Option<u64> {
        crate::new_project_advanced::dialog_mut(app).map(|dialog| dialog.opening_id())
    }

    /// Whether the open dialogs `ui.inspect` reports mention `name`: the New Project dialog's
    /// fields are private, so its file is read the way automation reads it.
    fn dialogs_mention(harness: &mut Harness<'_, TextureCraftApp>, name: &str) -> bool {
        let ctx = harness.ctx.clone();
        let reply = crate::control::handle(harness.state_mut(), &ctx, "ui.inspect", &serde_json::Value::Null);
        reply["result"]["dialogs"].to_string().contains(name)
    }

    #[test]
    fn mesh_picks_only_update_the_current_new_project_request() {
        let mut harness = harness(Session::closed().unwrap());
        crate::new_project_advanced::open(harness.state_mut());
        let current = opening(harness.state_mut()).expect("New Project is open");

        let first = Arc::new(vec![2; 4096]);
        let first_buffer = Arc::downgrade(&first);
        new_project_mesh_picked(harness.state_mut(), current, "new.obj".into(), first);
        let stale = Arc::new(vec![1; 8192]);
        let stale_buffer = Arc::downgrade(&stale);
        new_project_mesh_picked(harness.state_mut(), current.wrapping_sub(1), "stale.obj".into(), stale);

        assert!(dialogs_mention(&mut harness, "new.obj"), "the current opening takes its pick");
        assert!(!dialogs_mention(&mut harness, "stale.obj"), "an older opening's pick changes nothing");
        assert!(stale_buffer.upgrade().is_none(), "the stale pick's bytes are dropped");

        crate::new_project_advanced::open(harness.state_mut());
        harness.run_steps(1);
        let reopened = opening(harness.state_mut()).expect("New Project is open again");
        assert_ne!(reopened, current);
        let previous = Arc::new(vec![3; 2048]);
        let previous_buffer = Arc::downgrade(&previous);
        new_project_mesh_picked(harness.state_mut(), current, "previous.obj".into(), previous);

        assert!(!dialogs_mention(&mut harness, "previous.obj"), "a pick for the closed opening changes nothing");
        assert!(!dialogs_mention(&mut harness, "new.obj"), "the new opening starts without a file");
        assert!(previous_buffer.upgrade().is_none());
        assert!(first_buffer.upgrade().is_none(), "the earlier opening's file is released");
    }

    #[test]
    fn environment_pick_after_close_does_not_edit_the_placeholder() {
        let mut harness = harness(texturecraft_engine::sample_session(128, 32).unwrap());
        let file = std::env::temp_dir().join(format!("texturecraft-environment-pick-{}.png", std::process::id()));
        std::fs::write(&file, texturecraft_engine::formats::gray16_png(1, 1, [0.5].into_iter()).unwrap()).unwrap();

        assert!(harness.state_mut().run("file.close", serde_json::Value::Null).is_some());
        let placeholder_resources = harness.state().session.doc.resources.len();
        environment_picked(harness.state_mut(), &file);

        assert!(!harness.state().session.can_undo());
        assert_eq!(harness.state().session.doc.resources.len(), placeholder_resources, "the placeholder gains no resource");

        assert!(harness.state_mut().run("project.new", serde_json::json!({"mesh": "cube", "resolution": 128})).is_some());
        let resources = harness.state().session.doc.resources.len();
        environment_picked(harness.state_mut(), &file);

        assert!(harness.state().session.doc.resources.len() > resources, "an open project takes the environment");
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn shader_sidecar_does_not_take_a_texture_folder_name() {
        let project = texturecraft_engine::core::Project::new("Chair", "builtin:sphere");
        let name = "chair_SHADERS.json/Color.png";
        let mut files = vec![ExportedFile { name: name.into(), bytes: vec![1, 2, 3], width: 1, height: 1, warnings: Vec::new() }];

        let error = shader_parameters_sidecar(&project, &[], &files).unwrap_err();

        assert!(error.contains("Chair_shaders.json"));
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].name, name);

        files[0].name = "Chair_shaders.json_backup/Color.png".into();
        files.push(shader_parameters_sidecar(&project, &[], &files).unwrap());
        let bytes = zip_files(files).unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();

        assert_eq!(archive.len(), 2);
        assert!(archive.by_name("Chair_shaders.json_backup/Color.png").is_ok());
        assert!(archive.by_name("Chair_shaders.json").is_ok());
    }

    #[test]
    fn zip_round_trips_every_export_file() {
        let file = |name: &str, bytes: &[u8]| ExportedFile { name: name.into(), bytes: bytes.to_vec(), width: 1, height: 1, warnings: Vec::new() };
        let normal = [7u8; 4096];
        let expected = [("z_BaseColor.png", b"one".as_slice()), ("a_Normal.png", normal.as_slice())];
        let files = expected.iter().map(|(name, bytes)| file(name, bytes)).collect();

        let bytes = zip_files(files).unwrap();
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).unwrap();

        assert_eq!(zip.len(), expected.len());
        for (index, (name, expected_bytes)) in expected.into_iter().enumerate() {
            let mut entry = zip.by_index(index).unwrap();
            assert_eq!(entry.name().unwrap(), name);
            assert_eq!(entry.compression(), zip::CompressionMethod::Deflated);
            let header = entry.header_start() as usize;
            let name_len = u16::from_le_bytes(bytes[header + 26..header + 28].try_into().unwrap()) as usize;
            let extra = header + 30 + name_len;
            assert_eq!(&bytes[extra..extra + 4], &[1, 0, 16, 0], "expected a ZIP64 size extra field");
            let mut out = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut out).unwrap();
            assert_eq!(out, expected_bytes);
        }
    }
}
