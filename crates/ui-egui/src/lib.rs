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
mod angle_dial;
mod ask;
mod auto_rebake;
#[cfg(not(target_arch = "wasm32"))]
mod autosave_name;
#[cfg(not(target_arch = "wasm32"))]
mod autosave_notice;
mod bake_job;
pub mod bake_mode;
mod bake_preset;
pub mod bake_presets;
mod bake_report;
mod bake_scene;
pub mod baking_log;
mod brush_pictures;
mod brush_sheet;
mod brush_stroke_preview;
mod channel_manager;
mod color_management;
mod color_picker;
mod color_selection_editor;
mod compare_properties;
mod compare_settings;
pub mod control;
mod decal_drop;
mod display_settings;
pub mod dock;
pub mod docking;
mod drawn_icon;
mod environment_picker;
mod exact_entry_open;
mod export_panel;
pub mod export_templates;
mod export_window;
#[cfg(not(target_arch = "wasm32"))]
pub mod file_dialogs;
mod fill_material_panel;
mod fill_panel;
mod fill_pictures;
mod fill_symmetry_panel;
mod filter_properties;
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
mod gray_slider;
mod grid_tile;
#[cfg(not(target_arch = "wasm32"))]
mod high_poly_job;
mod histogram_cache;
pub mod i18n;
pub mod id_color_pick;
#[cfg(not(target_arch = "wasm32"))]
mod import_resources;
mod inactive_set_hint;
mod instance_properties;
pub mod keymap;
pub mod layer_panel;
pub mod layer_pick_list;
mod layer_toolbar;
mod layout_dialog;
mod levels_display;
mod levels_editor;
mod levels_handle;
mod levels_properties;
mod library_theme;
mod line_snap;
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
mod orb_environment;
mod orb_material;
pub mod orb_previews;
mod orb_shape;
/// The channel's OS identity (app id, window and app names) — see its module docs.
pub mod os_window;
mod paint_section;
mod pane_split;
pub mod parity;
mod past_end;
mod path_hit;
mod path_surface_cache;
mod pattern_panel;
mod pattern_target;
pub mod pbr_import;
mod picker_group;
mod picker_tab;
mod placed_fill_slot;
mod placement;
mod pointer_lock;
mod popup_drag;
mod press_edit;
mod preview_device;
mod preview_dots;
mod preview_image;
mod preview_request;
mod preview_worker;
pub mod profile;
#[cfg(not(target_arch = "wasm32"))]
mod project_config;
pub mod project_form;
mod projection_gizmo;
mod projection_kind;
mod projection_preview;
mod projector_outline;
pub mod properties_popup;
mod property_sheet;
mod query_field;
mod rail_popup;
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
mod screen_color_pick;
pub mod screen_pick;
mod section_page;
#[cfg(not(target_arch = "wasm32"))]
mod session_log_file;
pub mod settings_window;
mod shader_compile_notice;
pub mod shader_settings;
pub mod shelf;
pub mod shelf_custom_preview;
pub mod shelf_drag_ghost;
pub mod shelf_drag_ghost_shown;
pub mod shelf_drag_verdict;
mod shelf_entry;
pub mod shelf_favorite;
mod shelf_folders;
mod shelf_menu;
pub mod shelf_panes;
pub mod shelf_preview;
pub mod shelf_query;
pub mod shelf_second;
mod shelf_tabs;
mod shelf_toolbar;
pub mod shelf_updates;
pub mod shelf_view;
mod shortcut_dispatch;
mod slot_thumbnail;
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
pub mod thumbs;
mod tile_edits;
mod tile_picture;
pub mod titlebar;
pub mod toast_action;
pub mod toolbar;
pub mod ui_state_store;
pub mod unavailable;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod updates_ui;
mod user_activity;
pub mod uv_paint_point;
mod uv_tile_grid;
mod uv_view_map;
mod view_mode_picker;
pub mod viewport;
mod viewport_mesh_bounds;
mod warp_checker;
#[cfg(target_arch = "wasm32")]
pub mod web_assets;
pub mod web_files;
pub mod widgets;
pub mod windows;
mod worker_preview;

use std::sync::Arc;
use std::sync::atomic::Ordering;

use serde_json::Value;
use texturecraft_engine::Session;
use texturecraft_engine::bake::Progress;

pub use bake_job::BakeJob;
pub use control::ControlRequest;
#[cfg(not(target_arch = "wasm32"))]
pub use high_poly_job::HighPolyJob;
pub use running_bake::RunningBake;
pub use state::UiState;
pub use texturecraft_render::gpu_memory;

/// The app as the updater knows it: its releases, and the icon and color of its update prompt.
#[cfg(not(target_arch = "wasm32"))]
pub const UPDATE_APP: craft_update::App = craft_update::App {
    icon_png: Some(include_bytes!("../../../assets/app-icon/hicolor/128x128/apps/ai.storyteller.texturecraft.png")),
    accent: Some([0xc2, 0x67, 0x2b]),
    ..craft_update::App::new("texturecraft", "TextureCraft", "3D texture painting", "storytold/texturecraft")
};

/// A texture set resize running on a worker thread (`Session::resize_task`).
pub struct ResizeJob {
    pub progress: Arc<Progress>,
    pub rx: std::sync::mpsc::Receiver<texturecraft_engine::Result<texturecraft_engine::ResizeOutput>>,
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

/// A MaterialCraft material re-cooking on a worker thread (one per layer at a time).
pub struct LinkCook {
    pub layer: texturecraft_engine::core::LayerId,
    project: u64,
    mesh: u64,
    size: u32,
    baked_inputs: Vec<link_bake_input::LinkBakeInput>,
    canceled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// The parameter values it cooks: a result whose values are no longer the layer's is redone.
    pub values: serde_json::Map<String, Value>,
    pub rx: std::sync::mpsc::Receiver<texturecraft_engine::Result<texturecraft_engine::link_cmds::CookedMaterial>>,
}

impl Drop for LinkCook {
    fn drop(&mut self) {
        self.canceled.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// The engine's refusal to paint while a bake shows (translated where it is toasted).
pub const PAINTING_PAUSED: &str = i18n::n_("Painting is paused while a bake is shown. Cancel the bake or wait for it to finish.");

/// The browser build's notice when WebGPU is unavailable and wgpu fell back to WebGL2.
pub const WEBGL_NOTICE: &str = i18n::n_(
    "WebGPU isn't available in this browser, so TextureCraft runs on WebGL2: Rendering mode path traces on the CPU (slower) and large texture sets show at reduced resolution. A current Chrome, Edge or Safari has WebGPU.",
);

pub struct Toast {
    pub text: String,
    pub error: bool,
    pub until: f64,
    pub show_log: bool,
    /// A button after the text that acts on the notice
    pub action: Option<toast_action::ToastAction>,
    announce: bool,
}

mod paint_release;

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

pub struct TextureCraftApp {
    paint_release: paint_release::PaintRelease,
    /// When the user last gave input, and the flag preview work checks before it starts (`user_activity`)
    activity_clock: user_activity::ActivityClock,
    activity: Arc<user_activity::UserActivity>,
    pub session: Session,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) session_log_file: Option<session_log_file::SessionLogFile>,
    /// The folder File > Open Sample Project starts in, under the data folder
    #[cfg(not(target_arch = "wasm32"))]
    pub samples_folder: std::path::PathBuf,
    viewport_mesh_bounds: viewport_mesh_bounds::ViewportMeshBounds,
    /// A smooth move to a saved camera in progress.
    camera_glide: Option<CameraGlide>,
    /// Yaw and pitch an Alt+Shift drag has reached before snapping to 90° steps (see `viewport`).
    orbit_snap: Option<(f32, f32)>,
    /// The 2D view's turn an Alt+Shift drag has reached before snapping to steps (see `viewport`).
    uv_rotation_snap: Option<f32>,
    /// Frame the 2D view at its next draw (F): pan, zoom and rotation back, on tile 1001 in a UV tile set
    uv_view_reset: bool,
    pub ui: UiState,
    /// Where `ui` is saved between runs
    ui_store: ui_state_store::UiStateStore,
    pub gpu: Option<gpu::GpuLink>,
    pub control: Option<std::sync::mpsc::Receiver<ControlRequest>>,
    /// Agents in the open window through the ArtCraft Launcher's switch (set by the host).
    #[cfg(not(target_arch = "wasm32"))]
    pub agents: Option<agents::Agents>,
    pub toasts: Vec<Toast>,
    /// Texture sets the GPU could not hold, and the text of the one sticky toast naming them.
    pub(crate) gpu_memory: (Vec<String>, Option<String>),
    /// The viewport's notice while composite pipelines compile (`ui.inspect`'s `shaderCompile`)
    pub(crate) shader_compile: Option<shader_compile_notice::ShaderCompileNotice>,
    pub bake: Option<BakeJob>,
    /// What the bake running now has done so far, for the summary when it ends
    pub bake_report: bake_report::BakeReport,
    /// When the out-of-date auto-rebake maps are rebaked
    auto_rebake: auto_rebake::AutoRebake,
    /// The Import PBR textures dialog while it is open.
    pub pbr_import: Option<pbr_import::PbrDialog>,
    pub resize: Option<ResizeJob>,
    /// High poly files being loaded for the bake
    #[cfg(not(target_arch = "wasm32"))]
    pub high_poly_job: Option<HighPolyJob>,
    pub link_cooks: Vec<LinkCook>,
    #[cfg(not(target_arch = "wasm32"))]
    link_imports: Vec<link_import::LinkImport>,
    pub thumbs: thumbs::Thumbs,
    histograms: histogram_cache::Histograms,
    /// The Layers panel's thumbnails and folded groups.
    pub layer_panel: layer_panel::LayerPanel,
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
    /// Project identity of the current inline rename buffer.
    rename_project_id: u64,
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
    /// The fill whose Move on model button is held down: dragging slides its projection, Shift or the right button turns it, the wheel scales it
    pub moving_on_model: Option<move_on_model::MoveOnModel>,
    /// The Properties popup a right click in a view opens.
    pub properties_popup: Option<properties_popup::PropertiesPopup>,
    /// The layers under an R + click in the 3D view to pick one from
    pub layer_pick_list: Option<layer_pick_list::LayerPickList>,
    properties_scroll: property_sheet::PropertiesScroll,
    /// The color selection the next click in the 3D or 2D view picks an ID color for
    pub picking_id_color: Option<id_color_pick::IdColorPick>,
    /// Whether the next click on the model places the symmetry planes (Pick point in the symmetry settings)
    pub picking_symmetry_plane: bool,
    /// The colour bar whose eyedropper waits for a click on the model or, outside the app, on the screen
    pub picking_color: Option<egui::Id>,
    /// That eyedropper pick's wait for a click outside the app
    pub screen_pick: Option<screen_pick::ScreenPick>,
    eyedropper_project_id: u64,
    /// Whether an eyedropper pick also takes a click outside the app (only with a real window: never in tests)
    pub screen_picking: bool,
    /// The wgpu state (screenshots read the renderer's targets).
    pub render_state: Option<eframe::egui_wgpu::RenderState>,
    /// CJK fallback fonts for the UI language.
    pub fonts: fonts::UiFonts,
    /// A notice across the top of the window until dismissed (English key, shown translated).
    pub banner: Option<&'static str>,
    /// Who draws the window's title bar (decided at startup, before the window opens).
    pub title_bar: titlebar::TitleBar,
    /// The dock area's workspace and panel specs between passes.
    pub(crate) docks: docking::LiveDock,
    /// The framework dialogs (the update dialogs), run once per pass after TextureCraft's own UI.
    pub framework_dialogs: craft_ui::dialog::DialogHost,
    /// The native file panels behind the framework host's file service (Browse on the AI Agents page),
    /// shown once per pass.
    #[cfg(not(target_arch = "wasm32"))]
    framework_files: craft_dialogs::service::FilePanels,
    /// Who TextureCraft is to the framework's dialogs.
    pub(crate) framework_host: std::sync::Arc<craft_host::Host>,
    /// The Copy, Cut and Paste the runtime took from a floating panel's window (`framework::clipboard_events`), for the
    /// shortcuts of the next `logic`.
    #[cfg(not(target_arch = "wasm32"))]
    fired_clipboard: Vec<egui::Event>,
    last_time: f64,
    /// When the next autosave is due (seconds of app time; desktop only).
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    next_autosave: f64,
    /// The unsaved project (its id) and the stable filename of its autosave copy.
    #[cfg(not(target_arch = "wasm32"))]
    unsaved_autosave_file: Option<(u64, String)>,
    /// The dialog opening that owns the Project name widget's undo state.
    #[cfg(not(target_arch = "wasm32"))]
    project_name_editor_opening: Option<u64>,
    #[cfg(not(target_arch = "wasm32"))]
    autosave_notice: autosave_notice::AutosaveNotice,
    /// Raised by the viewport device's lost callback when the driver reset the GPU (`gpu_reset`)
    #[cfg(not(target_arch = "wasm32"))]
    device_lost: Arc<std::sync::atomic::AtomicBool>,
    /// What to tell the user and reopen after a driver reset, for the host to act on
    #[cfg(not(target_arch = "wasm32"))]
    gpu_reset: Option<gpu_reset::GpuReset>,
    /// The brightness and accent the style was last built for.
    styled: Option<(theme::Brightness, theme::Accent)>,
    /// Whether the window had focus last frame.
    focused: bool,
    /// The outdated resources the last "changed on disk" notice named, so an unchanged set is not announced again
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) resources_notified: std::collections::BTreeSet<String>,
    /// The project the Resources Updater last checked on opening (see `resources_updater::follow_project`)
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) resources_project: Option<u64>,
    /// The update check and prompt (desktop only).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) updates_rt: updates_ui::Runtime,
    /// Native file dialogs and their continuations (desktop only).
    #[cfg(not(target_arch = "wasm32"))]
    pub file_dialogs: file_dialogs::FileDialogs,
    /// Project whose unsaved-changes dialog can still answer.
    prompt_project_id: u64,
    /// A manual save running on the desktop archive writer.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) save_job: Option<manual_save::SaveJob>,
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

fn uses_wayland(ctx: &egui::Context) -> bool {
    ctx.data(|data| data.get_temp::<bool>(egui::Id::unique("wayland_window")).unwrap_or(false))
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
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let uses_wayland = raw_window_handle::HasWindowHandle::window_handle(cc)
                .is_ok_and(|window| matches!(window.as_raw(), raw_window_handle::RawWindowHandle::Wayland(_)));
            cc.egui_ctx.data_mut(|data| data.insert_temp(egui::Id::unique("wayland_window"), uses_wayland));
        }

        theme::install(&cc.egui_ctx);
        popup_drag::install(&cc.egui_ctx);

        // The framework's file picks (Browse on the AI Agents page) go to native panels shown by `ui`
        #[cfg(not(target_arch = "wasm32"))]
        let (framework_files_service, framework_files) = {
            let ctx = cc.egui_ctx.clone();
            craft_dialogs::service::FileService::new(craft_dialogs::Wake::new(move || ctx.request_repaint()))
        };

        // Bakes cast their rays on a GPU device of their own (created on the first bake)
        #[cfg(not(target_arch = "wasm32"))]
        texturecraft_engine::bake::install_gpu_tracer(Arc::new(texturecraft_render::gpu_bake::GpuBaker::new()));
        let activity = Arc::<user_activity::UserActivity>::default();
        let device_lost = Arc::<std::sync::atomic::AtomicBool>::default();
        let (gpu, gpu_error) = match cc.wgpu_render_state.as_ref().map(|rs| gpu::init(rs, &cc.egui_ctx, activity.clone(), device_lost.clone())).transpose() {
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
            activity: activity.clone(),
            camera_glide: None,
            orbit_snap: None,
            uv_rotation_snap: None,
            uv_view_reset: false,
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
            agents: None,
            toasts: Vec::new(),
            gpu_memory: (Vec::new(), None),
            shader_compile: None,
            bake: None,
            bake_report: Default::default(),
            auto_rebake: Default::default(),
            pbr_import: None,
            resize: None,
            #[cfg(not(target_arch = "wasm32"))]
            high_poly_job: None,
            link_cooks: Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            link_imports: Vec::new(),
            thumbs: thumbs::Thumbs::with_activity(activity),
            histograms: Default::default(),
            layer_panel: layer_panel::LayerPanel::default(),
            bake_map_thumbnails: bake_mode::MapThumbnails::default(),
            live_preview: bake_mode::LivePreview::default(),
            viewport_rect: egui::Rect::NOTHING,
            hovered_texture_set: None,
            next_hovered_texture_set: None,
            rename_project_id: project_id,
            fps: 0.0,
            ui_ms: 0.0,
            profiler: profile::Profiler::default(),
            library: None,
            render: render_mode::RenderView::default(),
            last_paint_point: None,
            last_paint_uv: None,
            moving_on_model: None,
            properties_popup: None,
            layer_pick_list: None,
            properties_scroll: property_sheet::PropertiesScroll::default(),
            picking_id_color: None,
            picking_symmetry_plane: false,
            picking_color: None,
            screen_pick: None,
            eyedropper_project_id: project_id,
            #[cfg(not(target_arch = "wasm32"))]
            screen_picking: raw_window_handle::HasWindowHandle::window_handle(cc).is_ok(),
            #[cfg(target_arch = "wasm32")]
            screen_picking: false,
            render_state: cc.wgpu_render_state.clone(),
            fonts: fonts::UiFonts::default(),
            banner: None,
            title_bar: titlebar::TitleBar::default(),
            docks: docking::LiveDock::default(),
            framework_dialogs: craft_ui::dialog::DialogHost::new(),
            #[cfg(not(target_arch = "wasm32"))]
            framework_files,
            #[cfg(not(target_arch = "wasm32"))]
            framework_host: std::sync::Arc::new(framework::host().with_files(std::sync::Arc::new(framework_files_service))),
            #[cfg(target_arch = "wasm32")]
            framework_host: framework::host(),
            #[cfg(not(target_arch = "wasm32"))]
            fired_clipboard: Vec::new(),
            last_time: 0.0,
            next_autosave,
            #[cfg(not(target_arch = "wasm32"))]
            unsaved_autosave_file: None,
            #[cfg(not(target_arch = "wasm32"))]
            project_name_editor_opening: None,
            #[cfg(not(target_arch = "wasm32"))]
            autosave_notice: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            device_lost,
            #[cfg(not(target_arch = "wasm32"))]
            gpu_reset: None,
            styled: None,
            focused: true,
            #[cfg(not(target_arch = "wasm32"))]
            resources_notified: std::collections::BTreeSet::new(),
            #[cfg(not(target_arch = "wasm32"))]
            resources_project: None,
            #[cfg(not(target_arch = "wasm32"))]
            updates_rt: updates_ui::Runtime::default(),
            #[cfg(not(target_arch = "wasm32"))]
            file_dialogs: file_dialogs::FileDialogs::new(cc.egui_ctx.clone()),
            prompt_project_id: project_id,
            #[cfg(not(target_arch = "wasm32"))]
            save_job: None,
            #[cfg(not(target_arch = "wasm32"))]
            saving_for_prompt: false,
            #[cfg(not(target_arch = "wasm32"))]
            quit_after_stroke: None,
            #[cfg(not(target_arch = "wasm32"))]
            prompt_saved: false,
            bindings: keymap::Bindings::default(),
            account_project_host,
            settings_bindings: keymap::Bindings::default(),
        };

        if let Some(error) = gpu_error {
            app.toast_sticky(error);
        }

        // The test harness has no window: its file dialogs answer Cancelled, never on the desktop
        #[cfg(not(target_arch = "wasm32"))]
        if cc.winit_window().is_none() {
            app.file_dialogs.without_window();
        }
        app.ui.rename = None;
        app.ui.windows.new_project = false;
        i18n::set_language(&app.ui.prefs.language);
        app.report_ui_storage_warning();
        export_templates::load_library(&mut app, storage);

        #[cfg(not(target_arch = "wasm32"))]
        {
            // The first window of the process fixes it; a new folder applies on restart
            let _ = DATA_FOLDER.set(data_folder(&app.ui.prefs.data_folder));
            app.samples_folder = user_dir(sample_project::SAMPLES_FOLDER);

            if cc.winit_window().is_some() {
                match session_log_file::SessionLogFile::start(&crate::data_dir().join("logs")) {
                    Ok(file) => app.session_log_file = Some(file),
                    Err(error) => app.toast(format!("{}: {error}", i18n::tr("Could not create the session log")), true),
                }
            }

            // The desktop launcher can supply an already-open autosave copy
            app.detach_autosave_copy();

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

    /// Run an engine command, reporting errors as toasts. Returns the result on success.
    pub fn run(&mut self, id: &str, params: Value) -> Option<Value> {
        if self.account_project()
            && matches!(id, "file.new" | "file.open" | "file.save" | "file.saveAs" | "file.saveCopy" | "file.close" | "project.new" | "project.sample")
        {
            self.toast("Use the TextureCraft File menu for account projects.", true);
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
                    self.thumbs.forget_saved_files();
                }

                // Pending work and thumbnail snapshots belong to the old project
                if matches!(id, "file.open" | "file.new" | "file.close" | "project.new" | "project.sample") {
                    self.pbr_import = None;
                    self.resize = None;
                    #[cfg(not(target_arch = "wasm32"))]
                    self.link_imports.clear();
                    self.link_cooks.clear();
                    self.layer_panel = Default::default();
                }

                // Schedule the reset only when Painting or Baking draws a 2D view
                if id == "viewport.frame" && self.ui.layout != state::ViewLayout::Only3D && self.ui.mode != state::Mode::Rendering {
                    self.uv_view_reset = true;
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
    /// carries over into a running glide, which would otherwise put back the projection it recorded;
    /// any other command that moved the camera, or named where it should be, ends the glide, which
    /// would put the camera back or carry it on to the glide's old destination.
    pub(crate) fn settle_camera_glide(&mut self, id: &str, before: texturecraft_engine::geom::OrbitCamera) {
        if matches!(id, "camera.perspective" | "camera.orthographic") {
            if let Some(glide) = &mut self.camera_glide {
                glide.from.ortho = self.session.camera.ortho;
                glide.to.ortho = self.session.camera.ortho;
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

    pub fn toast(&mut self, text: impl Into<String>, error: bool) {
        const ERROR_SECONDS: f64 = 6.0;
        const NOTICE_SECONDS: f64 = 3.0;
        let until = self.last_time + if error { ERROR_SECONDS } else { NOTICE_SECONDS };

        self.toasts.push(Toast { text: text.into(), error, until, show_log: false, action: None, announce: false });
    }

    fn announce_latest_toast(&mut self) {
        if let Some(toast) = self.toasts.last_mut() {
            toast.announce = true;
        }
    }

    /// An error toast that stays until the user dismisses it (for a problem that persists and
    /// is reported once, like a texture set the GPU could not hold).
    pub fn toast_sticky(&mut self, text: impl Into<String>) {
        self.toasts.push(Toast { text: text.into(), error: true, until: f64::INFINITY, show_log: false, action: None, announce: false });
    }

    /// Bake texture sets in the background, one after another; invalid set indices show an error without starting anything
    pub fn start_bake(&mut self, sets: Vec<usize>) {
        self.start_bake_of(sets, None);
    }

    /// Bake `sets`: only map `only` when given, else each set's checked maps
    pub fn start_bake_of(&mut self, sets: Vec<usize>, only: Option<texturecraft_engine::core::BakedMap>) {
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
        self.session.bake_preview_begin(orders);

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
                let canceled = std::sync::Arc::clone(&job.canceled);
                let rx = spawn_worker("texturecraft-link", move || job.run());
                self.link_cooks.push(LinkCook {
                    layer,
                    project: self.session.project_id,
                    mesh: self.session.mesh_id,
                    size,
                    baked_inputs,
                    canceled,
                    values,
                    rx,
                });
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

        self.link_cooks.retain(|cook| {
            cook.project == self.session.project_id && cook.mesh == self.session.mesh_id && self.session.doc.project.locate(cook.layer).is_some()
        });
        let mut done = Vec::new();
        self.link_cooks.retain(|c| match c.rx.try_recv() {
            Err(std::sync::mpsc::TryRecvError::Empty) => true,
            Ok(result) => {
                let Some((set, _, _)) = self.session.doc.project.locate(c.layer) else {
                    return false;
                };

                // A cook for another size than the layer's picked or texture set resolution is redone
                let resized = self.session.link_size(c.layer).is_ok_and(|now| now != c.size);
                let baked = self.session.baked(set);
                let stale = resized || c.baked_inputs.iter().any(|input| !input.is_current(baked));
                done.push((c.layer, c.values.clone(), stale, result));
                false
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                done.push((c.layer, c.values.clone(), false, Err(texturecraft_engine::EngineError::Other("the MaterialCraft cook stopped".into()))));
                false
            }
        });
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
                    self.session.bake_preview_map(set_index, map);
                    return;
                }

                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
            }

            match running.receiver.try_recv() {
                Ok(Ok(output)) => {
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
                Ok(Err(error)) => {
                    // The worker's error ends the whole bake; the maps of the sets before it stay
                    self.end_failed_bake(set_index, &error.to_string());
                    return;
                }

                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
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
                let receiver = spawn_worker("texturecraft-bake", move || {
                    // The bake leaves the cores kept for the UI free
                    texturecraft_engine::formats::file_work::run_file_work(|| {
                        task.run_streaming(&worker_progress, &mut |map| {
                            worker_done.fetch_add(1, Ordering::Relaxed);
                            if sender.send(map).is_err() {
                                worker_progress.cancel();
                            }
                        })
                    })
                });

                if let Some(job) = self.bake.as_mut() {
                    job.current =
                        Some(RunningBake { set_index, progress, receiver, maps, maps_done, maps_total, finished: Default::default(), sources, painted_stroke });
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

        self.toast(text, failed);
        if let Some(toast) = self.toasts.last_mut() {
            toast.show_log = failed;
        }
    }

    /// Cancel the bake and restore the view. Keep applied sets and any eligible maps from the running set.
    pub fn cancel_bake(&mut self) {
        let Some(job) = self.bake.take() else { return };

        let mut discarded = None;
        let mut worker_failed = false;

        if let Some(mut running) = job.current {
            running.progress.cancel();
            let set_index = running.set_index;

            if job.mesh_id != self.session.mesh_id {
                discarded = Some(set_index);
            } else {
                // Collect every map the worker sent, including those the preview never took
                while let Ok(map) = running.maps.try_recv() {
                    running.finished.resolution = map.resolution;
                    running.finished.maps.insert(map.map, map.data);
                    self.session.bake_log.map_baked(set_index, map.map);
                }

                let failure = match running.receiver.try_recv() {
                    Ok(Ok(_) | Err(texturecraft_engine::EngineError::BakeCancelled)) | Err(std::sync::mpsc::TryRecvError::Empty) => None,
                    Ok(Err(error)) => Some(error.to_string()),
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(i18n::tr("The bake worker stopped").to_owned()),
                };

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
                let rx = spawn_worker("texturecraft-resize", move || {
                    #[cfg(not(target_arch = "wasm32"))]
                    if let Some((device, queue)) = gpu {
                        return resize_on_gpu(task, &worker_progress, &device, &queue);
                    }

                    task.run(&worker_progress)
                });
                self.resize = Some(ResizeJob { progress, rx, project: self.session.project_id });
            }
            Err(e) => self.toast(e.to_string(), true),
        }
    }

    /// Apply a finished resize (after any stroke in progress ends).
    fn poll_resize(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.resize else { return };

        // Nothing to resize without a project (a result that arrives after Close is dropped)
        if !self.session.project_open || self.session.project_id != job.project {
            self.resize = None;
            return;
        }

        ctx.request_repaint_after(std::time::Duration::from_millis(30));
        if self.session.stroke_active() {
            return;
        }

        let result = match job.rx.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Err(texturecraft_engine::EngineError::Other(i18n::tr("The resize worker stopped").into())),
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

/// Run `f` on a worker thread named `name`; its result arrives on the returned channel.
#[cfg(not(target_arch = "wasm32"))]
fn spawn_worker<T: Send + 'static>(name: &str, f: impl FnOnce() -> T + Send + 'static) -> std::sync::mpsc::Receiver<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new().name(name.into()).spawn(move || {
        let _ = tx.send(f());
    });
    if let Err(e) = spawned {
        // The receiver reports a stopped worker
        log::warn!("could not start {name}: {e}");
    }
    rx
}

#[cfg(target_arch = "wasm32")]
fn spawn_worker<T: Send + 'static>(_name: &str, f: impl FnOnce() -> T + Send + 'static) -> std::sync::mpsc::Receiver<T> {
    // Web builds run the work synchronously because threads are unavailable
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = tx.send(f());
    rx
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
        let path = self.autosave_path(&dir);
        let snapshot = self.session.project_snapshot();
        let reporter = self.autosave_notice.reporter(ctx);
        let spawn_reporter = self.autosave_notice.reporter(ctx);
        let target = path.clone();
        let spawned = std::thread::Builder::new().name("texturecraft-autosave".into()).spawn(move || {
            let result =
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string()).and_then(|_| reservation.save(&path, &snapshot).map_err(|error| error.to_string()));
            drop(snapshot);

            // Report while the reservation still holds off the next autosave, so results arrive in the order of the attempts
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
    /// A drag that holds the pointer reads the pointer's moves as moves of a pointer no screen edge stops
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        // First, before anything uses the GPU: a driver reset saves the project for the host to restart with
        #[cfg(not(target_arch = "wasm32"))]
        if self.gpu_was_reset() {
            return;
        }

        self.poll_paint_release(ctx);
        self.paint_release.order_input(raw_input, ctx, self.session.project_id);
        self.before_input(ctx);
        pointer_lock::rewrite(ctx, raw_input);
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
        self.layer_panel.set_user_active(user_active);

        let style = (self.ui.prefs.brightness, self.ui.prefs.accent);
        if self.styled != Some(style) {
            theme::apply(ctx, style.0, style.1);
            self.styled = Some(style);
        }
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
            self.session.depth_device = if self.ui.prefs.gpu_compositing { self.gpu.as_ref().and_then(gpu::GpuLink::depth_device) } else { None };
            preview_device::set(if self.ui.prefs.gpu_compositing { self.gpu.as_ref().and_then(gpu::GpuLink::composite_device) } else { None });

            // A preview that failed on the GPU stays empty (no CPU preview stands in): say why
            for error in preview_device::take_errors() {
                let text = i18n::trf("GPU error: {error}", &[("error", &error)]);
                if !self.toasts.iter().any(|toast| toast.text == text) {
                    self.toast(text, true);
                }
            }

            // Flattening runs on the GPU unless the GPU is turned off or composites nothing
            self.session.flatten_device = if self.ui.prefs.gpu_compositing { self.gpu.as_ref().and_then(gpu::GpuLink::flatten_device) } else { None };
        }
        if !self.paint_release.blocks_project_requests() {
            control::poll(self, ctx);
        }
        shelf_updates::tick(self, ctx);
        #[cfg(not(target_arch = "wasm32"))]
        if !self.paint_release.blocks_project_requests() {
            self.run_file_dialog_answers();
        }
        web_files::poll(self);
        let dropped = ctx.input(|input| input.raw.dropped_files.clone());

        // A folder, a zip or several PBR maps dropped together open the PBR import dialog
        #[cfg(not(target_arch = "wasm32"))]
        let consumed = if !dropped.is_empty() {
            let paths: Vec<std::path::PathBuf> = dropped.iter().map(|file| file.path().to_path_buf()).collect();
            pbr_import::dropped(self, &paths)
        } else {
            Vec::new()
        };
        #[cfg(target_arch = "wasm32")]
        let consumed: Vec<usize> = Vec::new();
        for (index, file) in dropped.iter().enumerate() {
            if consumed.binary_search(&index).is_err() {
                web_files::dropped(self, ctx, file);
            }
        }
        self.poll_bake(ctx);
        self.bake_map_thumbnails.retain_mesh(self.session.mesh_id);
        bake_mode::poll_live_preview(self, ctx);
        auto_rebake::poll(self, ctx);
        self.poll_resize(ctx);
        #[cfg(not(target_arch = "wasm32"))]
        self.poll_high_poly_job(ctx);
        self.poll_link_cooks(ctx);
        #[cfg(not(target_arch = "wasm32"))]
        self.poll_link_imports(ctx);
        if self.thumbs.sync_project_previews(&self.session) {
            self.ui.windows.generator_preview = None;
            generator_point_pick::set(ctx, None);
        }

        self.properties_scroll.sync(&self.session);

        // The library shelf rescans when the window comes back (MaterialCraft may have sent a material)
        let focused = ctx.input(|input| input.viewport().focused).unwrap_or(true);
        if focused && !self.focused {
            self.library = None;

            // Files may have been edited in another app meanwhile
            #[cfg(not(target_arch = "wasm32"))]
            resources_updater::check_files(self);
        }
        self.focused = focused;
        #[cfg(not(target_arch = "wasm32"))]
        resources_updater::follow_project(self);

        let scale = self.ui.prefs.ui_scale.clamp(*UI_SCALE_APPLIED.start(), *UI_SCALE_APPLIED.end());
        if (ctx.zoom_factor() - scale).abs() > SAME_ZOOM_TOLERANCE {
            ctx.set_zoom_factor(scale);
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.poll_save(ctx);
            self.autosave(ctx, now);
            autosave_notice::poll(self);
        }
        i18n::set_language(&self.ui.prefs.language);
        self.bindings.sync(&self.ui.keymap, craft_keymap::egui::platform(ctx));
        #[cfg(target_arch = "wasm32")]
        {
            self.bindings.sync_captured();
            web_files::sync_unsaved(self);
        }
        self.fonts.update(ctx, i18n::current().code, self.ui.windows.settings);
        #[cfg(not(target_arch = "wasm32"))]
        updates_ui::tick(self, ctx);

        menus::shortcuts(self, ctx);
        #[cfg(not(target_arch = "wasm32"))]
        {
            if let Some((events, held)) = self.paint_release.take_replayed_shortcuts(self.session.project_id) {
                menus::dispatch_forwarded_shortcuts(self, ctx, events, held);
            }
            let events = std::mem::take(&mut self.fired_clipboard);
            menus::forwarded_shortcuts(self, ctx, events, egui::Modifiers::NONE);
        }
        screen_pick::sync(self, ctx);
        move_on_model::end_when_gone(self, ctx);

        // The Path tool's curve repaints (a preview while placed) as its points, brush or material change
        if let Err(error) = self.session.path_live() {
            self.session.cancel_path();
            self.toast(error.to_string(), true);
        }
        profile::drive(self, ctx);
        self.toasts.retain(|toast| toast.until > now);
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

        if !self.ui.hide_ui {
            titlebar::show(self, ui);
            banner(self, ui);
            toolbar::status_bar(self, ui);
            toolbar::tool_shelf(self, ui);
            self.ui.sync_mode_dock();
            if self.ui.mode != state::Mode::Baking && self.ui.toolbar_docks {
                toolbar::rail(self, ui);
            }
        }

        let hide_ui = self.ui.hide_ui;
        let tokens = theme::Tokens::get(&ctx);

        // Layer and effect IDs can repeat in a replacement project
        if self.rename_project_id != self.session.project_id {
            self.ui.rename = None;
            self.rename_project_id = self.session.project_id;
        }

        // The dock keeps the cards' gutter from the bars and rails around it
        let panel_frame = if hide_ui { egui::Frame::NONE.fill(tokens.viewport) } else { egui::Frame::NONE.fill(tokens.chrome).inner_margin(theme::GUTTER) };
        egui::CentralPanel::default().frame(panel_frame).show(ui, |ui| {
            if hide_ui {
                viewport::central(self, ui);
            } else {
                docking::show(self, ui);
            }
        });
        dock::finish_hidden_effect_rename(self);

        let hovered_texture_set = self.next_hovered_texture_set.take();
        if self.hovered_texture_set != hovered_texture_set {
            self.hovered_texture_set = hovered_texture_set;
            ctx.request_repaint();
        }

        windows::show(self, &ctx);

        // After every drop target has said whether it takes the dragged asset
        shelf_drag_ghost::show(&ctx);

        // Finish after the dock and windows have requested their thumbnails
        self.layer_panel.end(&ctx, &self.session);

        #[cfg(not(target_arch = "wasm32"))]
        updates_ui::show(self, &ctx);
        self.framework_dialogs.run(ui);
        toasts(self, &ctx);
        #[cfg(not(target_arch = "wasm32"))]
        self.file_dialogs.show_pending(frame);
        #[cfg(not(target_arch = "wasm32"))]
        self.framework_files.pump(Some(&*frame));

        // Last, so no widget's pointer replaces it: an armed eyedropper is the pointer over the whole window
        if self.picking_color.is_some() {
            screen_pick::paint_cursor(&ctx, None, screen_pick::SwatchColor::shown(&ctx));
        }
        pointer_lock::settle(&ctx);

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
            #[cfg(not(target_arch = "wasm32"))]
            self.run_file_dialog_answers();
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

/// Where large temporary files go (cooked material maps, MaterialCraft hand-offs): `work` in the
/// chosen local cache directory, else in the app's default cache folder
#[cfg(not(target_arch = "wasm32"))]
pub fn work_cache_folder(pref: &str) -> std::path::PathBuf {
    let chosen = std::path::Path::new(pref.trim());
    let cache = if chosen.is_absolute() { chosen.to_path_buf() } else { default_cache_folder() };
    cache.join("work")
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
        craft_update::Paths::per_user(UPDATE_APP.id).map_or_else(|_| data_dir().join("cache"), |paths| paths.cache)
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

/// The dismissable notice under the menu bar.
fn banner(app: &mut TextureCraftApp, ui: &mut egui::Ui) {
    let Some(text) = app.banner else { return };
    let tk = theme::Tokens::get(ui.ctx());
    egui::Panel::top("banner").show_separator_line(false).frame(egui::Frame::NONE.fill(tk.row_selected).inner_margin(egui::Margin::symmetric(10, 5))).show(
        ui,
        |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(egui_phosphor::regular::INFO).color(tk.accent));

                // Leave room for the banner's dismiss button
                let width = (ui.available_width() - 28.0).max(80.0);
                ui.allocate_ui_with_layout(egui::vec2(width, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.add(egui::Label::new(egui::RichText::new(i18n::tr(text)).color(tk.text_strong)).wrap());
                });
                if widgets::icon_button(ui, egui_phosphor::regular::X, i18n::tr("Dismiss"), false, 18.0).clicked() {
                    app.banner = None;
                }
            });
        },
    );
}

fn toasts(app: &mut TextureCraftApp, ctx: &egui::Context) {
    if app.toasts.is_empty() {
        return;
    }

    // Repaint while a toast has a deadline
    if app.toasts.iter().any(|t| t.until.is_finite()) {
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
    }

    let tk = theme::Tokens::get(ctx);
    let mut dismissed = None;
    let mut show_log = false;
    let mut clicked_action = None;

    // Limit toast dimensions so the dismiss button stays visible
    let screen = ctx.content_rect().size();
    let max_width = (screen.x - 52.0).clamp(120.0, 360.0);
    let max_text_height = (screen.y * 0.35).clamp(48.0, 220.0);

    egui::Area::new(egui::Id::unique("toasts")).anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-16.0, -36.0)).show(ctx, |ui| {
        for (i, t) in app.toasts.iter().enumerate() {
            egui::Frame::NONE
                .fill(tk.panel)
                .stroke(egui::Stroke::new(1.0, if t.error { tk.danger } else { tk.accent }))
                .corner_radius(crate::theme::CARD_RADIUS)
                .shadow(ui.visuals().popup_shadow)
                .inner_margin(egui::Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.set_max_width(max_width);
                    let sticky = t.until.is_infinite();
                    ui.horizontal_top(|ui| {
                        // The text wraps in the width the dismiss button leaves
                        let width = if sticky { max_width - 28.0 } else { max_width };
                        ui.allocate_ui_with_layout(egui::vec2(width, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                            egui::ScrollArea::vertical().id_salt(("toast", i)).max_height(max_text_height).show(ui, |ui| {
                                ui.set_max_width(width);
                                let message = ui.add(egui::Label::new(egui::RichText::new(&t.text).color(tk.text_strong)).wrap());
                                if t.announce || t.action.is_some() {
                                    ui.ctx().accesskit_node_builder(message.id, |node| node.set_live(egui::accesskit::Live::Polite));
                                }
                            });
                            if t.show_log && ui.link(i18n::tr("Open Log")).clicked() {
                                show_log = true;
                                dismissed = Some(i);
                            }
                            if let Some(action) = t.action {
                                let button = ui.button(i18n::tr(action.label()));
                                button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, i18n::tr(action.accessible_name())));
                                if button.clicked() {
                                    clicked_action = Some(action);
                                    dismissed = Some(i);
                                }
                            }
                        });
                        if sticky && widgets::icon_button(ui, egui_phosphor::regular::X, i18n::tr("Dismiss"), false, 18.0).clicked() {
                            dismissed = Some(i);
                        }
                    });
                });
            ui.add_space(4.0);
        }
    });

    if let Some(i) = dismissed.filter(|i| *i < app.toasts.len()) {
        app.toasts.remove(i);
    }

    if show_log {
        app.ui.log_channel = log_panel::LogChannel::General;
        crate::rail_popup::open(app, crate::docking::Panel::Log);
    }

    if let Some(action) = clicked_action {
        action.run(app);
    }
}
