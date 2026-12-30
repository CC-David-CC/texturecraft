//! The export job and the window's once-per-frame rules: starting an export, writing one texture
//! set per frame, and the commands the window's tab strip runs.

use serde_json::json;

#[cfg(not(target_arch = "wasm32"))]
use super::params::plan_set;
use super::params::{selected_plans, set_params};
use crate::TextureCraftApp;
use crate::i18n::{tr, trf};

use crate::state::ConsoleLine;
#[cfg(not(target_arch = "wasm32"))]
use crate::state::ExportSetPlan;

/// Texture sets ticked in the export dialog.
pub(super) fn export_selection(app: &TextureCraftApp) -> Vec<usize> {
    (0..app.session.set_count()).filter(|i| !app.ui.export.skip.contains(i)).collect()
}

/// How far a running export is, 0 to 1.
pub(super) fn progress(job: &crate::state::ExportJob) -> f32 {
    let done = job.total - job.pending.len();
    if job.total == 0 { 1.0 } else { done as f32 / job.total as f32 }
}

/// The window's rules, once per frame before the UI. While the window is closed it forgets what
/// belongs to one opening; while it is open it keeps the settings with the project, takes the
/// snapshot Cancel goes back to and plans the files the footer counts and the List of exports tab
/// shows. The export itself advances in `step`, after the panels.
pub(crate) fn logic(app: &mut TextureCraftApp) {
    if !app.ui.windows.export {
        // The window opens on Settings again; an export stops with it
        let export = &mut app.ui.export;
        export.job = None;
        export.ask = None;
        export.pending_drop = None;
        export.opened_with = None;
        export.tab = 0;
        export.page = None;
        export.folded_sets.clear();
        crate::export_templates::update_previews(app);
        return;
    }

    // Settings saved under the default template's old name
    if !app.session.has_user_export_preset(&app.ui.export.preset)
        && let Some(b) = texturecraft_engine::formats::builtin_preset(&app.ui.export.preset)
        && b.name != app.ui.export.preset
    {
        app.ui.export.preset = b.name;
    }
    super::keep_file_type_visible(&mut app.ui.export);
    super::follow_texture_sets(app);

    // A map waiting for its source channel belongs to the Output templates tab
    if app.ui.export.tab != 1 {
        app.ui.export.pending_drop = None;
    }
    if app.ui.export.opened_with.is_none() {
        let mut now = app.ui.export.clone();
        now.draft = None;
        app.ui.export.opened_with = Some(Box::new(now));
    }

    // The Output templates tab plans its own previews; the other tabs count and list these
    if app.ui.export.tab != 1 {
        app.ui.export.plans = selected_plans(app);
    }
    crate::export_templates::update_previews(app);
}

/// Writes the next texture set of a running export, once per frame after the panels have handled
/// their input, so a Cancel or a close in this frame stops the export before another set is
/// written. The frame that started the export writes nothing, and a second pass of a frame writes
/// no second texture set.
pub(crate) fn step(app: &mut TextureCraftApp, ctx: &egui::Context) {
    if !app.ui.windows.export {
        return;
    }
    let frame = ctx.cumulative_frame_nr();
    let Some(job) = app.ui.export.job.as_mut() else { return };
    if job.frame == frame {
        return;
    }
    job.frame = frame;
    export_step(app);

    // The bar sits in the footer, away from the focus: each written set is announced
    if let Some(job) = &app.ui.export.job {
        craft::ui::contract::announce(ctx, format!("{:.0}%", progress(job) * 100.0), craft::ui::contract::Politeness::Polite);
    }
    ctx.request_repaint();
}

/// Tick every texture set and every output map of the overrides
pub(crate) fn include_all(app: &mut TextureCraftApp) {
    app.ui.export.skip.clear();
    for o in app.ui.export.sets.values_mut() {
        o.maps.values_mut().for_each(|m| m.enabled = true);
    }
    app.ui.export.sets.retain(|_, o| !o.is_default());
}

/// Show the output folder in the system's file manager (created first when missing)
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn open_output_directory(app: &mut TextureCraftApp, ctx: &egui::Context) {
    let settings = &app.ui.export;
    let directory = settings.job.as_ref().filter(|job| !job.preview.is_empty()).map_or(&settings.dir, |job| &job.directory);
    let dir = std::path::PathBuf::from(directory);
    let opened = std::fs::create_dir_all(&dir).map_err(|e| e.to_string()).and_then(|()| app.reveal_in_folder(ctx, &dir));
    if let Err(e) = opened {
        app.toast(trf("Could not open {folder}: {error}", &[("folder", &dir.display()), ("error", &e)]), true);
    }
}

/// Start exporting the selected texture sets: the window shows List of exports, the console and
/// a progress bar, and writes one texture set per frame. Each set's settings and the output
/// folder are taken now, so changing them while it runs does not change what it writes.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn start_export(app: &mut TextureCraftApp) {
    let selection = export_selection(app);
    if selection.is_empty() {
        return;
    }

    let dir = app.ui.export.dir.clone();
    let pending: Vec<(usize, serde_json::Value)> = selection
        .into_iter()
        .map(|set_index| {
            let mut params = set_params(app, set_index);
            params["dir"] = json!(dir);

            // Capture the template so edits during export cannot change the files
            let preset = params.get("preset").and_then(serde_json::Value::as_str).and_then(|name| app.session.export_preset(name));
            if let Some(preset) = preset.and_then(|preset| serde_json::to_value(preset).ok()) {
                params["preset"] = preset;
            }

            (set_index, params)
        })
        .collect();

    let preview: Vec<_> = pending.iter().filter_map(|(index, params)| plan_set(app, *index, params)).collect();
    let error = preview.iter().find_map(|plan| plan.files.as_ref().err().cloned()).or_else(|| name_clash(&preview)).or_else(|| {
        let paths = preview.iter().filter_map(|plan| plan.files.as_ref().ok()).flat_map(planned_names);
        texturecraft_engine::formats::export::validate_export_paths(paths).err().map(|error| trf("Export stopped: {error}", &[("error", &error)]))
    });

    let export = &mut app.ui.export;
    export.tab = 2;
    export.console = vec![ConsoleLine::Step(tr("Preparing texture export").into())];
    if let Some(error) = error {
        export.console.push(ConsoleLine::Step(error.clone()));
        app.toast(error, true);
        return;
    }

    export.job = Some(crate::state::ExportJob {
        total: pending.len(),
        pending,
        preview,
        directory: dir,
        usd_asset: export.usd_asset,
        shader_parameters: export.shader_parameters,
        ..Default::default()
    });
}

/// In the browser the textures download (one zip for several files).
#[cfg(target_arch = "wasm32")]
pub(super) fn start_export(app: &mut TextureCraftApp) {
    let jobs: Vec<(usize, serde_json::Value)> = export_selection(app).into_iter().map(|ts| (ts, set_params(app, ts))).collect();
    crate::web_files::export_textures(app, &jobs);
}

/// Two texture sets that would write a file of the same name (ignoring case, as Windows and macOS
/// do): the later one would replace the earlier one's file, so the export does not start.
#[cfg(not(target_arch = "wasm32"))]
fn name_clash(preview: &[ExportSetPlan]) -> Option<String> {
    let mut seen = std::collections::HashMap::new();
    for (index, set) in preview.iter().enumerate() {
        let Ok(files) = &set.files else { continue };
        for file in planned_names(files) {
            let (first_index, first_name) = *seen.entry(texturecraft_engine::formats::export::file_name_key(file)).or_insert((index, &set.name));
            if first_index != index {
                return Some(trf(
                    "Texture sets {first} and {second} both export {file}: add $textureSet to the template's file names or rename a texture set",
                    &[("first", first_name), ("second", &set.name), ("file", &file)],
                ));
            }
        }
    }
    None
}

#[cfg(not(target_arch = "wasm32"))]
fn planned_names(plan: &serde_json::Value) -> impl Iterator<Item = &str> {
    plan.as_array().into_iter().flatten().filter_map(|file| file.get("file").and_then(serde_json::Value::as_str))
}

fn planned_file_shapes(plan: &serde_json::Value) -> impl Iterator<Item = [&serde_json::Value; 3]> {
    plan.as_array().into_iter().flatten().map(|file| [&file["file"], &file["size"], &file["height"]])
}

/// Write the next texture set of the running export, logging each step;
/// the last one finishes the export. A failed command (its error already shown) stops it.
fn export_step(app: &mut TextureCraftApp) {
    let Some(job) = app.ui.export.job.as_mut() else { return };
    if job.pending.is_empty() {
        let written = std::mem::take(&mut job.written);
        let console = &mut app.ui.export.console;
        console.push(ConsoleLine::Step(tr("All selected texture sets processed").into()));
        if written.is_empty() {
            console.push(ConsoleLine::Step(tr("No files were written").into()));
        } else {
            console.extend([
                ConsoleLine::Step(tr("Collecting the exported files").into()),
                ConsoleLine::Done(tr("Texture export complete").into()),
                ConsoleLine::Done(tr("Files saved").into()),
            ]);
            console.extend(written.into_iter().map(ConsoleLine::Done));
        }

        app.ui.export.job = None;
        return;
    }

    let (set_index, mut params) = job.pending.remove(0);
    let name = app.session.doc.project.texture_sets.get(set_index).map(|t| t.name.clone()).unwrap_or_default();

    // Project edits can invalidate the frozen filenames or output sizes
    params["ts"] = json!(set_index);
    if let Some(Ok(initial)) = job.preview.iter().find(|plan| plan.index == Some(set_index)).map(|plan| &plan.files) {
        let current = texturecraft_engine::execute(&mut app.session, "export.plan", &params);
        if !current.is_ok_and(|current| planned_file_shapes(&current).eq(planned_file_shapes(initial))) {
            let error = trf("Export stopped: the planned files for {set} changed", &[("set", &name)]);
            app.ui.export.job = None;
            app.ui.export.console.push(ConsoleLine::Step(error.clone()));
            app.toast(error, true);
            return;
        }
    }

    let set = || ConsoleLine::Set(name.clone());
    app.ui.export.console.extend([set(), set(), ConsoleLine::Step(tr("Rendering the selected maps").into())]);

    // Protect concrete files and UDIM references from earlier texture sets
    if let Some(job) = app.ui.export.job.as_ref().filter(|job| !job.written.is_empty()) {
        params["reservedNames"] = job.written.iter().chain(&job.material_udim_patterns).map(|name| json!(name)).collect();
    }

    let directory = std::path::PathBuf::from(params["dir"].as_str().unwrap_or_default());

    // The last command writes the USD asset from the params of every command, so a canceled or failed export writes none
    if let Some(job) = app.ui.export.job.as_mut().filter(|job| job.usd_asset) {
        job.sent.push(params.clone());
        if job.pending.is_empty() {
            params["usdAsset"] = json!(job.sent);
        }
    }

    // The last command writes the shader parameters, listing every texture set of the export
    if let Some(job) = app.ui.export.job.as_ref().filter(|job| job.shader_parameters && job.pending.is_empty()) {
        params["shaderParameters"] = job.preview.iter().filter_map(|plan| plan.index).collect();
    }

    let Some(response) = app.run("file.exportTextures", params) else {
        app.ui.export.job = None;
        return;
    };

    // A USD asset that could not be written also shows as an error toast
    let usd_failure = response_strings(&response, "warnings").find(|warning| warning.starts_with(texturecraft_engine::file_cmds::USD_ASSET_FAILED));
    if let Some(warning) = usd_failure {
        app.toast(warning.to_string(), true);
    }

    // Names relative to the output folder keep a template's folders
    let relative = |file: &str| {
        let path = std::path::Path::new(file);
        match path.strip_prefix(&directory) {
            Ok(inside) => inside.components().map(|part| part.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/"),
            Err(_) => path.file_name().map_or_else(|| file.to_string(), |name| name.to_string_lossy().into_owned()),
        }
    };
    let files: Vec<String> = response_strings(&response, "files").map(relative).collect();
    let mut lines = vec![set(), ConsoleLine::Step(tr("Saving texture files").into())];

    // The USD asset and the shader parameters are no textures: they stay in the list of written files only
    for file in files.iter().filter(|file| !file.to_ascii_lowercase().ends_with(".usd") && !file.to_ascii_lowercase().ends_with(".json")) {
        let stem = file.rsplit_once('.').map_or(file.as_str(), |(stem, _)| stem);
        lines.push(set());
        lines.push(ConsoleLine::Step(trf("Saved texture {file}", &[("file", &stem)])));
    }

    // The export's warnings go to the console and the log, each once per export
    let warnings = response_strings(&response, "warnings");
    for warning in warnings {
        let Some(job) = app.ui.export.job.as_mut() else { break };
        if job.shown_warnings.iter().any(|seen| seen == warning) {
            continue;
        }

        job.shown_warnings.push(warning.to_string());
        app.session.log.warn("MapExporter", warning);
        lines.push(set());
        lines.push(ConsoleLine::Step(trf("Warning: {message}", &[("message", &warning)])));
    }

    lines.extend([set(), ConsoleLine::Step(tr("Finished writing this texture set").into())]);
    app.ui.export.console.extend(lines);
    if let Some(job) = app.ui.export.job.as_mut() {
        job.written.extend(files);
        job.material_udim_patterns.extend(response_strings(&response, "materialUdimPatterns").map(str::to_owned));
    }
}

fn response_strings<'a>(response: &'a serde_json::Value, field: &str) -> impl Iterator<Item = &'a str> {
    response.get(field).and_then(|items| items.as_array()).into_iter().flatten().filter_map(|item| item.as_str())
}
