//! One integration-test executable avoids linking the same dependencies for every feature.
//! Keep feature tests in their own modules.

mod agent_requests;
mod alpha_parameters;
mod alpha_slot;
mod anchor_point;
mod app_smoke;
mod auto_rebake;
mod bake_job_mesh;
mod bake_labels;
mod bake_live_preview;
mod bake_mode;
mod bake_presets;
mod bake_preview;
mod bake_reset_menus;
mod bake_set_selection;
mod bake_sync;
mod baker_row_icons;
mod baking_log;
mod brush_cursor_2d;
mod brush_drag;
mod brush_section_reset;
mod camera_views;
mod clone_source_view;
mod close_unsaved;
mod color_selection_editor;
mod compare_mask_rows;
mod control_states;
mod display_environment;
mod display_panel;
mod display_post_effects;
mod effect_rows;
mod effect_sliders;
mod empty_menus;
mod empty_start;
mod export_file_types;
mod export_map_overrides;
mod export_materialx;
mod export_overrides;
mod export_progress;
mod export_settings;
mod export_shader_parameters;
mod export_template_guards;
mod export_usd_asset;
mod file_dialogs;
mod fill_channel_image;
mod fill_material_rows;
mod fill_projection_rows;
mod fill_support;
mod fill_symmetry_rows;
mod filter_picker;
mod flatpak_updates;
mod folder_properties;
mod frame_selection;
mod generator_bake_note;
mod generator_panel;
mod generator_picker;
mod help_menu_664;
mod high_poly_loading;
mod history_panel;
mod import_resources;
mod inactive_set_hint;
mod instance_properties;
mod layer_blending_options;
mod layer_clipboard;
mod layer_multi_select;
mod layer_rename;
mod layer_toolbar;
mod layers_panel;
mod levels_editor;
mod list_panels;
mod log_panel_680;
mod mask_export;
mod mask_fill_rows;
mod mask_paint_grayscale;
mod mask_value_swap;
mod menu_states;
mod modal_dialogs;
mod named_layouts;
mod nav_buttons;
mod new_project_baked_maps;
mod new_project_window;
mod output_templates;
mod paint_tool_tabs;
mod panel_header;
mod path_in_view;
mod pbr_import;
mod pen_pressure;
mod polygon_fill;
mod popup_press_close;
mod project_config;
mod project_loading;
mod projection_gizmo_cancel;
mod properties_lists;
mod properties_popup;
mod properties_scroll;
mod rail;
mod rename_anchor;
mod render_placeholder;
mod reset_ui;
mod resources_updater;
mod sample_project;
mod settings_window;
mod shader_panel;
mod shelf_drop;
mod shelf_hover_preview;
mod shelf_menu;
mod shelf_panel;
mod shelf_second;
mod shelf_updates;
mod shift_lines_2d;
mod shift_lines_3d;
mod shortcut_keys;
mod shortcut_list;
mod side_panels;
mod skew_paint;
mod snapped_lines;
mod source_picker;
mod split_divider;
mod temp_dir;
mod template_invert;
mod templates_681;
mod tool_availability;
mod tool_material;
mod tool_page_edits;
mod tool_settings_saved;
mod toolbar;
mod user_smart_mask;
mod view2d_navigation;
mod view2d_tiles;
mod view_mode_picker;
mod viewport_focus;
mod window_menu_684;
mod zoom_axis;

mod filter_card;
mod filter_colour;
mod filter_gradient;
mod filter_inputs;
mod filter_light;
mod filter_shape;
mod filter_simple;
mod filter_stylize;
mod filter_support;
mod filter_transform;
mod stencil;
mod symmetry;
mod symmetry_2d;
mod tile_generator_panel;

/// eframe's in-memory storage, shared by the tests that save and restore the UI state
#[path = "../../src/ui_state_store/memory_storage.rs"]
mod memory_storage;

use craft::theme::variant::Tone;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use texturecraft_ui_egui::TextureCraftApp;

/// The notices the window shows now, oldest first: each message and whether it reports a failure. Read after a step,
/// so the pass that posted them has run.
pub(crate) fn notices(h: &Harness<'_, TextureCraftApp>) -> Vec<(String, bool)> {
    craft::ui::runtime::toast::snapshot(&h.ctx)
        .into_iter()
        .map(|(_, card)| {
            // The notice center puts a posted notice's text in the title
            let text = card.toast.title.as_ref().unwrap_or(&card.toast.message).as_str().to_owned();
            (text, card.toast.tone == Tone::Bad)
        })
        .collect()
}

/// The 2D view as its pane draws it now: the saved view, whose zoom is in fit units of whatever pane shows it, placed
/// in the 2D canvas's rect. Its zoom is screen points per texel.
pub(crate) fn uv_view_on_screen(h: &Harness<'_, TextureCraftApp>) -> craft::behavior::CanvasView {
    let rect = h.get_by_role_and_label(egui::accesskit::Role::Canvas, "2D view").rect();
    let app = h.state();
    let atlas = app.session.doc.project.texture_sets[app.session.ts()].size();
    app.ui.uv_view.into_view(rect, atlas)
}

/// Whether a row's accessible name `label` is the row `name`: the name alone, or followed by the row's second line
/// (a layer row's kind and effect count), which the list joins with ", "
pub(crate) fn names_row(label: &str, name: &str) -> bool {
    label.strip_prefix(name).is_some_and(|rest| rest.is_empty() || rest.starts_with(", "))
}

/// The shown grid tile named `name`: the name alone, or followed by what its badges say (", Favorite"), which the
/// grid joins with ", "
pub(crate) fn query_shelf_tile<'h>(h: &'h Harness<'_, TextureCraftApp>, name: &'h str) -> Option<egui_kittest::Node<'h>> {
    h.query_all(
        egui_kittest::kittest::by()
            .predicate(move |node| node.role() == egui::accesskit::Role::ListItem && node.label().is_some_and(|label| names_row(&label, name))),
    )
    .next()
}

/// [`query_shelf_tile`], which must be shown
pub(crate) fn shelf_tile<'h>(h: &'h Harness<'_, TextureCraftApp>, name: &'h str) -> egui_kittest::Node<'h> {
    query_shelf_tile(h, name).unwrap_or_else(|| panic!("no tile {name}"))
}

/// The Layers panel's row (a layer, a folder or an effect) named `name`: its tree item, not the label and eye cells
/// that carry the same name
pub(crate) fn layer_row<'h>(h: &'h Harness<'_, TextureCraftApp>, name: &'h str) -> egui_kittest::Node<'h> {
    h.get_by(move |node| node.role() == egui::accesskit::Role::TreeItem && node.label().is_some_and(|label| names_row(&label, name)))
}

/// The Layers panel's row named `name`, `None` while no row shows it
pub(crate) fn query_layer_row<'h>(h: &'h Harness<'_, TextureCraftApp>, name: &'h str) -> Option<egui_kittest::Node<'h>> {
    h.query_by(move |node| node.role() == egui::accesskit::Role::TreeItem && node.label().is_some_and(|label| names_row(&label, name)))
}

/// Window of the Properties tests: tall enough that a whole sheet shows without scrolling
const PROPERTIES_WINDOW: egui::Vec2 = egui::vec2(1600.0, 1400.0);

// Small texture and bake sizes keep the sample session fast; the panels don't depend on them
const TEXTURE_RESOLUTION: u32 = 256;
const BAKE_RESOLUTION: u32 = 64;

/// One frame at 60 Hz, so timed steps run as on a common display
const FRAME_SECONDS: f32 = 1.0 / 60.0;

/// Frames for the first layout and fonts to settle
const STARTUP_FRAMES: usize = 4;

/// Frames for a click or key to reach the panels and its change to show
const SETTLE_FRAMES: usize = 3;

/// Frames between the moves of a drag, and between a press and its release
const DRAG_STEP_FRAMES: usize = 2;

/// How far in from a slider track's ends a drag's points stay, so they land on the track
const SLIDER_END_INSET: f32 = 5.0;

/// Frames for an input that redraws Properties (another selection, source or operator) to show
const REDRAW_FRAMES: usize = 4;

/// One wheel notch over the view, in points
const WHEEL_NOTCH: f32 = 60.0;

/// Maximum frames to wait for a test condition
const STEP_UNTIL_FRAMES: usize = 4000;
/// Time to yield to background workers between frames
const STEP_UNTIL_PAUSE: std::time::Duration = std::time::Duration::from_millis(2);

/// Step frames until `done` holds, up to a generous limit
fn step_until(harness: &mut Harness<'_, TextureCraftApp>, expected_event: &str, done: impl Fn(&TextureCraftApp) -> bool) {
    for _ in 0..STEP_UNTIL_FRAMES {
        harness.run_steps(1);
        if done(harness.state()) {
            return;
        }

        std::thread::sleep(STEP_UNTIL_PAUSE);
    }
    panic!("{expected_event} did not happen");
}

/// Presses and releases the primary button at `at` without moving, as a pointer click does
fn click_at(harness: &mut Harness<'_, TextureCraftApp>, at: egui::Pos2) {
    harness.hover_at(at);
    for pressed in [true, false] {
        harness.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
        harness.run_steps(1);
    }

    harness.run_steps(SETTLE_FRAMES);
}

/// A double click at `at`: each click's press and release in one frame and the two clicks in consecutive frames, so
/// they fall within the double-click time. `Harness::event` would run each queued event in a frame of its own, a whole
/// step apart, which spreads two clicks past it.
fn double_click_at(harness: &mut Harness<'_, TextureCraftApp>, at: egui::Pos2) {
    harness.hover_at(at);
    harness.run_steps(1);
    for _ in 0..2 {
        for pressed in [true, false] {
            harness.input_mut().events.push(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        harness.run_steps(1);
    }
    harness.run_steps(SETTLE_FRAMES);
}

/// Shows a panel of the dock's icon column (History, Log) in the column's flyout, as its Window ▸ Views item `view`
/// does
fn show_rail_panel(harness: &mut Harness<'_, TextureCraftApp>, view: &str, panel: texturecraft_ui_egui::docking::Panel) {
    let ctx = harness.ctx.clone();
    texturecraft_ui_egui::menus::invoke(harness.state_mut(), &ctx, view);
    harness.run_steps(SETTLE_FRAMES);
    assert_eq!(harness.state().ui.flyout, Some(panel), "{view} shows its panel in the flyout");
}

/// The Log's rows that show `line` ("[Source] message"): a row is named by its visible line, then the level the list adds
fn log_rows<'h>(harness: &'h Harness<'_, TextureCraftApp>, line: &str) -> Vec<egui_kittest::Node<'h>> {
    let named = format!("{line}, ");
    harness.query_all(egui_kittest::kittest::by().predicate(move |node| node.label().is_some_and(|label| label.starts_with(&named)))).collect()
}

/// Clicks the middle of the widget with `role` and `label` through the pointer
fn click_widget(harness: &mut Harness<'_, TextureCraftApp>, role: egui::Role, label: &str) {
    let at = harness.get_by_role_and_label(role, label).rect().center();
    click_at(harness, at);
}
