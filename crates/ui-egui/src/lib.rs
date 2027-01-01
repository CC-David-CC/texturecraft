#![recursion_limit = "256"]

//! # texturecraft-ui-egui
//!
//! The TextureCraft desktop and web shell: a dense dark professional layout (menu bar,
//! tool-settings bar, tool shelf, asset shelf, 3D + 2D viewports, texture set list, layer stack,
//! properties, display/shader/history windows, bake mode). It is a thin layer: every action goes
//! through `texturecraft-engine` commands, so the CLI, control channel and MCP can do the same.
#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

#[cfg(not(target_arch = "wasm32"))]
pub mod agents;
mod alpha_choice;
mod alpha_sheet;
mod anchor_properties;
mod app_icons;
mod ask;
mod auto_rebake;
#[cfg(not(target_arch = "wasm32"))]
mod autosave_claim;
#[cfg(not(target_arch = "wasm32"))]
mod autosave_name;
#[cfg(not(target_arch = "wasm32"))]
mod autosave_notice;
#[cfg(not(target_arch = "wasm32"))]
mod autosave_recovery;
mod axis_gizmo;
#[cfg(not(target_arch = "wasm32"))]
mod background_load;
mod bake_job;
pub mod bake_mode;
mod bake_preset;
pub mod bake_presets;
mod bake_report;
mod bake_running;
mod bake_scene;
pub mod baking_log;
mod brush_pictures;
mod brush_sheet;
mod brush_stroke_preview;
mod channel_manager;
mod channel_pills;
mod color_bar;
mod color_management;
mod color_selection_editor;
mod compare_properties;
mod compare_settings;
pub mod control;
mod decal_drop;
mod display_settings;
pub mod dock;
pub mod docking;
mod edit_merge;
mod environment_picker;
mod export_panel;
pub mod export_templates;
mod export_window;
pub mod file_dialogs;
#[cfg(not(target_arch = "wasm32"))]
mod file_jobs;
mod file_list;
mod fill_material_panel;
mod fill_panel;
mod fill_pictures;
mod fill_symmetry_panel;
mod filter_properties;
mod filter_rows;
mod filter_slot;
mod filter_transform_rows;
mod folder_properties;
pub mod fonts;
mod frame_gizmo;
pub mod framework;
mod generator_input_card;
mod generator_input_slot;
mod generator_kind_rows;
mod generator_panel;
mod generator_params;
mod generator_point_pick;
mod generator_preview_window;
mod generator_section_rows;
mod generator_slot;
mod generator_wear_rows;
pub mod gpu;
pub mod gpu_incident;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod gpu_port_gate;
#[cfg(not(target_arch = "wasm32"))]
pub mod gpu_reset;
#[cfg(not(target_arch = "wasm32"))]
mod high_poly_job;
mod histogram_cache;
mod history_panel;
pub mod i18n;
pub mod id_color_pick;
#[cfg(not(target_arch = "wasm32"))]
mod import_resources;
mod inactive_set_hint;
mod instance_properties;
mod jobs;
pub mod keymap;
pub mod layer_pick_list;
mod layer_toolbar;
// PLAN: ly.A3 names `layers_panel::thumbs` (layers-w3) in place of `layer_panel.rs`; the sheet's module list omits the line.
mod layers_panel;
mod layout_dialog;
mod levels_display;
mod levels_properties;
mod levels_tab_choices;
mod list_action;
pub mod log_panel;
#[cfg(not(target_arch = "wasm32"))]
mod manual_save;
mod mask_fill_panel;
mod mask_paint_panel;
mod mask_preview_image;
mod mask_source_choice;
mod material_orb;
mod material_preview_image;
mod material_sheet;
pub mod menus;
mod mesh_export_options;
#[cfg(not(target_arch = "wasm32"))]
mod mode_layout;
mod move_hold;
pub mod move_on_model;
mod name_error;
mod named_layout;
pub mod named_layouts;
mod nav_button;
pub mod nav_buttons;
mod nav_view;
pub mod new_project_advanced;
mod notices;
mod orb_environment;
mod orb_material;
mod orb_shape;
/// The channel's OS identity (app id, window and app names) — see its module docs.
pub mod os_window;
mod paint_release;
mod paint_section;
pub mod parity;
mod pattern_panel;
mod pattern_target;
pub mod pbr_import;
mod picker_group;
mod picker_tab;
mod placement;
mod polygon_fill_panel;
mod preview_device;
mod preview_dots;
mod preview_image;
pub mod profile;
#[cfg(not(target_arch = "wasm32"))]
mod project_config;
pub mod project_form;
mod projection_gizmo;
mod projection_kind;
mod projection_preview;
mod projector_outline;
mod properties_panel;
pub mod properties_popup;
#[cfg(not(target_arch = "wasm32"))]
mod recovery_opening;
#[cfg(not(target_arch = "wasm32"))]
mod recovery_request;
mod reference;
pub mod render_mode;
mod resolution_band;
mod resource_panel;
mod resource_picker;
mod resource_picker_item;
#[cfg(not(target_arch = "wasm32"))]
mod resources_updater;
mod round_gizmo;
mod running_bake;
#[cfg(not(target_arch = "wasm32"))]
mod sample_project;
pub mod saved_search;
mod seed_field;
#[cfg(not(target_arch = "wasm32"))]
mod session_log_file;
pub mod settings_window;
mod shader_compile_notice;
pub mod shader_settings;
pub mod shelf;
pub mod shelf_custom_preview;
mod shelf_drop;
mod shelf_entry;
pub mod shelf_favorite;
mod shelf_folders;
mod shelf_library;
mod shelf_menu;
pub mod shelf_panes;
pub mod shelf_preview;
pub mod shelf_query;
mod shelf_tabs;
mod shelf_toolbar;
pub mod shelf_updates;
pub mod shelf_view;
#[cfg(not(target_arch = "wasm32"))]
mod smart_mask_menu;
mod soft_box;
mod source_choice;
mod source_slot;
pub mod state;
mod stencil_choice;
mod stencil_sheet;
mod surface_paint_point;
pub mod symmetry;
mod tabbed_page;
mod texture_set_list;
mod texture_set_settings;
pub mod theme;
mod thumbs;
mod tile_edits;
mod tile_picture;
pub mod titlebar;
mod tool_channel_pills;
mod tool_header;
mod tool_page;
pub mod toolbar;
pub mod ui_state_store;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod updates_ui;
mod user_activity;
pub mod uv_paint_point;
mod uv_tile_grid;
mod uv_view;
mod view_mode_picker;
pub mod viewport;
mod viewport_mesh_bounds;
mod warp_checker;
#[cfg(target_arch = "wasm32")]
pub mod web_assets;
pub mod web_files;
pub mod windows;
pub mod zoom_axis;

use std::sync::Arc;
use std::sync::atomic::Ordering;

use craft::host::queue::{JobQueue, Priority};
use craft::ui::contract::{Show as _, ShowContainer as _, Tracked};
use serde_json::Value;
use texturecraft_engine::Session;
use texturecraft_engine::bake::Progress;

use jobs::{AppJobs, Taken};

pub use bake_job::BakeJob;
#[cfg(not(target_arch = "wasm32"))]
pub use high_poly_job::HighPolyJob;
pub use running_bake::RunningBake;
pub use state::UiState;
pub use texturecraft_render::gpu_memory;

/// The app as the updater knows it: its releases, and the icon and color of its update prompt.
#[cfg(not(target_arch = "wasm32"))]
pub const UPDATE_APP: craft::update::App = craft::update::App {
    icon_png: Some(include_bytes!("../../../assets/app-icon/hicolor/128x128/apps/ai.storyteller.texturecraft.png")),
    accent: Some([0xc2, 0x67, 0x2b]),
    ..craft::update::App::new("texturecraft", "TextureCraft", "3D texture painting", "storytold/texturecraft")
};

/// A texture set resize running on the app's resize queue (`Session::resize_task`), keyed by its project.
pub struct ResizeJob {
    pub progress: Arc<Progress>,
    project: u64,
}

impl Drop for ResizeJob {
    fn drop(&mut self) {
        self.progress.cancel.store(true, Ordering::Relaxed);
    }
}

mod link_bake_input;
#[cfg(not(target_arch = "wasm32"))]
mod link_import;

/// A MaterialCraft material re-cooking on the app's link queue under [`LinkKey::Cook`] of its layer. Dropping it
/// leaves the job to the queue: whoever drops a cook also drops its key ([`jobs::drop_key`]), which cancels it.
pub struct LinkCook {
    pub layer: texturecraft_engine::core::LayerId,
    project: u64,
    mesh: u64,
    size: u32,
    baked_inputs: Vec<link_bake_input::LinkBakeInput>,
    /// The parameter values it cooks: a result whose values are no longer the layer's is redone.
    pub values: serde_json::Map<String, Value>,
}

/// A MaterialCraft import's result: the source package, its file extension and the cooked maps.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) type ImportedMaterial = (Arc<Vec<u8>>, &'static str, texturecraft_engine::link_cmds::CookedMaterial);

/// The key of a job on the app's link queue. At most one link job is live at a time (a start is refused while one
/// runs), so a cook and an import never wait on the queue together.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum LinkKey {
    /// A re-cook of the MaterialCraft layer.
    Cook(texturecraft_engine::core::LayerId),
    /// A MaterialCraft file imported as a new layer.
    #[cfg(not(target_arch = "wasm32"))]
    Import,
}

/// The result of a job on the app's link queue, one variant per [`LinkKey`] kind.
pub(crate) enum LinkResult {
    /// The re-cooked maps of a layer.
    Cook(texturecraft_engine::Result<texturecraft_engine::link_cmds::CookedMaterial>),
    /// An imported MaterialCraft file.
    #[cfg(not(target_arch = "wasm32"))]
    Import(texturecraft_engine::Result<ImportedMaterial>),
}

/// The engine's refusal to paint while a bake shows (translated where it is toasted).
pub const PAINTING_PAUSED: &str = i18n::n_("Painting is paused while a bake is shown. Cancel the bake or wait for it to finish.");

// PLAN: ch.A2 says `pub(crate) enum Banner`, but the desktop and web apps (other crates) set `app.banner`, so it is `pub`.
/// A notice across the top of the window until the user dismisses it. Each has a stable key, which automation
/// (`ui.banner`) names it by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Banner {
    /// The previous Nightly session did not end normally.
    NightlyUnclean,
    /// Nightly could not record its session health in the profile.
    NightlyHealth,
    /// The browser has no WebGPU, so wgpu fell back to WebGL2.
    WebGl,
}

impl Banner {
    /// The banner's text in the UI language.
    pub fn text(self) -> String {
        i18n::tr(match self {
            Banner::NightlyUnclean => i18n::n_("The previous TextureCraft Nightly session did not finish normally. No diagnostics have been sent."),
            Banner::NightlyHealth => {
                i18n::n_("TextureCraft Nightly could not record session health in its profile; abnormal-exit detection is unavailable.")
            }
            Banner::WebGl => i18n::n_(
                "WebGPU isn't available in this browser, so TextureCraft runs on WebGL2: Rendering mode path traces on the CPU (slower) and large texture sets show at reduced resolution. A current Chrome, Edge or Safari has WebGPU.",
            ),
        })
        .to_owned()
    }

    /// The banner's stable key, as `ui.banner` and `ui.inspect` name it.
    pub fn key(self) -> &'static str {
        match self {
            Banner::NightlyUnclean => "NightlyUnclean",
            Banner::NightlyHealth => "NightlyHealth",
            Banner::WebGl => "WebGl",
        }
    }
}

// PLAN: no contract row defines `StatusHold`; it sits beside its field (ch.A2), with the kinds of `debug.holdProgress` (chrome-05 H-4).
/// A status-bar progress that automation holds at a fraction (`debug.holdProgress`), shown ahead of the live
/// progress until it is cleared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StatusHold {
    /// The project save's progress.
    Save,
    /// A texture set resize's progress.
    Resize,
    /// The UV padding pass's progress.
    UvPadding,
    /// The layer composite's progress.
    Composite,
}

impl StatusHold {
    /// The hold `debug.holdProgress` names by `kind`.
    pub(crate) fn from_key(key: &str) -> Option<StatusHold> {
        match key {
            "save" => Some(StatusHold::Save),
            "resize" => Some(StatusHold::Resize),
            "uvPadding" => Some(StatusHold::UvPadding),
            "composite" => Some(StatusHold::Composite),
            _ => None,
        }
    }
}

/// Document requests owned by the account window hosting this editor.
#[derive(Debug, PartialEq)]
pub enum AccountProjectRequest {
    New(Box<state::NewProject>),
    Sample,
    Open,
    Save,
    SaveAs,
    Close,
}

type AccountProjectHost = Box<dyn Fn(AccountProjectRequest) -> Result<(), String>>;

/// The TextureCraft window's state: the engine session, the UI state saved between runs and what the window holds
/// between frames.
pub struct TextureCraftApp {
    paint_release: paint_release::PaintRelease,
    /// When the user last gave input, and the flag preview work checks before it starts (`user_activity`)
    activity_clock: user_activity::ActivityClock,
    activity: user_activity::AppActivity,
    pub session: Session,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) session_log_file: Option<session_log_file::SessionLogFile>,
    /// The folder File > Open Sample Project starts in, under the data folder
    #[cfg(not(target_arch = "wasm32"))]
    pub samples_folder: std::path::PathBuf,
    viewport_mesh_bounds: viewport_mesh_bounds::ViewportMeshBounds,
    /// A smooth move to a saved camera in progress.
    camera_glide: Option<CameraGlide>,
    pub ui: UiState,
    /// Where `ui` is saved between runs
    ui_store: ui_state_store::UiStateStore,
    pub gpu: Option<gpu::GpuLink>,
    /// The requests of the `--control` server (or the web page), answered by `control::poll`.
    pub control: Option<craft::automation::ControlChannel>,
    /// The `--control` server; dropping it stops accepting connections.
    #[cfg(not(target_arch = "wasm32"))]
    pub control_server: Option<craft::automation::server::Listening>,
    /// Whether the `--control` server was started with `--read-root`/`--write-root`: `command.run` refuses host paths.
    pub control_confined: bool,
    /// Agents in the open window through the ArtCraft Launcher's switch (set by the host).
    #[cfg(not(target_arch = "wasm32"))]
    pub agents: Option<agents::Agents>,
    /// The app's notices and toasts, through the framework's notice center.
    pub(crate) notices: notices::Notices,
    /// The app-scope commands the last pass fired, run by `menus::run_fired` in the same frame.
    pub(crate) fired: Vec<craft::ui::runtime::commands::Fired>,
    /// The app-scope command states handed to the runtime each frame (refreshed by `menus::sync`).
    pub(crate) command_states: Tracked<craft::ui::runtime::commands::CommandStates>,
    /// The menu bar's model (refreshed by `menus::sync`).
    pub(crate) menu_bar: Tracked<craft::menu::MenuBar>,
    /// A status-bar progress automation holds at a fraction (`debug.holdProgress`).
    pub(crate) status_hold: Option<(StatusHold, Option<f32>)>,
    /// The file picks waiting for an answer, each with what runs on it (`file_dialogs::run_file_dialog_answers`).
    pub(crate) asked_files: Vec<file_dialogs::Asked>,
    /// The background job queues on the host's job service, and the wake a finished job calls.
    pub(crate) jobs: AppJobs,
    /// The texture set bakes, one set at a time, keyed by set index (`pub`: integration tests submit to it).
    pub bake_jobs: JobQueue<usize, texturecraft_engine::Result<texturecraft_engine::StreamedBake>>,
    /// High poly files loading for the bake, keyed by project.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) high_poly_jobs: JobQueue<u64, texturecraft_engine::Result<texturecraft_engine::HighPolyLoad>>,
    /// Texture set resizes, keyed by project.
    pub(crate) resize_jobs: JobQueue<u64, texturecraft_engine::Result<texturecraft_engine::ResizeOutput>>,
    /// Manual saves, keyed by project.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) save_jobs: JobQueue<u64, texturecraft_engine::Result<texturecraft_engine::file_cmds::SaveOutput>>,
    /// MaterialCraft cooks and imports; at most one is live.
    pub(crate) link_jobs: JobQueue<LinkKey, LinkResult>,
    /// Texture sets the GPU could not hold, and the text of the one sticky toast naming them.
    pub(crate) gpu_memory: (Vec<String>, Option<String>),
    /// The viewport's notice while composite pipelines compile (`ui.inspect`'s `shaderCompile`)
    pub(crate) shader_compile: Option<shader_compile_notice::ShaderCompileNotice>,
    /// Whether Baking's bar and the lines above it span both views this pass: the 3D view of the split is too narrow for them
    pub(crate) bake_spans_views: bool,
    pub bake: Option<BakeJob>,
    /// What the bake running now has done so far, for the summary when it ends
    pub bake_report: bake_report::BakeReport,
    /// When the out-of-date auto-rebake maps are rebaked
    auto_rebake: auto_rebake::AutoRebake,
    pub resize: Option<ResizeJob>,
    /// High poly files being loaded for the bake
    #[cfg(not(target_arch = "wasm32"))]
    pub high_poly_job: Option<HighPolyJob>,
    pub link_cooks: Vec<LinkCook>,
    #[cfg(not(target_arch = "wasm32"))]
    link_imports: Vec<link_import::LinkImport>,
    /// The pictures of the shelf, the stencil and the ID maps.
    pub(crate) thumbs: thumbs::Thumbs,
    /// The project the generator window and the point pick belong to: another project clears them.
    last_project: Option<u64>,
    /// The Levels and Compare histograms.
    pub(crate) histograms: histogram_cache::Histograms,
    /// The Levels editors' chosen histogram views, by effect.
    levels_tabs: levels_tab_choices::LevelsTabChoices,
    /// The Layers panel's thumbnails.
    pub(crate) layer_thumbs: craft::ui::primitives::textures::Thumbnails<craft::layers::ui::thumbs::LayerThumb<layers_panel::LayerKey>>,
    /// The Layers panel's view state (its model, reveal and rename).
    pub(crate) layers_view: layers_panel::LayersView,
    /// The Output templates map previews.
    pub(crate) export_previews: export_templates::MapPreviews,
    /// The Mesh Map Bakers rows' thumbnails
    pub(crate) bake_map_thumbnails: bake_mode::MapThumbnails,
    /// The map preview: the selected map on the model while Mesh Map Settings shows it
    pub(crate) live_preview: bake_mode::LivePreview,
    /// Last frame's viewport rect (logical points), for scripted input.
    pub viewport_rect: egui::Rect,
    /// Project and texture-set index from the last completed UI pass.
    hovered_texture_set: Option<(u64, usize)>,
    /// The set under the pointer in this pass, independent of dock drawing order.
    next_hovered_texture_set: Option<(u64, usize)>,
    pub fps: f32,
    /// User smart materials found in the library folder (refreshed on demand).
    pub library: Option<Vec<std::path::PathBuf>>,
    /// Rendering mode's path tracer.
    pub render: render_mode::RenderView,
    /// Smoothed CPU time spent building the UI per frame (ms).
    pub ui_ms: f32,
    /// Frame timing and the scripted paint test (`debug.*` control methods).
    pub profiler: profile::Profiler,
    /// Where the last 3D stroke ended on the model, scoped to its mesh and texture set, for Shift+click straight lines.
    pub last_paint_point: Option<uv_paint_point::SurfacePaintPoint>,
    /// The last finished 2D stroke's endpoint, scoped to its mesh and texture set for Shift+click lines
    pub last_paint_uv: Option<uv_paint_point::UvPaintPoint>,
    /// The fill whose Move on model pad is held down: dragging slides its projection, Shift or the right button turns it, the wheel scales it
    pub moving_on_model: Option<move_hold::MoveHold>,
    /// The Properties popup a right click in a view opens.
    pub properties_popup: properties_popup::PropertiesPopup,
    /// A view press answered or ended a waiting pick: the Properties popup stays open until that press's button is up.
    pub(crate) pick_press_held: bool,
    /// The generator whose point the next click on the model places.
    pub(crate) generator_point_pick: Option<generator_point_pick::GeneratorPointPick>,
    /// The layers under an R + click in the 3D view to pick one from
    pub layer_pick_list: Option<layer_pick_list::LayerPickList>,
    /// The color selection the next click in the 3D or 2D view picks an ID color for
    pub picking_id_color: Option<id_color_pick::IdColorPick>,
    /// Whether the next click on the model places the symmetry planes (Pick point in the symmetry settings)
    pub picking_symmetry_plane: bool,
    /// Whether the symmetry settings popover is open.
    pub symmetry_settings_open: bool,
    /// Whether the next click in the 3D view sets the camera's focus distance.
    pub(crate) picking_focus_distance: bool,
    /// The held gesture of the views' tool, the brush resize and the symmetry handles.
    // PLAN: assumed vp.A1's `ViewportToolState` is reachable as `crate::viewport::ViewportToolState` (viewport-w7).
    pub(crate) viewport_tool: viewport::ViewportToolState,
    /// A material or smart material dragged from the shelf over the 3D view, placed as a decal on release.
    pub(crate) decal_drop: Option<decal_drop::DecalDrop>,
    /// The space the 3D canvas was last shown in (written by the 3D view each pass, beside `viewport_rect`).
    pub(crate) scene_space: Option<craft::ui::canvas::CanvasSpace>,
    /// The 3D view canvas's id, for the gizmo host's press checks (L-146 #48).
    pub(crate) scene_canvas: Option<egui::Id>,
    /// The 2D view canvas's id: with `scene_canvas`, the views a mouse button bound to a command acts on.
    pub(crate) uv_canvas: Option<egui::Id>,
    /// The one eyedropper pick: on the model, or outside the app on the screen.
    pub screen_pick: craft::color_ui::ui::ScreenPick,
    /// The space every colour picker's channel rows show and edit in.
    pub(crate) picker_space: craft::color_ui::ui::ShownSpace,
    /// The colour model every colour picker shows.
    pub(crate) picker_model: Option<&'static str>,
    /// The wgpu state (screenshots read the renderer's targets).
    pub render_state: Option<eframe::egui_wgpu::RenderState>,
    /// The UI fonts installed for the UI language, with the fallbacks it needs.
    pub fonts: fonts::InstalledFonts,
    /// A notice across the top of the window until dismissed.
    pub banner: Option<Banner>,
    /// The tool shelf's slots and the tool each slot showed last.
    pub(crate) shelf_rail: toolbar::ShelfRail,
    /// Who draws the window's title bar (decided at startup, before the window opens).
    pub title_bar: titlebar::TitleBar,
    /// The dock area's workspace and panel specs between passes.
    pub(crate) docks: docking::LiveDock,
    /// The framework dialogs (the update dialogs), run once per pass after TextureCraft's own UI.
    pub framework_dialogs: craft::ui::dialog::DialogHost,
    /// The native file panels behind the framework host's file service (Browse on the AI Agents page),
    /// shown once per pass.
    #[cfg(not(target_arch = "wasm32"))]
    framework_files: craft::dialogs::service::FilePanels,
    /// Who TextureCraft is to the framework's dialogs.
    pub(crate) framework_host: std::sync::Arc<craft::host::Host>,
    last_time: f64,
    /// When the next autosave is due (seconds of app time; desktop only).
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    next_autosave: f64,
    /// The unsaved project (its id) and the stable filename of its autosave copy.
    #[cfg(not(target_arch = "wasm32"))]
    unsaved_autosave_file: Option<(u64, String)>,
    #[cfg(not(target_arch = "wasm32"))]
    autosave_notice: autosave_notice::AutosaveNotice,
    /// Only interactive desktop startup enables recovery
    #[cfg(not(target_arch = "wasm32"))]
    session_recovery_enabled: bool,
    /// A copy opened by the launcher before recovery scans the interrupted runs
    #[cfg(not(target_arch = "wasm32"))]
    startup_autosave: Option<std::path::PathBuf>,
    /// This run's marker in the autosave folder
    #[cfg(not(target_arch = "wasm32"))]
    session_marker: Option<texturecraft_engine::session_marker::SessionMarker>,
    /// Keeps other running apps off the copy name this one writes a saved project's autosave to
    #[cfg(not(target_arch = "wasm32"))]
    autosave_claim: Option<autosave_claim::AutosaveClaim>,
    /// What interrupted runs left to recover
    #[cfg(not(target_arch = "wasm32"))]
    autosave_recovery: Option<autosave_recovery::AutosaveRecovery>,
    /// Raised by the viewport device's lost callback when the driver reset the GPU (`gpu_reset`)
    #[cfg(not(target_arch = "wasm32"))]
    device_lost: Arc<std::sync::atomic::AtomicBool>,
    /// What to tell the user and reopen after a driver reset, for the host to act on
    #[cfg(not(target_arch = "wasm32"))]
    gpu_reset: Option<gpu_reset::GpuReset>,
    /// The outdated resources the last "changed on disk" notice named, so an unchanged set is not announced again
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) resources_notified: std::collections::BTreeSet<String>,
    /// The project the Resources Updater last checked on opening (see `resources_updater::follow_project`)
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) resources_project: Option<u64>,
    /// The update check and prompt (desktop only).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) updates_rt: updates_ui::Runtime,
    /// Project whose unsaved-changes dialog can still answer.
    prompt_project_id: u64,
    /// A project whose accepted Quit will return as a close event on the next frame.
    confirmed_quit_project: Option<u64>,
    /// A manual save running on the desktop archive writer.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) save_job: Option<manual_save::SaveJob>,
    /// A project being opened or created on a worker; the open project stays as it is until it is ready.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) load_job: Option<background_load::LoadJob>,
    /// Completion signal for a canceled worker, independent of the dropped result channel.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) stopping_load: Option<std::sync::mpsc::Receiver<()>>,
    /// The unsaved-changes dialog's Save is waiting for a path or a save result.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) saving_for_prompt: bool,
    /// A close the finished save left waiting for an open stroke, with the id of the project it
    /// belongs to; decided once the stroke ends, dropped when another project replaced that one.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) quit_after_stroke: Option<u64>,
    /// The requested save completed; the prompt goes on at its next frame.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) prompt_saved: bool,
    /// The resolved keymap and its key dispatcher.
    pub(crate) bindings: keymap::Bindings,
    account_project_host: Option<AccountProjectHost>,
    #[cfg(any(target_os = "macos", test))]
    native_menu: Option<craft::menu::NativeMenu>,
    /// The shortcuts Settings > Shortcuts edits, resolved to show shared shortcuts.
    pub(crate) settings_bindings: keymap::Bindings,
}

/// The UI state to start with: the saved one, whose tool settings go to `session`, else the defaults in the OS language
pub(crate) fn start_ui(saved: Option<UiState>, session: &mut Session) -> UiState {
    match saved {
        Some(ui) => {
            ui.tool_settings.apply(&mut session.tool);
            ui
        }
        // The default language follows the operating system
        None => UiState::default(),
    }
}

impl TextureCraftApp {
    /// The app around `session`, with the saved UI state (or defaults in the OS language) and the GPU viewport.
    pub fn new(cc: &eframe::CreationContext<'_>, session: Session) -> TextureCraftApp {
        Self::new_with_project_host(cc, session, None)
    }

    /// An account window owns its files and its UI state. The standalone browser storage is shared
    /// by every person using that browser profile.
    pub fn new_for_account(
        cc: &eframe::CreationContext<'_>,
        session: Session,
        host: impl Fn(AccountProjectRequest) -> Result<(), String> + 'static,
    ) -> TextureCraftApp {
        Self::new_with_project_host(cc, session, Some(Box::new(host)))
    }

    fn new_with_project_host(cc: &eframe::CreationContext<'_>, mut session: Session, account_project_host: Option<AccountProjectHost>) -> TextureCraftApp {
        let installed_fonts = fonts::install_fonts(&cc.egui_ctx, i18n::current().code);
        // The rail's Export, Log and History icons draw from the app's own set, registered before the first pass
        craft::ui::primitives::register_app_icons(&app_icons::ICONS);

        // The framework's file picks (Browse on the AI Agents page) go to native panels shown by `ui`
        #[cfg(not(target_arch = "wasm32"))]
        let (framework_files_service, framework_files) = {
            let ctx = cc.egui_ctx.clone();
            craft::dialogs::service::FileService::new(craft::dialogs::Wake::new(move || ctx.request_repaint()))
        };
        // With no window (tests, install_headless) a pick waits for its scripted answer instead of a native panel (L-156a)
        #[cfg(not(target_arch = "wasm32"))]
        let framework_files = framework_files.held(framework::windowing(&cc.egui_ctx) == framework::Windowing::None);

        // Bakes cast their rays on a GPU device of their own (created on the first bake)
        #[cfg(not(target_arch = "wasm32"))]
        texturecraft_engine::bake::install_gpu_tracer(Arc::new(texturecraft_render::gpu_bake::GpuBaker::new()));
        // PLAN: assumed `framework::host()` takes the files service on the desktop as at the base (`with_files`); chrome-w16 settles it
        #[cfg(not(target_arch = "wasm32"))]
        let framework_host = std::sync::Arc::new(framework::host().with_files(std::sync::Arc::new(framework_files_service)));
        #[cfg(target_arch = "wasm32")]
        let framework_host = framework::host();

        // The queues run on the host's jobs; a finished job asks the window for a frame
        let wake_ctx = cc.egui_ctx.clone();
        let jobs = AppJobs::new(framework_host.jobs_shared().clone(), craft::host::Wake::new(move || wake_ctx.request_repaint()));
        let bake_jobs = jobs.queue("texturecraft-bake");
        #[cfg(not(target_arch = "wasm32"))]
        let high_poly_jobs = jobs.queue("texturecraft-high-poly");
        let resize_jobs = jobs.queue("texturecraft-resize");
        #[cfg(not(target_arch = "wasm32"))]
        let save_jobs = jobs.queue("texturecraft-save");
        let link_jobs = jobs.queue("texturecraft-link");
        let live_preview = bake_mode::LivePreview::new(&jobs);

        let activity = user_activity::AppActivity::default();
        let device_lost = Arc::<std::sync::atomic::AtomicBool>::default();
        // PLAN: assumed `gpu::init(rs, ctx, &jobs, activity) -> Result<GpuLink, String>` (bk.A4 with main's activity argument)
        let (gpu, gpu_error) =
            match cc.wgpu_render_state.as_ref().map(|rs| gpu::init(rs, &cc.egui_ctx, &jobs, activity.share(), device_lost.clone())).transpose() {
                Ok(gpu) => (gpu, None),
                Err(error) => {
                    session.log.error("GPU", error.clone());
                    (None, Some(error))
                }
            };

        // The first run speaks the OS (or browser) language
        let hosted = account_project_host.is_some();
        let file = if hosted { None } else { ui_state_store::FILE.get().cloned() };
        let mut ui_store = ui_state_store::UiStateStore::new(file);
        let storage = if hosted { None } else { cc.storage };
        let mut ui = start_ui(ui_store.load(storage), &mut session);
        ui.trim_recent();

        // No window opens by itself with no project (a saved layout may have left Export open)
        if !session.project_open {
            ui.windows.export = false;
        }

        let next_autosave = autosave_period_seconds(ui.prefs.autosave_minutes);
        ui.prefs.apply_resource_limits();

        let project_id = session.project_id;
        let mut app = TextureCraftApp {
            paint_release: Default::default(),
            activity_clock: Default::default(),
            thumbs: thumbs::Thumbs::new(&cc.egui_ctx, activity.share()),
            activity,
            camera_glide: None,
            session,
            #[cfg(not(target_arch = "wasm32"))]
            session_log_file: None,
            #[cfg(not(target_arch = "wasm32"))]
            samples_folder: std::path::PathBuf::new(),
            viewport_mesh_bounds: viewport_mesh_bounds::ViewportMeshBounds::default(),
            ui,
            ui_store,
            gpu,
            control: None,
            #[cfg(not(target_arch = "wasm32"))]
            control_server: None,
            control_confined: false,
            #[cfg(not(target_arch = "wasm32"))]
            agents: None,
            notices: notices::Notices::new(),
            fired: Vec::new(),
            // PLAN: assumed `Default` for `Tracked<CommandStates>` and `Tracked<MenuBar>`; `menus::sync` fills them before the first pass
            command_states: Tracked::default(),
            menu_bar: Tracked::default(),
            status_hold: None,
            asked_files: Vec::new(),
            jobs,
            bake_jobs,
            #[cfg(not(target_arch = "wasm32"))]
            high_poly_jobs,
            resize_jobs,
            #[cfg(not(target_arch = "wasm32"))]
            save_jobs,
            link_jobs,
            gpu_memory: (Vec::new(), None),
            shader_compile: None,
            bake_spans_views: false,
            bake: None,
            bake_report: Default::default(),
            auto_rebake: Default::default(),
            resize: None,
            #[cfg(not(target_arch = "wasm32"))]
            high_poly_job: None,
            link_cooks: Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            link_imports: Vec::new(),
            last_project: None,
            histograms: Default::default(),
            levels_tabs: Default::default(),
            layer_thumbs: layers_panel::thumbs::thumbnails(&cc.egui_ctx, texturecraft_engine::compose::cache_budget::LedgerShare::default()),
            layers_view: layers_panel::LayersView::default(),
            export_previews: Default::default(),
            bake_map_thumbnails: bake_mode::MapThumbnails::new(&cc.egui_ctx),
            live_preview,
            viewport_rect: egui::Rect::NOTHING,
            hovered_texture_set: None,
            next_hovered_texture_set: None,
            fps: 0.0,
            ui_ms: 0.0,
            profiler: profile::Profiler::default(),
            library: None,
            render: render_mode::RenderView::default(),
            last_paint_point: None,
            last_paint_uv: None,
            moving_on_model: None,
            properties_popup: properties_popup::PropertiesPopup { open: false, at: egui::Pos2::ZERO, bounds: egui::Rect::NOTHING },
            pick_press_held: false,
            generator_point_pick: None,
            layer_pick_list: None,
            picking_id_color: None,
            picking_symmetry_plane: false,
            symmetry_settings_open: false,
            picking_focus_distance: false,
            viewport_tool: Default::default(),
            decal_drop: None,
            scene_space: None,
            scene_canvas: None,
            uv_canvas: None,
            screen_pick: craft::color_ui::ui::ScreenPick::new(),
            picker_space: Default::default(),
            picker_model: None,
            render_state: cc.wgpu_render_state.clone(),
            fonts: installed_fonts,
            banner: None,
            // PLAN: assumed `ShelfRail: Default` (chrome-w9)
            shelf_rail: Default::default(),
            title_bar: titlebar::TitleBar::default(),
            docks: docking::LiveDock::default(),
            framework_dialogs: craft::ui::dialog::DialogHost::new(),
            #[cfg(not(target_arch = "wasm32"))]
            framework_files,
            framework_host,
            last_time: 0.0,
            next_autosave,
            #[cfg(not(target_arch = "wasm32"))]
            unsaved_autosave_file: None,
            #[cfg(not(target_arch = "wasm32"))]
            autosave_notice: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            session_recovery_enabled: false,
            #[cfg(not(target_arch = "wasm32"))]
            startup_autosave: None,
            #[cfg(not(target_arch = "wasm32"))]
            session_marker: None,
            #[cfg(not(target_arch = "wasm32"))]
            autosave_claim: None,
            #[cfg(not(target_arch = "wasm32"))]
            autosave_recovery: None,
            #[cfg(not(target_arch = "wasm32"))]
            device_lost,
            #[cfg(not(target_arch = "wasm32"))]
            gpu_reset: None,
            #[cfg(not(target_arch = "wasm32"))]
            resources_notified: std::collections::BTreeSet::new(),
            #[cfg(not(target_arch = "wasm32"))]
            resources_project: None,
            #[cfg(not(target_arch = "wasm32"))]
            updates_rt: updates_ui::Runtime::default(),
            prompt_project_id: project_id,
            confirmed_quit_project: None,
            #[cfg(not(target_arch = "wasm32"))]
            save_job: None,
            #[cfg(not(target_arch = "wasm32"))]
            load_job: None,
            #[cfg(not(target_arch = "wasm32"))]
            stopping_load: None,
            #[cfg(not(target_arch = "wasm32"))]
            saving_for_prompt: false,
            #[cfg(not(target_arch = "wasm32"))]
            quit_after_stroke: None,
            #[cfg(not(target_arch = "wasm32"))]
            prompt_saved: false,
            bindings: keymap::Bindings::default(),
            account_project_host,
            #[cfg(any(target_os = "macos", test))]
            native_menu: None,
            settings_bindings: keymap::Bindings::default(),
        };

        if let Some(error) = gpu_error {
            app.toast_sticky(error);
        }

        i18n::set_language(&app.ui.prefs.language);
        #[cfg(any(target_os = "macos", test))]
        if cfg!(target_os = "macos") && cc.winit_window().is_some() {
            menus::native::install(&mut app, &cc.egui_ctx);
        }
        app.report_ui_storage_warning();
        export_templates::load_library(&mut app, storage);

        #[cfg(not(target_arch = "wasm32"))]
        {
            // The first window fixes the data folder until restart
            let _ = DATA_FOLDER.set(data_folder(&app.ui.prefs.data_folder));
            app.samples_folder = user_dir(sample_project::SAMPLES_FOLDER);
            app.session.autosave_dir = Some(user_dir(autosave_name::AUTOSAVE_DIR));

            if cc.winit_window().is_some() {
                match session_log_file::SessionLogFile::start(&crate::data_dir().join("logs")) {
                    Ok(file) => app.session_log_file = Some(file),
                    Err(error) => app.toast(format!("{}: {error}", i18n::tr("Could not create the session log")), true),
                }
            }

            // The desktop launcher can supply an already-open autosave copy
            app.startup_autosave = app.detach_autosave_copy();

            // An export folder still at the default follows the data folder
            if app.ui.export.dir == data_folder("").join("export").display().to_string() {
                app.ui.export.dir = user_dir("export").display().to_string();
            }

            let skipped = app.session.load_templates(user_dir("templates"));
            app.session
                .log
                .warnings(texturecraft_engine::log::LIBRARY_SOURCE, skipped.into_iter().map(|warning| format!("Project template skipped: {warning}")));

            // Load presets before control commands can access the session
            for warning in app.session.load_brush_presets(user_dir("brushes")) {
                app.toast(warning, true);
            }
        }

        app
    }

    pub(crate) fn account_project(&self) -> bool {
        self.account_project_host.is_some()
    }

    pub(crate) fn ask_account_project(&mut self, request: AccountProjectRequest) -> bool {
        let Some(host) = &self.account_project_host else { return false };
        if let Err(error) = host(request) {
            self.toast(error, true);
        }
        true
    }

    /// Discard work and previews owned by the previous project, even if the camera poses match.
    fn project_replaced(&mut self) {
        // A glide still running would carry the old project's camera into the new one
        self.camera_glide = None;
        pbr_import::discard(self);
        self.discard_resize();
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.link_imports.clear();
            jobs::drop_key(&self.link_jobs, &LinkKey::Import);
        }
        for cook in self.link_cooks.drain(..) {
            jobs::drop_key(&self.link_jobs, &LinkKey::Cook(cook.layer));
        }
        self.layers_view = Default::default();
    }

    /// A project is opening or being created on a worker (desktop only): the window waits, and only the status bar's
    /// Cancel stays live.
    pub(crate) fn project_loading(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        let loading = self.loading();
        #[cfg(target_arch = "wasm32")]
        let loading = false;
        loading
    }

    /// Run an engine command, reporting errors as toasts. Returns the result on success.
    pub fn run(&mut self, id: &str, params: Value) -> Option<Value> {
        if self.account_project()
            && matches!(id, "file.new" | "file.open" | "file.save" | "file.saveAs" | "file.saveCopy" | "file.close" | "project.new" | "project.sample")
        {
            self.toast("Use the TextureCraft File menu for account projects.", true);
            return None;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.loading() {
            self.toast(i18n::tr("A project is loading"), true);
            return None;
        }

        self.ui.prefs.apply_resource_limits();
        #[cfg(not(target_arch = "wasm32"))]
        if id == "material.load"
            && self.session.project_open
            && let Some(path) = params.get("path").and_then(Value::as_str)
            && texturecraft_engine::link_cmds::is_link_file(std::path::Path::new(path))
        {
            return self.start_link_import(path, &params);
        }

        // Going to a saved camera or a fixed view glides there; the control channel and CLI jump straight away
        let glides = ["camera.select", "camera.bookmark", "camera.view", "camera.next", "camera.previous", "camera.snapRotate"]
            .iter()
            .any(|prefix| id.starts_with(prefix));
        let before = self.session.camera;
        let glide_from = glides.then_some(before);
        let relative_camera_command = matches!(id, "camera.next" | "camera.previous") || id.starts_with("camera.snapRotate");
        let pending_camera = self.camera_glide.as_ref().filter(|_| relative_camera_command).map(|glide| glide.to);
        if let Some(destination) = pending_camera {
            self.session.camera = destination;
        }

        match texturecraft_engine::execute(&mut self.session, id, &params) {
            Ok(value) => {
                if matches!(id, "brush.preset.store" | "brush.preset.rename" | "brush.preset.delete") {
                    self.thumbs.refresh_saved_files();
                }

                if matches!(id, "file.open" | "file.new" | "file.close" | "project.new" | "project.sample") {
                    self.project_replaced();
                }

                // Schedule the reset only when Painting or Baking draws a 2D view
                if id == "viewport.frame" && self.ui.layout != state::ViewLayout::Only3D && self.ui.mode != state::Mode::Rendering {
                    // PLAN: assumed `SavedUvView::frame_request: bool` (vp.A9, viewport-w10)
                    self.ui.uv_view.frame_request = true;
                }

                // The empty state has no baking or rendering to show
                if id == "file.close" {
                    self.ui.mode = state::Mode::Painting;
                    self.ui.windows.export = false;
                }

                match glide_from {
                    Some(from) if from != self.session.camera => {
                        self.camera_glide = Some(CameraGlide { from, to: self.session.camera, start: self.last_time });
                        self.session.camera = from;
                    }

                    // Already at the destination: drop a glide an earlier command in the same frame started
                    Some(_) => self.camera_glide = None,
                    None => self.settle_camera_glide(id, before),
                }

                #[cfg(not(target_arch = "wasm32"))]
                let value = self.recover_file_open(id, value);

                #[cfg(not(target_arch = "wasm32"))]
                self.release_changed_autosave_claim();

                Some(value)
            }
            Err(error) => {
                if pending_camera.is_some() {
                    self.session.camera = before;
                }

                self.toast(error.to_string(), true);
                None
            }
        }
    }

    /// After command `id` ran without starting a glide (the camera was `before`): a projection switch
    /// or a field of view edit (Display Settings) carries over into a running glide, which would
    /// otherwise put back the projection or field of view it recorded; any other command that moved
    /// the camera, or named where it should be, ends the glide, which would put the camera back or
    /// carry it on to the glide's old destination.
    pub(crate) fn settle_camera_glide(&mut self, id: &str, before: texturecraft_engine::geom::OrbitCamera) {
        let camera = self.session.camera;
        let fov_only = camera.fov != before.fov && texturecraft_engine::geom::OrbitCamera { fov: camera.fov, ..before } == camera;
        if matches!(id, "camera.perspective" | "camera.orthographic") {
            if let Some(glide) = &mut self.camera_glide {
                glide.from.ortho = camera.ortho;
                glide.to.ortho = camera.ortho;
            }
        } else if fov_only && !sets_camera(id) {
            if let Some(glide) = &mut self.camera_glide {
                glide.from.fov = camera.fov;
                glide.to.fov = camera.fov;
            }
        } else if self.session.camera != before || sets_camera(id) {
            self.camera_glide = None;
        }
    }

    fn report_ui_storage_warning(&mut self) {
        if let Some(warning) = self.ui_store.take_warning() {
            self.session.log.warn("UI", warning.clone());
            self.toast_sticky(warning);
        }
    }

    /// Whether a generator's point waits for the next click on the model.
    pub fn generator_point_pick_armed(&self) -> bool {
        self.generator_point_pick.is_some()
    }

    /// The texture sets a bake covers: the one filter the Bake button, `ui.bake.start` and the warnings share.
    pub fn bakeable_sets(&self) -> Vec<usize> {
        bake_mode::bake_checks::baked_sets(&self.session).collect()
    }

    /// Bake texture sets in the background, one after another; invalid set indices show an error without starting anything
    pub fn start_bake(&mut self, sets: Vec<usize>) {
        self.start_bake_of(sets, None);
    }

    /// Bake `sets`: only map `only` when given, else each set's checked maps
    pub fn start_bake_of(&mut self, sets: Vec<usize>, only: Option<texturecraft_engine::core::BakedMap>) {
        if bake_running::exit_pending(self) {
            self.toast(i18n::tr(bake_running::EXIT_PENDING), true);
            return;
        }

        if self.bake.is_some() || sets.is_empty() {
            return;
        }

        let orders = match self.session.bake_preview_orders(&sets, only) {
            Ok(orders) => orders,
            Err(error) => {
                self.toast(error.to_string(), true);
                return;
            }
        };

        // Restore the previous view before the real bake takes it over
        self.live_preview.release(&mut self.session);
        id_color_pick::IdColorPick::end(self);
        self.session.bake_preview_begin_with(orders, !self.ui.prefs.live_preview_baking);

        let total = sets.len();
        match only {
            Some(map) => self.session.begin_map_bake_log(&sets, &[map]),
            None => self.session.begin_bake_log(&sets),
        }
        self.bake_report = bake_report::BakeReport::started(self.last_time);
        self.bake = Some(BakeJob { queue: sets, current: None, total, mesh_id: self.session.mesh_id, only, rebake: None });
    }

    /// Re-cook MaterialCraft material layer `layer` in the background. While one cook of the layer
    /// runs no other starts: when it ends with stale values, it is redone with the current ones.
    pub fn cook_link(&mut self, layer: texturecraft_engine::core::LayerId) {
        if self.link_cooks.iter().any(|c| c.layer == layer) {
            return;
        }

        #[cfg(not(target_arch = "wasm32"))]
        if !self.link_imports.is_empty() || !self.link_cooks.is_empty() {
            self.toast("Another MaterialCraft cook is still running", true);
            return;
        }

        self.ui.prefs.apply_resource_limits();
        match self.session.link_job(layer, &serde_json::Map::new()) {
            Ok(job) => {
                let baked = self.session.doc.project.locate(layer).and_then(|(set, _, _)| self.session.baked(set));
                let baked_inputs = job
                    .input_identifiers
                    .iter()
                    .filter_map(|identifier| texturecraft_engine::core::BakedMap::parse(identifier))
                    .map(|map| link_bake_input::LinkBakeInput::capture(map, baked))
                    .collect();
                let values = job.values.clone();
                let size = job.size;
                self.link_jobs.submit(LinkKey::Cook(layer), Priority::VISIBLE, move |cancel| LinkResult::Cook(job.run(cancel.flag())));
                self.link_cooks.push(LinkCook { layer, project: self.session.project_id, mesh: self.session.mesh_id, size, baked_inputs, values });
            }
            Err(e) => self.toast(e.to_string(), true),
        }
    }

    fn poll_link_cooks(&mut self, ctx: &egui::Context) {
        if self.link_cooks.is_empty() {
            return;
        }

        ctx.request_repaint_after(std::time::Duration::from_millis(50));
        if self.session.stroke_active() {
            return;
        }

        let mut gone = Vec::new();
        self.link_cooks.retain(|cook| {
            let keep = cook.project == self.session.project_id && cook.mesh == self.session.mesh_id && self.session.doc.project.locate(cook.layer).is_some();
            if !keep {
                gone.push(cook.layer);
            }
            keep
        });
        for layer in gone {
            jobs::drop_key(&self.link_jobs, &LinkKey::Cook(layer));
        }

        let mut done = Vec::new();
        for c in std::mem::take(&mut self.link_cooks) {
            match jobs::take(&self.link_jobs, &LinkKey::Cook(c.layer)) {
                Taken::Running => self.link_cooks.push(c),
                Taken::Done(LinkResult::Cook(result)) => {
                    let Some((set, _, _)) = self.session.doc.project.locate(c.layer) else {
                        continue;
                    };

                    // A cook for another size than the layer's picked or texture set resolution is redone
                    let resized = self.session.link_size(c.layer).is_ok_and(|now| now != c.size);
                    let baked = self.session.baked(set);
                    let stale = resized || c.baked_inputs.iter().any(|input| !input.is_current(baked));
                    done.push((c.layer, c.values.clone(), stale, result));
                }

                // At most one link job is live, so a cook never meets an import's result
                #[cfg(not(target_arch = "wasm32"))]
                Taken::Done(LinkResult::Import(_)) => {}
                Taken::Lost => {
                    done.push((c.layer, c.values.clone(), false, Err(texturecraft_engine::EngineError::Other("the MaterialCraft cook stopped".into()))));
                }
            }
        }
        for (layer, values, stale, result) in done {
            let current = self.session.link_values(layer);
            match (result, current) {
                // The layer can disappear while a cook is pending
                (_, Err(_)) => {}
                (result, Ok(now)) if now != values || stale => {
                    drop(result);
                    self.cook_link(layer);
                }
                (Ok(material), Ok(_)) => {
                    if let Err(e) = self.session.apply_link_cook(layer, &material, true) {
                        self.toast(e.to_string(), true);
                    }
                }
                (Err(e), Ok(_)) => self.toast(e.to_string(), true),
            }
        }
    }

    /// Show at most one streamed map per frame, then apply the set as one undo step once its map channel closes; closing the preview alone does not stop the bake
    fn poll_bake(&mut self, ctx: &egui::Context) {
        // Leaving Bake mode puts the view mode back; the bake goes on
        if self.session.bake_preview_active() && self.ui.mode != state::Mode::Baking {
            self.session.bake_preview_end();
        }

        let Some(job) = self.bake.as_mut() else {
            // A preview whose bake is gone must not keep the view; the map preview keeps its own
            if self.live_preview.shown().is_none() {
                self.session.bake_preview_end();
            }
            return;
        };

        if job.mesh_id != self.session.mesh_id {
            // Discard results for the replaced mesh
            if let Some(running) = &job.current {
                running.progress.cancel.store(true, Ordering::Relaxed);
                jobs::drop_key(&self.bake_jobs, &running.set_index);
            }
            self.session.bake_log.cancel(job.current.as_ref().map(|running| running.set_index));
            self.bake = None;
            return;
        }

        ctx.request_repaint_after(BAKE_POLL_INTERVAL);
        if self.paint_release.pending() {
            // Publish the released stroke before a completed bake creates its undo step
            return;
        }

        if let Some(running) = &mut job.current {
            let set_index = running.set_index;

            // Wait for the sender to close so the last map also gets a preview frame
            match running.maps.try_recv() {
                Ok(map) => {
                    running.finished.resolution = map.resolution;
                    running.finished.maps.insert(map.map, map.data.clone());
                    self.session.bake_log.map_baked(set_index, map.map);
                    baking_log::follow(self);
                    self.session.bake_preview_map(set_index, map);
                    return;
                }

                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
            }

            match jobs::take(&self.bake_jobs, &set_index) {
                Taken::Done(Ok(output)) => {
                    let maps_baked = running.maps_done.load(Ordering::Relaxed);
                    job.current = None;

                    match self.session.apply_streamed_bake(set_index, output) {
                        Ok(()) => {
                            self.session.bake_log.set_finished(set_index);
                            self.bake_report.map_count += maps_baked;
                        }
                        Err(error) => self.bake_failed(set_index, &error.to_string()),
                    }
                }
                Taken::Done(Err(error)) => {
                    // The worker's error ends the whole bake; the maps of the sets before it stay
                    self.end_failed_bake(set_index, &error.to_string());
                    return;
                }

                Taken::Running => return,
                Taken::Lost => {
                    self.end_failed_bake(set_index, i18n::tr("The bake worker stopped"));
                    return;
                }
            }
        }

        let Some(job) = self.bake.as_mut() else { return };

        if job.queue.is_empty() {
            self.bake = None;
            self.session.bake_preview_end();
            self.finish_bake_report();
            return;
        }

        let set_index = job.queue.remove(0);
        let only = job.only;
        let rebake = job.rebake.as_ref().map(|(_, map, _, stroke)| (*map, stroke.is_some()));

        self.session.bake_preview_set_current(set_index);
        self.session.bake_log.set_started(set_index);
        baking_log::follow(self);
        let task = match (rebake, only) {
            (Some((map, true)), _) => self.session.bake_painted_task(set_index, map),
            (Some((map, false)), _) => self.session.bake_task_for(set_index, &self.session.auto_rebake_maps(set_index, map)),
            (None, Some(map)) => self.session.bake_task_only(set_index, map),
            (None, None) => self.session.bake_task(set_index),
        };
        match task {
            Ok(task) => {
                self.session.bake_log.high_polys_loaded(set_index);
                let progress = Arc::new(Progress::new());
                let worker_progress = progress.clone();
                let maps_total = task.maps().len();
                let (sources, painted_stroke) = (task.sources.clone(), task.painted_stroke);
                let maps_done = Arc::new(std::sync::atomic::AtomicUsize::new(0));
                let worker_done = maps_done.clone();
                let (sender, maps) = std::sync::mpsc::channel();
                let wake = self.jobs.wake();
                self.bake_jobs.submit(set_index, Priority::VISIBLE, move |_| {
                    // The bake leaves the cores kept for the UI free
                    texturecraft_engine::formats::file_work::run_file_work(|| {
                        task.run_streaming(&worker_progress, &mut |map| {
                            worker_done.fetch_add(1, Ordering::Relaxed);
                            if sender.send(map).is_err() {
                                worker_progress.cancel();
                            }
                            wake.wake();
                        })
                    })
                });

                if let Some(job) = self.bake.as_mut() {
                    job.current = Some(RunningBake { set_index, progress, maps, maps_done, maps_total, finished: Default::default(), sources, painted_stroke });
                }
            }
            Err(error) => self.bake_failed(set_index, &error.to_string()),
        }
    }

    /// End the bake at texture set `set_index`, whose worker failed: none of its maps are kept, the queued sets are canceled
    fn end_failed_bake(&mut self, set_index: usize, error: &str) {
        if let Some(job) = &mut self.bake {
            job.current = None;
        }

        self.bake_failed(set_index, error);
        self.cancel_bake();
        self.finish_bake_report();
    }

    /// Note a texture set whose bake failed: one Log line, counted in the summary
    fn bake_failed(&mut self, set_index: usize, error: &str) {
        self.session.log.error("Baker", format!("Bake of texture set {set_index} failed: {error}"));
        self.session.bake_log.set_failed(set_index, error);
        self.bake_report.failed_set_count += 1;
    }

    /// The toast that ends a bake (maps baked, time, failures) and its line in the Log
    fn finish_bake_report(&mut self) {
        let (text, line, failed) = self.bake_report.summary(self.last_time);
        if failed {
            self.session.log.warn("Baker", line);
        } else {
            self.session.log.info("Baker", line);
        }

        if self.bake_report.auto_rebake && !failed {
            return;
        }

        if failed {
            self.toast_with_action(text, true, notices::ToastAction::OpenLog);
        } else {
            self.toast(text, false);
        }
    }

    /// Cancel the bake and restore the view. Keep applied sets and any eligible maps from the running set.
    pub fn cancel_bake(&mut self) {
        self.end_canceled_bake(true);
    }

    /// Cancel the bake before the project is quit or replaced: the running set's maps are dropped, not stored and shown for nothing
    pub(crate) fn cancel_bake_for_leaving(&mut self) {
        self.end_canceled_bake(false);
    }

    /// Cancel the bake and restore the view; with `keep`, store the running set's eligible maps as one undo step
    fn end_canceled_bake(&mut self, keep: bool) {
        let Some(job) = self.bake.take() else { return };

        let mut discarded = None;
        let mut worker_failed = false;

        if let Some(mut running) = job.current {
            running.progress.cancel();
            let set_index = running.set_index;

            if job.mesh_id != self.session.mesh_id || !keep {
                discarded = Some(set_index);
                jobs::drop_key(&self.bake_jobs, &set_index);
            } else {
                // Collect every map the worker sent, including those the preview never took
                while let Ok(map) = running.maps.try_recv() {
                    running.finished.resolution = map.resolution;
                    running.finished.maps.insert(map.map, map.data);
                    self.session.bake_log.map_baked(set_index, map.map);
                }

                let failure = match jobs::take(&self.bake_jobs, &set_index) {
                    Taken::Running | Taken::Done(Ok(_) | Err(texturecraft_engine::EngineError::BakeCancelled)) => None,
                    Taken::Done(Err(error)) => Some(error.to_string()),
                    Taken::Lost => Some(i18n::tr("The bake worker stopped").to_owned()),
                };
                jobs::drop_key(&self.bake_jobs, &set_index);

                if let Some(error) = failure {
                    self.bake_failed(set_index, &error);
                    worker_failed = true;
                } else {
                    let kept = self.session.keep_canceled_bake(set_index, running.finished, &running.sources, running.painted_stroke);
                    match kept {
                        Ok(maps) if !maps.is_empty() => {}
                        Ok(_) => discarded = Some(set_index),
                        Err(error) => {
                            self.toast(error.to_string(), true);
                            discarded = Some(set_index);
                        }
                    }
                }
            }
        }

        self.session.bake_log.cancel(discarded);
        self.session.bake_preview_end();

        if worker_failed {
            self.finish_bake_report();
        }
    }

    /// Resize texture set `ts` to `width` texels across on a worker thread, keeping its shape: one undo step once done
    pub fn start_resize(&mut self, ts: usize, width: u32) {
        let height = self.session.doc.project.texture_set(ts).map_or(width, |set| {
            let scaled = u64::from(set.height()) * u64::from(width) / u64::from(set.resolution.max(1));
            u32::try_from(scaled).unwrap_or(u32::MAX)
        });
        self.start_resize_to(ts, width, height);
    }

    /// [`Self::start_resize`] to `width` by `height`
    pub fn start_resize_to(&mut self, ts: usize, width: u32, height: u32) {
        if self.resize.is_some() {
            return;
        }

        match self.session.resize_task_to(ts, width, height) {
            Ok(task) => {
                // Recorded strokes repaint on the GPU brush in every view and mode while GPU compositing is on
                #[cfg(not(target_arch = "wasm32"))]
                let task = task.with_brush_device(self.gpu.as_ref().filter(|_| self.ui.prefs.gpu_compositing).and_then(gpu::GpuLink::resize_brush_device));
                let progress = Arc::new(Progress::new());
                let worker_progress = progress.clone();
                #[cfg(not(target_arch = "wasm32"))]
                let gpu = self
                    .render_state
                    .as_ref()
                    .filter(|_| self.ui.prefs.gpu_compositing && self.gpu.as_ref().is_some_and(gpu::GpuLink::supports_gpu_resize))
                    .map(|state| (state.device.clone(), state.queue.clone()));
                let project = self.session.project_id;
                self.resize_jobs.submit(project, Priority::VISIBLE, move |_| {
                    #[cfg(not(target_arch = "wasm32"))]
                    if let Some((device, queue)) = gpu {
                        return resize_on_gpu(task, &worker_progress, &device, &queue);
                    }

                    task.run(&worker_progress)
                });
                self.resize = Some(ResizeJob { progress, project });
            }
            Err(e) => self.toast(e.to_string(), true),
        }
    }

    /// Drops the running resize with its job and any result it left in the queue, which holds the old project's
    /// textures until it is taken.
    pub(crate) fn discard_resize(&mut self) {
        if let Some(job) = self.resize.take() {
            jobs::drop_key(&self.resize_jobs, &job.project);
        }
    }

    /// Apply a finished resize (after any stroke in progress ends).
    fn poll_resize(&mut self) {
        let Some(job) = &self.resize else { return };
        let project = job.project;

        // Nothing to resize without a project (a result that arrives after Close is dropped)
        if !self.session.project_open || self.session.project_id != project {
            self.discard_resize();
            return;
        }

        if self.session.stroke_active() {
            return;
        }

        let result = match jobs::take(&self.resize_jobs, &project) {
            Taken::Done(r) => r,
            Taken::Running => return,
            Taken::Lost => Err(texturecraft_engine::EngineError::Other(i18n::tr("The resize worker stopped").into())),
        };
        self.resize = None;
        if let Ok(output) = &result
            && !output.matches_session(&self.session)
        {
            let (ts, width, height) = output.target();
            drop(result);
            self.start_resize_to(ts, width, height);
            return;
        }

        if let Err(e) = result.and_then(|out| self.session.apply_resize(out)) {
            self.toast(e.to_string(), true);
        }
    }

    /// Cancel every engine `Progress`, then give the five job queues a shared two-second deadline.
    /// Join the viewport shader workers before the driver unloads.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn end_jobs(&self) {
        const TOTAL: std::time::Duration = std::time::Duration::from_secs(2);
        if let Some(running) = self.bake.as_ref().and_then(|job| job.current.as_ref()) {
            running.progress.cancel();
        }
        // PLAN: the high-poly load has no `Progress` of its own here; its queue's cancel flag stops it (bake-w6)
        if let Some(job) = &self.resize {
            job.progress.cancel();
        }
        let deadline = std::time::Instant::now() + TOTAL;
        let left = || deadline.saturating_duration_since(std::time::Instant::now());
        self.bake_jobs.shutdown(left());
        self.high_poly_jobs.shutdown(left());
        self.resize_jobs.shutdown(left());
        self.save_jobs.shutdown(left());
        self.link_jobs.shutdown(left());

        // A detached shader compiler can still be inside the driver during process teardown
        if let Some(gpu) = &self.gpu {
            gpu.compiles.shutdown_workers();
        }
    }

    /// The browser runs its queues inline, so nothing runs in the background to end.
    #[cfg(target_arch = "wasm32")]
    pub fn end_jobs(&self) {}

    /// The map being baked and its position among the queued maps and texture sets.
    pub fn bake_status(&self) -> Option<String> {
        let job = self.bake.as_ref()?;
        let stage = self.session.bake_preview.as_ref()?.stage()?;
        let map = i18n::tr(i18n::baked_map_label(stage.map));
        let (n, total) = (stage.position, stage.total);
        if job.total > 1 {
            let set = job.total - job.queue.len();
            return Some(i18n::trf(
                "Baking {map} ({n}/{total}), texture set {set} of {sets}",
                &[("map", &map), ("n", &n), ("total", &total), ("set", &set.max(1)), ("sets", &job.total)],
            ));
        }

        Some(i18n::trf("Baking {map} ({n}/{total})", &[("map", &map), ("n", &n), ("total", &total)]))
    }

    /// Bake progress 0..1 across all queued sets.
    pub fn bake_progress(&self) -> Option<f32> {
        let job = self.bake.as_ref()?;
        let done = job.total - job.queue.len() - usize::from(job.current.is_some());

        // Each map is a bake of its own: its progress runs from 0 to 1 within the set's share
        let current = job
            .current
            .as_ref()
            .map(|running| (running.maps_done.load(Ordering::Relaxed) as f32 + running.progress.fraction()) / running.maps_total.max(1) as f32)
            .unwrap_or(0.0);
        Some(((done as f32 + current) / job.total.max(1) as f32).clamp(0.0, 1.0))
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn resize_on_gpu(
    task: texturecraft_engine::ResizeTask,
    progress: &Progress,
    device: &texturecraft_render::wgpu::Device,
    queue: &texturecraft_render::wgpu::Queue,
) -> texturecraft_engine::Result<texturecraft_engine::ResizeOutput> {
    use texturecraft_render::gpu_resize::PaintResampler;
    let mut resampler = None;
    task.run_with_resampler(progress, |image, size, empty| {
        Some(match resampler.get_or_insert_with(|| PaintResampler::new(device, queue)) {
            Ok(resampler) => resampler.resize(image, size, empty, || progress.cancel.load(Ordering::Relaxed)),
            Err(error) => Err(error.clone()),
        })
    })
}

fn autosave_period_seconds(minutes: u32) -> f64 {
    f64::from(minutes) * 60.0
}

impl TextureCraftApp {
    fn reschedule_autosave_if_changed(&mut self, previous_minutes: u32) {
        let minutes = self.ui.prefs.autosave_minutes;
        if minutes != previous_minutes {
            self.next_autosave = self.last_time + autosave_period_seconds(minutes);
        }
    }

    /// Every `prefs.autosave_minutes`, write a modified project to the autosave folder (encoded
    /// and written on a worker thread; the project data is shared copy-on-write).
    #[cfg(not(target_arch = "wasm32"))]
    fn autosave(&mut self, ctx: &egui::Context, now: f64) {
        self.release_changed_autosave_claim();

        if self.paint_release.pending() || self.save_job.is_some() {
            return;
        }

        let period = autosave_period_seconds(self.ui.prefs.autosave_minutes);

        // The clock starts at the first unsaved change
        if period <= 0.0 || !self.session.modified {
            self.next_autosave = now + period;
            return;
        }

        if now < self.next_autosave {
            return;
        }

        let Some(mut reservation) = texturecraft_engine::formats::RamReservation::try_for_save() else {
            return;
        };

        self.next_autosave = now + period;
        let dir = user_dir(autosave_name::AUTOSAVE_DIR);
        let path = match self.autosave_path(&dir) {
            Ok(path) => path,
            Err(error) => {
                self.autosave_notice.reporter(ctx).report(dir, Err(error.to_string()));
                return;
            }
        };

        let claim = self.autosave_claim.as_ref().map(|claim| Arc::clone(&claim.lock));
        let snapshot = self.session.project_snapshot();
        let saved_project = self.session.path.clone().map(std::path::PathBuf::from);
        let run = self.session_marker.as_ref().map(|marker| marker.id().to_owned());
        let reporter = self.autosave_notice.reporter(ctx);
        let spawn_reporter = self.autosave_notice.reporter(ctx);
        let target = path.clone();
        let spawned = std::thread::Builder::new().name("texturecraft-autosave".into()).spawn(move || {
            let _claim = claim;
            let result = std::fs::create_dir_all(&dir).map_err(|e| e.to_string()).and_then(|_| {
                // The record goes first: a run that ends between the two writes still finds its copy under its name
                let recorded = texturecraft_engine::autosave_cmds::record_origin(&path, saved_project.as_deref(), run.as_deref());

                // The work is saved even without a record
                reservation.save(&path, &snapshot).map_err(|error| error.to_string())?;
                recorded.map_err(|error| i18n::trf("the copy was written, but it may not be offered for recovery: {error}", &[("error", &error)]))
            });
            drop(snapshot);

            // Report before releasing the reservation to preserve attempt order
            reporter.report(path, result);
            drop(reservation);
        });

        if let Err(e) = spawned {
            spawn_reporter.report(target, Err(e.to_string()));
        }
    }
}

/// Whether command `id` puts the camera at a place it names (a view, a saved camera, explicit values or
/// framing), so a glide toward an earlier destination must not go on even when the camera is already there
fn sets_camera(id: &str) -> bool {
    matches!(id, "camera.set" | "camera.orbit" | "camera.select" | "camera.next" | "camera.previous")
        || ["camera.view.", "camera.bookmark", "camera.snapRotate", "camera.rotation", "viewport.frame"].iter().any(|prefix| id.starts_with(prefix))
}

/// A smooth move of the viewport camera (see [`TextureCraftApp::run`]).
struct CameraGlide {
    from: texturecraft_engine::geom::OrbitCamera,
    to: texturecraft_engine::geom::OrbitCamera,
    start: f64,
}

const GLIDE_SECONDS: f64 = 0.35;

/// How often a running bake is checked for finished maps: often enough that each shows within a few frames
const BAKE_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(50);

/// The share of the running frame rate and frame time averages each frame keeps (an average over about ten frames)
const FRAME_AVERAGE_KEEP: f32 = 0.9;
/// The interface scale applied (`prefs.ui_scale`, set through `ui.set`; Settings has no control for it), clamped to a usable range
const UI_SCALE_APPLIED: std::ops::RangeInclusive<f32> = 0.5..=3.0;
/// Zoom factors closer than this are the same zoom (float noise), so the zoom is not set again each frame
const SAME_ZOOM_TOLERANCE: f32 = 1e-3;

impl TextureCraftApp {
    /// Advance the camera glide by one frame.
    fn step_camera_glide(&mut self, ctx: &egui::Context) {
        let Some(g) = &self.camera_glide else { return };
        let t = ((self.last_time - g.start) / GLIDE_SECONDS).clamp(0.0, 1.0) as f32;
        let e = t * t * (3.0 - 2.0 * t);
        let (a, b) = (g.from, g.to);
        let mix = |x: f32, y: f32| x + (y - x) * e;
        let mut c = b;
        c.target = a.target.lerp(b.target, e);
        c.yaw = mix(a.yaw, b.yaw);
        c.orient = a.orient.slerp(b.orient, e);
        c.pitch = mix(a.pitch, b.pitch);
        c.distance = mix(a.distance, b.distance);
        c.fov = mix(a.fov, b.fov);

        // Switch orthographic mode at the end because projections cannot blend
        c.ortho = if t >= 1.0 { b.ortho } else { a.ortho };
        self.session.camera = c;
        self.session.revision = self.session.revision.wrapping_add(1);
        if t >= 1.0 {
            self.camera_glide = None;
        }
        ctx.request_repaint();
    }
}

impl eframe::App for TextureCraftApp {
    /// Input held back while a released stroke commits replays in order, before the runtime takes it; the pointer hold
    /// of a drag is the framework's.
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        // First, before anything uses the GPU: a driver reset saves the project for the host to restart with
        #[cfg(not(target_arch = "wasm32"))]
        if self.gpu_was_reset() {
            return;
        }

        #[cfg(not(target_arch = "wasm32"))]
        self.poll_paint_release(ctx);

        self.paint_release.order_input(raw_input, ctx, self.session.project_id);
        self.before_input(ctx);

        // Give the runtime AppKit's key equivalents before egui takes the frame's input
        #[cfg(any(target_os = "macos", test))]
        if let Some(native) = &mut self.native_menu {
            native.poll(ctx);
        }

        // Queue mouse commands against the moves actually delivered, after replay
        let blocked = self.ui.windows.editing_shortcuts() || craft::ui::runtime::overlay::any_open(ctx, craft::ui::runtime::overlay::OpenFilter::Keys);
        let views = [self.scene_canvas, self.uv_canvas];
        self.bindings.route_buttons(ctx, raw_input, blocked, |pos| {
            craft::ui::runtime::pointer::press_winner_at(ctx, pos).is_some_and(|(id, _)| views.contains(&Some(id)))
        });
    }

    /// The browser never tells eframe the page is closing, so save often there.
    fn auto_save_interval(&self) -> std::time::Duration {
        std::time::Duration::from_secs(if cfg!(target_arch = "wasm32") { 5 } else { 30 })
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        if self.account_project() {
            return;
        }
        self.ui.tool_settings = texturecraft_engine::ToolSettings::of(&self.session.tool);
        self.ui_store.save(&self.ui, storage);
        self.report_ui_storage_warning();
        export_templates::save_library(self, storage);
    }

    fn persist_egui_memory(&self) -> bool {
        !self.account_project()
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        #[cfg(not(target_arch = "wasm32"))]
        if self.gpu_was_reset() {
            return;
        }

        let logic_start_ms = now_ms();
        let now = ctx.input(|input| input.time);
        let frame_seconds = (now - self.last_time) as f32;
        if frame_seconds > 0.0 {
            self.fps = self.fps * FRAME_AVERAGE_KEEP + (1.0 / frame_seconds) * (1.0 - FRAME_AVERAGE_KEEP);
        }
        self.last_time = now;

        // Previews and thumbnails start only once the user has stopped painting, dragging and typing
        let busy = self.session.stroke_active() || self.paint_release.pending() || self.camera_glide.is_some();
        let user_active = self.activity_clock.frame(ctx, busy, &self.activity);
        layers_panel::thumbs::begin_frame(self, ctx, user_active);
        self.step_camera_glide(ctx);
        self.ui.prefs.apply_resource_limits();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let paint_view = self.session.quick_mask.editing
                || !matches!(self.session.view, texturecraft_engine::ViewMode::MeshMap(_) | texturecraft_engine::ViewMode::Image);
            self.session.brush_device = if self.ui.prefs.gpu_compositing && self.ui.mode == state::Mode::Painting && paint_view && self.session.solo.is_none() {
                self.gpu.as_ref().and_then(|gpu| gpu.brush_device(&self.session))
            } else {
                None
            };

            if self.ui.prefs.gpu_compositing
                && self.session.project_open
                && let Some(render) = self.render_state.as_ref()
            {
                let device = self
                    .session
                    .orm_export_device
                    .get_or_insert_with(|| Arc::new(texturecraft_render::gpu_orm_export::GpuOrmExport::new(render.device.clone(), render.queue.clone())));
                device.set_memory_budget(texturecraft_render::gpu_memory::GpuMemoryBudget::from_megabytes(self.ui.prefs.gpu_memory_budget_mb).bytes());
            } else {
                self.session.orm_export_device = None;
            }

            self.session.depth_device = if self.ui.prefs.gpu_compositing { self.gpu.as_ref().and_then(gpu::GpuLink::depth_device) } else { None };
            // A preview that failed on the GPU stays empty (no CPU preview stands in): the center says why, once per text
            self.thumbs
                .preview_device()
                .set(if self.ui.prefs.gpu_compositing { self.gpu.as_ref().and_then(gpu::GpuLink::composite_device) } else { None }, &self.notices);

            // Flattening runs on the GPU unless the GPU is turned off or composites nothing
            self.session.flatten_device = if self.ui.prefs.gpu_compositing { self.gpu.as_ref().and_then(gpu::GpuLink::flatten_device) } else { None };
        }
        if !self.paint_release.blocks_project_requests() {
            control::poll(self, ctx);
        }
        shelf_updates::tick(self, ctx);
        if !self.paint_release.blocks_project_requests() && !self.project_loading() {
            file_dialogs::run_file_dialog_answers(self);
        }
        // `logic` runs before every pass of a frame: the bake is read in the first pass only, so each streamed map
        // reaches a painted frame before the next one replaces it
        if ctx.current_pass_index() == 0 {
            self.poll_bake(ctx);
        }
        self.bake_map_thumbnails.retain_mesh(ctx, self.session.mesh_id);
        bake_mode::poll_live_preview(self);
        auto_rebake::poll(self, ctx);
        self.poll_resize();
        #[cfg(not(target_arch = "wasm32"))]
        self.poll_high_poly_job();
        self.poll_link_cooks(ctx);
        #[cfg(not(target_arch = "wasm32"))]
        self.poll_link_imports();
        // PLAN: assumed `bake_mode::set_picker` is reachable as `pub(crate)` from here (bake-w5)
        bake_mode::set_picker::poll(self, ctx);
        channel_manager::poll(self, ctx);

        // Resources removed or replaced drop their pictures; another project drops the generator window and its point pick
        self.thumbs.sync(&self.session);
        if self.last_project != Some(self.session.project_id) {
            self.last_project = Some(self.session.project_id);
            self.ui.windows.generator_preview = None;
            self.generator_point_pick = None;
        }
        // A new session (another project, a mesh reimport) has a new log: lines chosen in the old one are not its lines
        if self.ui.log_id != self.session.log_id {
            self.ui.log_id = self.session.log_id;
            self.ui.log_selection = Default::default();
        }

        self.levels_tabs.sync(&self.session);

        // The library shelf rescans when the window comes back (MaterialCraft may have sent a material). Logic runs once
        // per frame, so the frame's event is read once.
        if ctx.input(|input| input.raw.events.iter().any(|event| matches!(event, egui::Event::WindowFocused(true)))) {
            self.library = None;

            // Files may have been edited in another app meanwhile
            #[cfg(not(target_arch = "wasm32"))]
            resources_updater::check_files(self);
        }
        #[cfg(not(target_arch = "wasm32"))]
        resources_updater::follow_project(self);

        let scale = self.ui.prefs.ui_scale.clamp(*UI_SCALE_APPLIED.start(), *UI_SCALE_APPLIED.end());
        if (ctx.zoom_factor() - scale).abs() > SAME_ZOOM_TOLERANCE {
            ctx.set_zoom_factor(scale);
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.poll_save(ctx);

            // Cancel before polling so the close decision sees the original project
            if self.loading()
                && (crate::framework::take_window_cancel(ctx)
                    || ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
                    || ctx.input(|input| input.viewport().close_requested()))
            {
                self.cancel_load();
                ctx.request_repaint();
            }

            self.poll_load(ctx);
            self.autosave(ctx, now);
            autosave_notice::poll(self);
        }
        i18n::set_language(&self.ui.prefs.language);
        #[cfg(target_arch = "wasm32")]
        {
            self.bindings.sync_captured();
            web_files::sync_unsaved(self);
        }
        self.fonts.follow(ctx, i18n::current().code);
        #[cfg(not(target_arch = "wasm32"))]
        updates_ui::tick(self, ctx);

        #[cfg(any(target_os = "macos", test))]
        menus::native::clicks(self, ctx);
        // PLAN: `run_fired` (chrome-w6) also replays `paint_release.take_replayed_shortcuts(project_id)` (R2)
        let fired = std::mem::take(&mut self.fired);
        menus::run_fired(self, ctx, fired);

        // A pick whose project changed is cancelled
        self.screen_pick.tick(ctx, self.session.project_id);
        move_on_model::end_when_gone(self);
        export_window::logic(self);

        // The Path tool's curve repaints (a preview while placed) as its points, brush or material change
        if let Err(error) = self.session.path_live() {
            self.session.cancel_path();
            self.toast(error.to_string(), true);
        }
        profile::drive(self, ctx);
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(file) = &mut self.session_log_file
            && let Err(error) = file.sync(self.session.log_id, &self.session.log)
        {
            self.session_log_file = None;
            self.toast(format!("{}: {error}", i18n::tr("Could not update the session log")), true);
        }
        self.profiler.logic_ms = (now_ms() - logic_start_ms) as f32;

        // Last, so it sees every close request this frame's work made
        #[cfg(not(target_arch = "wasm32"))]
        self.resume_close_after_stroke(ctx);
        menus::window_intents(self, ctx);
        self.close_path(ctx);
    }

    #[cfg_attr(target_arch = "wasm32", allow(unused_variables))]
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        #[cfg(not(target_arch = "wasm32"))]
        if self.gpu_was_reset() {
            return;
        }

        let ctx = ui.ctx().clone();
        self.histograms.shown = false;
        let ui_start_ms = now_ms();

        // Baking and rendering need a project (a saved layout may start in one of them)
        if !self.session.project_open {
            self.ui.mode = state::Mode::Painting;
        }

        self.ui.sync_mode_dock();
        let banner_shown = self.banner.is_some();
        let window = ui.max_rect();
        craft::ui::shell::AppShell::new(craft::ui::runtime::env::WindowKey::main())
            .window_title(os_window::name())
            .title_bar(
                |_| None,
                |ui, _cx, app: &mut TextureCraftApp| {
                    // While a project loads, the document and its controls wait; the status bar keeps Cancel live
                    ui.add_enabled_ui(!app.project_loading(), |ui| titlebar::show(app, ui));
                },
            )
            .top(
                craft::ui::shell::Slot::new("banner").visible(banner_shown),
                |_| None,
                |ui, _cx, app: &mut TextureCraftApp| {
                    let Some(banner) = app.banner else { return };
                    let shown = ui.add_enabled_ui(!app.project_loading(), |ui| {
                        craft::ui::notices::Notice::new(craft::theme::variant::Tone::Info, banner.text())
                            .layout(craft::ui::notices::NoticeLayout::Bar)
                            .dismiss()
                            .show(ui)
                    });
                    if shown.inner.dismissed {
                        app.banner = None;
                    }
                },
            )
            .status(true, |_| None, toolbar::status_bar)
            .body(|ui, cx, app: &mut TextureCraftApp| {
                let chrome_hidden = cx.shell().is_some_and(|shell| shell.chrome_hidden());
                ui.add_enabled_ui(!app.project_loading(), |ui| docking::show(app, ui, chrome_hidden));
            })
            .show(ui, &mut *self);

        // The window takes dropped files; Project Configuration holds it, and only images reach through. The shell takes
        // them too, and of two window targets the one shown last gets the drop, so the veil follows the shell
        let policy = web_files::DropPolicy::of(self);
        let veil = craft::ui::popover::DropVeil::new(i18n::tr("Drop files to open or import them"))
            .under_modal(policy.under_modal())
            .accepting(move |file| policy.takes(file))
            .show_at(ui, window, |_, _| ());
        if let Some(files) = veil.output.dropped {
            web_files::dropped_files(self, policy, &files);
        }

        let hovered_texture_set = self.next_hovered_texture_set.take();
        if self.hovered_texture_set != hovered_texture_set {
            self.hovered_texture_set = hovered_texture_set;
            ctx.request_repaint();
        }

        windows::show(self, ui);
        notices::show(self, ui);
        #[cfg(any(target_os = "macos", test))]
        menus::native::sync(self, ui.ctx());

        #[cfg(not(target_arch = "wasm32"))]
        updates_ui::show(self, &ctx);
        // The dialogs wait with the windows while a project loads, so the status bar's Cancel stays reachable
        if !self.project_loading() {
            self.framework_dialogs.run(ui);
        }
        windows::unsaved(self, &ctx);
        #[cfg(not(target_arch = "wasm32"))]
        self.framework_files.pump(Some(&*frame));

        // A running export writes its next texture set once per frame, in the pass that is kept, after the window
        // has handled a Cancel or a close
        if !ctx.will_discard() {
            export_window::step(self, &ctx);
        }

        let end_ms = now_ms();
        let ui_frame_ms = (end_ms - ui_start_ms) as f32;
        self.ui_ms = if self.ui_ms == 0.0 { ui_frame_ms } else { self.ui_ms * FRAME_AVERAGE_KEEP + ui_frame_ms * (1.0 - FRAME_AVERAGE_KEEP) };
        if !self.histograms.shown {
            self.histograms.hide();
        }
        self.profiler.end_frame(end_ms, ui_frame_ms);

        // Once widgets have consumed this input, a busy replay queue can yield to project requests
        if self.paint_release.replay_has_more_input() && !ctx.will_discard() {
            control::poll(self, &ctx);
            if !self.project_loading() {
                file_dialogs::run_file_dialog_answers(self);
            }
        }

        // A device lost while this frame ran: the host restarts before the frame is painted
        #[cfg(not(target_arch = "wasm32"))]
        self.gpu_was_reset();
    }
}

/// The data folder chosen in Settings, fixed at startup (unset: the default).
#[cfg(not(target_arch = "wasm32"))]
static DATA_FOLDER: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

/// A private Nightly profile's data folder, fixed before the first window (unset: stable's
/// Settings folder or the default). Every user folder this app writes — logs, autosave, smart
/// materials, layouts, templates, brushes and export presets — hangs off [`data_dir`], so a
/// Nightly install keeps all of it beside its own settings and never reads Stable's.
#[cfg(not(target_arch = "wasm32"))]
static DATA_ROOT: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

/// Use `root` as the data folder for this process; called once, before the first window, by a
/// Nightly launch with its validated profile. The Settings › Data folder value is not consulted.
#[cfg(not(target_arch = "wasm32"))]
pub fn set_data_root(root: std::path::PathBuf) {
    let _ = DATA_ROOT.set(root);
}

/// Whether this process runs from a private Nightly profile.
#[cfg(not(target_arch = "wasm32"))]
pub fn has_data_root() -> bool {
    DATA_ROOT.get().is_some()
}

/// The data folder for a `Prefs::data_folder` value: that path when it is absolute, otherwise
/// `Documents/TextureCraft` in the user's home folder.
#[cfg(not(target_arch = "wasm32"))]
pub fn data_folder(pref: &str) -> std::path::PathBuf {
    let chosen = std::path::Path::new(pref.trim());
    if chosen.is_absolute() {
        return chosen.to_path_buf();
    }

    let home = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap_or_else(|_| ".".into());
    std::path::Path::new(&home).join("Documents").join("TextureCraft")
}

/// An absolute preview cache override, or the app's default under the user's cache directory.
#[cfg(not(target_arch = "wasm32"))]
pub fn local_cache_folder(pref: &str) -> std::path::PathBuf {
    let chosen = std::path::Path::new(pref.trim());
    if chosen.is_absolute() {
        return chosen.to_path_buf();
    }

    default_cache_folder().join("previews")
}

/// Where large temporary files go (cooked material maps, MaterialCraft hand-offs): `work` in the local cache directory or the default cache folder
#[cfg(not(target_arch = "wasm32"))]
pub fn work_cache_folder(pref: &str) -> std::path::PathBuf {
    local_cache_root(pref).join("work")
}

/// Where Save preprocessed scene files keeps prepared high polys: `prepared` in the local cache directory or the default cache folder
#[cfg(not(target_arch = "wasm32"))]
pub fn prepared_cache_folder(pref: &str) -> std::path::PathBuf {
    local_cache_root(pref).join("prepared")
}

/// The chosen local cache directory when it is absolute, else the app's default cache folder
#[cfg(not(target_arch = "wasm32"))]
fn local_cache_root(pref: &str) -> std::path::PathBuf {
    let chosen = std::path::Path::new(pref.trim());
    if chosen.is_absolute() { chosen.to_path_buf() } else { default_cache_folder() }
}

/// Where compiled GPU pipelines are kept between runs (Vulkan), one file per GPU, driver and app version.
#[cfg(not(target_arch = "wasm32"))]
pub fn shader_cache_folder() -> std::path::PathBuf {
    default_cache_folder().join("shaders")
}

/// The cache root in the Nightly profile or the user's cache directory, with a data-folder fallback.
#[cfg(not(target_arch = "wasm32"))]
fn default_cache_folder() -> std::path::PathBuf {
    if has_data_root() {
        data_dir().join("cache")
    } else {
        craft::update::Paths::per_user(UPDATE_APP.id).map_or_else(|_| data_dir().join("cache"), |paths| paths.cache)
    }
}

/// The Nightly profile's data folder, or the folder chosen in Settings › Files.
#[cfg(not(target_arch = "wasm32"))]
pub fn data_dir() -> std::path::PathBuf {
    if let Some(root) = DATA_ROOT.get() {
        return root.clone();
    }

    DATA_FOLDER.get().cloned().unwrap_or_else(|| data_folder(""))
}

/// `<sub>` in the data folder in use (Settings › Files › Data folder).
#[cfg(not(target_arch = "wasm32"))]
pub fn user_dir(sub: &str) -> std::path::PathBuf {
    data_dir().join(sub)
}

/// Folder holding the user's smart materials.
#[cfg(not(target_arch = "wasm32"))]
pub fn library_dir() -> std::path::PathBuf {
    user_dir("library")
}

/// Monotonic milliseconds for frame deadlines and elapsed times.
pub fn now_ms() -> f64 {
    #[cfg(not(target_arch = "wasm32"))]
    {
        static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        START.get_or_init(std::time::Instant::now).elapsed().as_secs_f64() * 1000.0
    }
    #[cfg(target_arch = "wasm32")]
    {
        eframe::web::now_sec() * 1000.0
    }
}
