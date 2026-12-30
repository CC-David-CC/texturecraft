//! The `file.exportTextures` / `export.plan` parameters the window's settings stand for, and the
//! plans of the texture sets ticked for export.

use serde_json::json;

use super::job::export_selection;
use crate::TextureCraftApp;
use crate::state::{ExportSetPlan, SIZE_OF_LARGEST_SET};

/// The largest texture set's resolution
pub(super) fn largest_set(app: &TextureCraftApp) -> u32 {
    app.session.doc.project.texture_sets.iter().map(|t| t.block_resolution()).max().unwrap_or(1024)
}

/// The `file.exportTextures` / `export.plan` parameters of the window's global settings
pub(crate) fn export_params(app: &TextureCraftApp) -> serde_json::Value {
    let settings = &app.ui.export;
    let mut params = json!({"preset": settings.preset, "padding": settings.padding, "dilation": settings.dilation});
    if !settings.format.is_empty() {
        params["format"] = json!(settings.format);
    }
    if !settings.format.is_empty() && settings.bit_depth > 0 {
        params["bitDepth"] = json!(settings.bit_depth);
        params["dithering"] = json!(settings.dithering);
    }
    match settings.size {
        0 => {}
        SIZE_OF_LARGEST_SET => params["size"] = json!(largest_set(app)),
        size => params["size"] = json!(size),
    }
    if !settings.normal_format.is_empty() {
        params["normalFormat"] = json!(settings.normal_format);
    }
    if !settings.color_space.is_empty() {
        params["colorSpace"] = json!(settings.color_space);
    }

    // The browser downloads the textures only
    #[cfg(not(target_arch = "wasm32"))]
    if settings.materialx {
        params["materialX"] = json!(true);
    }

    params
}

/// The parameters exporting texture set `ts`: the global settings with the set's overrides
pub(crate) fn set_params(app: &TextureCraftApp, set_index: usize) -> serde_json::Value {
    let mut params = export_params(app);
    params["ts"] = json!(set_index);
    let Some(overrides) = app.ui.export.sets.get(&set_index) else { return params };

    if let Some(preset) = &overrides.preset {
        params["preset"] = json!(preset);
    }

    // An empty override inherits the template's file type
    match &overrides.file_type {
        Some(file_type) if file_type.format.is_empty() => {
            if let Some(params) = params.as_object_mut() {
                for key in ["format", "bitDepth", "dithering"] {
                    params.remove(key);
                }
            }
        }
        Some(file_type) => {
            params["format"] = json!(file_type.format);
            params["bitDepth"] = json!(file_type.bit_depth);
            params["dithering"] = json!(file_type.dithering);
        }
        None => {}
    }
    if let Some(size) = overrides.size {
        params["size"] = json!(size);
    }
    if let Some((padding, dilation)) = &overrides.padding {
        params["padding"] = json!(padding);
        params["dilation"] = json!(dilation);
    }

    // Ignore stale indices when a template loses maps
    if !overrides.maps.is_empty() && params.get("preset").and_then(serde_json::Value::as_str) == Some(overrides.maps_template.as_str()) {
        let map_count = app.session.export_preset(&overrides.maps_template).map_or(0, |preset| preset.maps.len());
        params["maps"] = overrides
            .maps
            .iter()
            .filter(|(map_index, _)| **map_index < map_count)
            .map(|(map_index, map)| {
                let mut settings = json!({"map": map_index, "enabled": map.enabled});
                if let Some(file_type) = &map.file_type {
                    settings["format"] = json!(file_type.format);
                    settings["bitDepth"] = json!(file_type.bit_depth);
                    settings["dithering"] = json!(file_type.dithering);
                }
                if let Some(size) = map.size {
                    settings["size"] = json!(size);
                }
                settings
            })
            .collect();
    }
    params
}

/// The plans of the texture sets ticked for export, in set order
pub(super) fn selected_plans(app: &mut TextureCraftApp) -> Vec<ExportSetPlan> {
    export_selection(app)
        .into_iter()
        .filter_map(|index| {
            let params = set_params(app, index);
            plan_set(app, index, &params)
        })
        .collect()
}

/// The files texture set `index` would write with `params`; None for a set that no longer exists
pub(super) fn plan_set(app: &mut TextureCraftApp, index: usize, params: &serde_json::Value) -> Option<ExportSetPlan> {
    let set = app.session.doc.project.texture_sets.get(index)?;
    let name = set.name.clone();
    let files = texturecraft_engine::execute(&mut app.session, "export.plan", params).map_err(|error| error.to_string());

    Some(ExportSetPlan { index: Some(index), name, files })
}
