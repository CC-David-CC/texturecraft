//! # texturecraft-engine
//!
//! The TextureCraft session: a [`Session`] owns the document (project + copy-on-write pixels +
//! baked maps), the mesh with its BVH and per-texture-set caches (UV G-buffer, padding map,
//! composite), snapshot-based undo, the tool state and the active stroke. Every user-visible
//! action is a command in the [`commands`] registry, dispatched by id from the UI, the CLI,
//! the control channel and the MCP server alike.
#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod add_mask_cmds;
mod anchored_micro_edit;
pub mod autosave_cmds;
#[cfg(not(target_arch = "wasm32"))]
mod autosave_copy;
#[cfg(not(target_arch = "wasm32"))]
mod autosave_record;
pub mod bake;
pub mod bake_log_cmds;
pub mod bake_preview;
pub mod brush_device;
pub mod brush_preset_cmds;
pub mod brush_ranges;
pub mod camera_cmds;
pub mod color_selection_cmds;
pub mod commands;
pub mod composite_device;
mod copied_mask;
#[cfg(not(target_arch = "wasm32"))]
pub mod copy_claim;
pub mod decal_cmds;
pub mod depth_device;
pub mod distance_params;
pub mod effect_blending_cmds;
pub mod effect_clipboard;
mod effect_step;
pub mod file_cmds;
pub mod fill_alpha;
pub mod fill_hit_test;
pub mod fill_material_cmds;
pub mod fill_mode;
pub mod fill_reset_cmds;
pub mod filter_about;
pub mod filter_lib;
pub mod flatten_device;
mod flatten_plan;
pub mod folder_cmds;
mod frame_target;
mod generator_input;
pub mod generator_pick;
pub mod gpu_failure;
pub mod history_limit;
pub mod id_mask_view;
pub mod inspect;
pub mod instance_cmds;
mod lasso_fill_cmds;
pub mod layer_cmds;
pub mod layer_ops;
mod layer_pick;
pub mod layer_selection;
pub mod link_cmds;
pub mod log;
mod log_entry;
mod log_level;
mod mask_bitmap;
pub mod mask_clipboard;
pub mod mask_cmds;
pub mod mask_export;
mod mask_owner;
mod mask_preview_pixel;
pub mod material_lib;
mod material_overview;
pub use material_overview::{HistogramInput, HistogramRequest, MaterialOverview, OverviewSnapshot, PanelHistogram};
mod material_preview_pixel;
pub mod materials;
pub mod materialx_cmds;
mod mesh_map_sampler;
pub mod meshmap_cmds;
mod meshmap_file_name;
pub mod meshmap_import_cmds;
pub mod micro_params;
mod orb_camera;
pub mod orb_preview;
pub mod painting;
mod path_draft;
pub mod path_tool;
pub mod pbr_cmds;
mod polygon_fill;
mod polygon_fill_drag;
mod polygon_fill_mirror;
mod stencil_look;
mod stroke_replay;
mod stroke_view;
mod stroke_visibility;
// Mesh reimport reads files on native targets only
mod display_padding;
mod display_seam_geometry;
#[cfg(not(target_arch = "wasm32"))]
mod preserve;
pub mod preset_cmds;
pub mod preview;
mod procedural_params;
pub mod project_cmds;
pub mod quick_mask;
#[cfg(not(target_arch = "wasm32"))]
mod worker_admission;
// Reloading resource files reads paths on native targets only
#[cfg(not(target_arch = "wasm32"))]
mod reloaded_file;
// Remembered file comparisons exist on native targets only
#[cfg(not(target_arch = "wasm32"))]
mod resource_check;
pub mod resource_cmds;
pub mod resource_state;
pub mod resource_status;
pub mod resource_update_cmds;
pub mod session;
mod session_log;
#[cfg(not(target_arch = "wasm32"))]
pub mod session_marker;
pub mod set_cmds;
pub mod shader_parameters;
pub mod smart_masks;
mod solo;
mod stylized_lighting_params;
pub mod swatch_cmds;
mod symmetry_cut_lines;
pub mod template_cmds;
pub mod text_cmds;
pub mod thumbs;
mod tile_demand;
mod tile_transform_params;
mod tool_availability;
pub use tile_demand::TileDemand;
pub mod tool_cmds;
pub mod tool_settings;
mod uv_stroke_state;
mod uv_symmetry;
pub mod uv_tile_cmds;
pub mod view_cmds;
pub mod warp_cmds;
#[cfg(not(target_arch = "wasm32"))]
pub mod work_folder;

pub use bake::{BakeMesh, BakeMeshes, BakeTask, HighPolyLoad, StreamedBake, StreamedMap};
pub use bake_preview::{BakePreview, PreviewShow};
pub use commands::{CommandSpec, check_enabled, command_specs, execute, find};
pub use fill_hit_test::FillHitTest;
pub use fill_mode::FillMode;
pub use log::{LogEntry, LogLevel, SessionLog};
pub use path_tool::PathState;
pub use project_cmds::sample_session;
pub use resource_state::ResourceState;
pub use resource_status::ResourceStatus;
pub use session::{
    CloneFrom, CloneSource, Document, HISTORY_TEMPLATES, NORMAL_HEIGHT_MESH_LABEL, Session, SetCache, StackTarget, StencilLook, StencilState, Tool, ToolState,
    ViewMode, history_label, stroke_template,
};
pub use set_cmds::{ResizeOutput, ResizeTask};
pub use solo::Solo;
pub use tool_settings::ToolSettings;

pub use texturecraft_compose as compose;
pub use texturecraft_core as core;
pub use texturecraft_formats as formats;
pub use texturecraft_geom as geom;
pub use texturecraft_paint as paint;
pub use texturecraft_texel as texel;

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("unknown command `{0}`")]
    UnknownCommand(String),
    #[error("`{cmd}` is not available: {why}")]
    Disabled { cmd: String, why: String },
    #[error("`{cmd}`: {msg}")]
    BadParams { cmd: String, msg: String },
    #[error(transparent)]
    Core(#[from] texturecraft_core::CoreError),
    /// A geometry operation failed.
    #[error(transparent)]
    Geom(#[from] texturecraft_geom::GeomError),
    #[error("bake failed: bake cancelled")]
    BakeCancelled,
    #[error("{0}")]
    Other(String),
}

pub type Result<T> = std::result::Result<T, EngineError>;

/// Version string shown in About, `--version` and window titles.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
