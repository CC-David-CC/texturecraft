//! Floating windows and the dockable History panel

use egui::{RichText, Ui, vec2};
use serde_json::json;

use crate::TextureCraftApp;
#[cfg(not(target_arch = "wasm32"))]
use crate::file_dialogs::{Bound, FileDialog};
use crate::i18n::{tr, tr_history, trf};
#[cfg(not(target_arch = "wasm32"))]
use crate::state::Mode;
use crate::theme::Tokens;
use crate::widgets::primary_button;

pub fn show(app: &mut TextureCraftApp, ctx: &egui::Context) {
    crate::new_project_advanced::show(app, ctx);
    about(app, ctx);
    if app.ui.windows.guide {
        dialog(ctx, "workspace_guide", tr("Documentation..."), &mut app.ui.windows.guide).show(ctx, |ui| {
            ui.heading("TextureCraft");
            ui.label(tr("Create a project with a built-in mesh or import a model with UV coordinates."));
            ui.label(tr("In Painting mode, select a paint layer, choose a brush and paint directly on the model. Use the 2D view to inspect its texture."));
            ui.label(tr("Save the project to keep the mesh, layers and paint. Open the saved project from Files to continue editing."));
            ui.label(tr("Use Export textures to write the finished maps. The Shortcuts list in Help shows the current keyboard bindings."));
        });
    }
    crate::settings_window::show(app, ctx);
    #[cfg(not(target_arch = "wasm32"))]
    {
        crate::project_config::show(app, ctx);
        crate::import_resources::show(app, ctx);
        crate::resources_updater::show(app, ctx);
    }
    crate::keymap::window(app, ctx);
    crate::export_window::show(app, ctx);
    crate::mesh_export_options::show(app, ctx);
    #[cfg(target_arch = "wasm32")]
    export_mesh(app, ctx);
    crate::pbr_import::window(app, ctx);
    unsaved(app, ctx);
    reset_ui(app, ctx);
    crate::named_layouts::show(app, ctx);
    crate::generator_preview_window::show(app, ctx);
}

/// Window ▸ Reset UI asks first: Escape closes the question, Enter answers Reset.
pub(crate) fn reset_ui_keys(app: &mut TextureCraftApp, input: &mut egui::InputState, nothing_focused: bool) {
    if input.consume_key(egui::Modifiers::NONE, egui::Key::Escape) {
        app.ui.windows.confirm_reset_ui = false;
    } else if nothing_focused && input.consume_key(egui::Modifiers::NONE, egui::Key::Enter) {
        app.ui.reset_ui();
        app.ui.windows.confirm_reset_ui = false;
    }
}

fn reset_ui(app: &mut TextureCraftApp, ctx: &egui::Context) {
    if !app.ui.windows.confirm_reset_ui {
        return;
    }

    let mut open = true;
    let (mut reset, mut cancel) = (false, false);
    dialog(ctx, "reset_ui", tr("Reset UI"), &mut open).show(ctx, |ui| {
        ui.label(tr("Reset the panels, view settings and interface language to their defaults? Other preferences and shortcuts stay."));
        ui.add_space(8.0);

        // One row keeps the window to its contents; a bare right-to-left layout fills the screen height
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                reset = ui.add(primary_button(ui, tr("Reset"))).clicked();
                cancel = ui.button(tr("Cancel")).clicked();
            });
        });
    });

    if reset {
        app.ui.reset_ui();
    }
    if reset || cancel || !open {
        app.ui.windows.confirm_reset_ui = false;
    }
}

fn discard_replaced_prompt(app: &mut TextureCraftApp) {
    if app.prompt_project_id == app.session.project_id {
        return;
    }

    app.prompt_project_id = app.session.project_id;
    app.ui.windows.unsaved = None;
    #[cfg(not(target_arch = "wasm32"))]
    {
        app.saving_for_prompt = false;
        app.prompt_saved = false;
    }
}

/// Hold `then` (quitting, opening or closing a project) behind the unsaved-changes dialog when
/// the project has unsaved changes; false when it can go ahead now.
pub(crate) fn ask_to_save(app: &mut TextureCraftApp, then: crate::state::Unsaved) -> bool {
    discard_replaced_prompt(app);
    if app.session.modified {
        app.ui.windows.unsaved = Some(then);
    }

    app.session.modified
}

/// The close decision, which the runtime asks for when the root window was asked to close (it runs in `logic`,
/// also while the window is minimized): a close with unsaved changes waits on the dialog (`true`), and the runtime
/// brings the window back so it can be answered. A close nothing holds open goes ahead through the platform's own
/// quit.
pub(crate) fn close_requested(app: &mut TextureCraftApp) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    if app.paint_release.pending() {
        app.quit_after_stroke = Some(app.session.project_id);
        return true;
    }

    // An open stroke may contain unsaved changes
    if app.session.stroke_active()
        && let Err(error) = app.session.end_stroke()
    {
        app.toast(error.to_string(), true);
    }

    let prompted = ask_to_save(app, crate::state::Unsaved::Quit);
    #[cfg(not(target_arch = "wasm32"))]
    if app.hold_close_for_save() {
        return true;
    }

    prompted
}

/// Quitting, opening or closing a project with unsaved changes asks whether to save them first
/// (in the browser, Save downloads the project).
fn unsaved(app: &mut TextureCraftApp, ctx: &egui::Context) {
    use crate::state::Unsaved;

    discard_replaced_prompt(app);
    let Some(pending) = app.ui.windows.unsaved.clone() else { return };

    #[cfg(not(target_arch = "wasm32"))]
    let (waiting_for_save, saved_by_dialog) = (app.saving_for_prompt || app.save_job.is_some(), std::mem::take(&mut app.prompt_saved));
    #[cfg(target_arch = "wasm32")]
    let (waiting_for_save, saved_by_dialog) = (false, false);

    let mut open = true;
    let mut save_first = None;
    let mut cancel = false;
    let question_args: [(&str, &dyn std::fmt::Display); 1] = [("name", &app.session.doc.project.name)];
    let question = if pending == Unsaved::Quit {
        trf("Save the changes to {name} before closing?", &question_args)
    } else {
        trf("Save the changes to {name} first?", &question_args)
    };
    dialog(ctx, "unsaved", tr("Unsaved Changes"), &mut open).show(ctx, |ui| {
        ui.label(question);
        ui.add_space(8.0);

        // One row keeps the window to its contents; a bare right-to-left layout fills the screen height
        ui.horizontal(|ui| {
            // The prompt waits for its path picker or any active save
            ui.add_enabled_ui(!waiting_for_save, |ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(primary_button(ui, tr("Save"))).clicked() {
                        save_first = Some(true);
                    }
                    if ui.button(tr("Don't save")).clicked() {
                        save_first = Some(false);
                    }
                    if ui.button(tr("Cancel")).clicked() {
                        cancel = true;
                    }
                });
            });
        });
    });
    if !open || cancel {
        app.ui.windows.unsaved = None;
        #[cfg(not(target_arch = "wasm32"))]
        {
            app.saving_for_prompt = false;
            if pending == Unsaved::Quit {
                app.cancel_close_after_save();
            }
        }
    }

    let discard_after_create = matches!(pending, Unsaved::CreateProject(_)) && save_first == Some(false) && app.session.modified;
    match save_first {
        Some(true) => {
            #[cfg(not(target_arch = "wasm32"))]
            {
                app.saving_for_prompt = true;
                file_action(app, ctx, "file.save");
                return;
            }
            #[cfg(target_arch = "wasm32")]
            file_action(app, ctx, "file.save");
        }
        // Going ahead anyway: the changes are let go
        Some(false) => app.session.modified = false,
        None if saved_by_dialog => {}
        None => return,
    }

    // A canceled or failed save keeps the project and this dialog open
    if app.session.modified {
        return;
    }

    app.ui.windows.unsaved = None;
    match pending {
        Unsaved::Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
        Unsaved::Command(id) => crate::menus::invoke(app, ctx, &id),
        Unsaved::CreateProject(opening_id) => {
            if !crate::new_project_advanced::finish_create(app, opening_id) && discard_after_create {
                app.session.modified = true;
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        Unsaved::Open(path) => open_path(app, &path),
        Unsaved::Load(name, bytes) => crate::web_files::load(app, &name, std::sync::Arc::unwrap_or_clone(bytes)),
    }
}

/// A titled tool window; `id` keeps its place across UI languages.
pub(crate) fn window<'a>(id: &str, title: &str, open: &'a mut bool) -> egui::Window<'a> {
    egui::Window::new(RichText::new(title).font(crate::theme::semibold(13.0)).strong())
        .id(egui::Id::unique(id))
        .open(open)
        .resizable(true)
        .collapsible(false)
        .default_width(300.0)
}

/// A movable, resizable dialog, initially centered; `id` keeps its place across UI languages.
pub(crate) fn dialog<'a>(ctx: &egui::Context, id: &str, title: &str, open: &'a mut bool) -> egui::Window<'a> {
    egui::Window::new(title.to_owned())
        .id(egui::Id::unique(id))
        .open(open)
        .collapsible(false)
        .resizable(true)
        .default_height(0.0)
        .default_pos(ctx.content_rect().center())
        .pivot(egui::Align2::CENTER_CENTER)
}

/// Keep form controls clear of the scrollbar even when its floating handle expands.
pub(crate) fn dialog_scroll_margin(ui: &egui::Ui) -> egui::Margin {
    let scroll = &ui.spacing().scroll;
    let mut margin = scroll.content_margin;
    let clearance = (scroll.bar_width + ui.spacing().item_spacing.x).ceil() as i8;
    if ui.style().right_to_left {
        margin.left = margin.left.max(clearance);
    } else {
        margin.right = margin.right.max(clearance);
    }
    margin
}

/// The height of one History row
const HISTORY_ROW_HEIGHT: f32 = 21.0;
/// Where a History row's name starts, from the panel's left edge
const HISTORY_NAME_LEFT: f32 = 12.0;
const HISTORY_NAME_SIZE: f32 = 12.0;
/// The current step's outline sits inside the row: a little air at the left, less before the scrollbar
const HISTORY_MARK_INSET_LEFT: f32 = 4.0;
const HISTORY_MARK_INSET_RIGHT: f32 = 3.0;

/// The History panel body (a dock tab): one row per step, the current one outlined
pub(crate) fn history(app: &mut TextureCraftApp, ui: &mut Ui) {
    let tokens = Tokens::get(ui.ctx());
    let done = app.session.iter_history_labels();
    let undone = app.session.iter_redo_labels();
    let done_count = done.len();
    let total_rows = 1 + done_count + undone.len();

    // Follow document steps and moved panels while leaving tool changes alone
    let history_key = Some((ui.make_persistent_id("history"), app.session.steps_added(), done_count, undone.len()));

    // Preserve visibility during a resize if the user was already viewing the current step
    let height = ui.available_height();
    let shrunk = app.ui.history_view.is_some_and(|(previous_height, was_in_view)| was_in_view && height < previous_height);
    let follow = app.ui.history_shown != history_key || shrunk;
    app.ui.history_shown = history_key;

    // A click on a step goes back (or forward) to it: steps to undo, or to redo when negative
    let mut jump = 0i64;

    // Update the returned offset immediately so each frame of a dragged resize sees the previous reveal
    let area = egui::ScrollArea::vertical().id_salt("history").auto_shrink([false, false]).animated(false).vertical_scroll_bar_label(tr("History scrollbar"));
    let current_row_top = done_count as f32 * HISTORY_ROW_HEIGHT;
    let list = crate::log_panel::panel_rows(ui, area, HISTORY_ROW_HEIGHT, total_rows, |ui, range| {
        if follow {
            let top = ui.max_rect().top() + current_row_top - range.start as f32 * HISTORY_ROW_HEIGHT;
            let current = egui::Rect::from_x_y_ranges(ui.max_rect().x_range(), top..=top + HISTORY_ROW_HEIGHT);
            ui.scroll_to_rect_animation(current, None, egui::style::ScrollAnimation::none());
        }

        let labels = std::iter::once(None).chain(done.map(|label| Some((label, false)))).chain(undone.map(|label| Some((label, true))));
        for (row, label) in labels.enumerate().skip(range.start).take(range.len()) {
            let (name, color) = history_row_name(label, &tokens);
            let steps = done_count as i64 - row as i64;

            if history_row(ui, &tokens, &name, color, steps == 0).on_hover_text(tr("Return to this step")).clicked() {
                // Point history is consumed before the document rows shown here
                jump = if steps >= 0 {
                    app.session.history_undo_steps(steps as usize) as i64
                } else {
                    -(app.session.history_redo_steps((-steps) as usize) as i64)
                };
            }
        }
    });

    let current_top_in_view = current_row_top - list.state.clamped_offset().y;
    let current_in_view = current_top_in_view < list.inner_rect.height() && current_top_in_view + HISTORY_ROW_HEIGHT > 0.0;
    app.ui.history_view = Some((height, current_in_view));

    if jump > 0 {
        app.run("edit.undo", json!({ "steps": jump }));
    } else if jump < 0 {
        app.run("edit.redo", json!({ "steps": -jump }));
    }
}

/// The name and colour of a History row, with no step label for the opened project
fn history_row_name(step: Option<(&str, bool)>, tokens: &Tokens) -> (String, egui::Color32) {
    let Some((label, undone)) = step else { return (tr("Project opened").to_owned(), tokens.text_dim) };

    let translated = tr_history(label);
    if undone { (trf("{action} (undone)", &[("action", &translated)]), tokens.text_dim) } else { (translated, tokens.text) }
}

/// One History row across the panel: a band under the pointer, the current step outlined
fn history_row(ui: &mut Ui, tokens: &Tokens, name: &str, color: egui::Color32, current: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), HISTORY_ROW_HEIGHT), egui::Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, current, name));
    crate::log_panel::reveal_focused_row(ui, &response, rect);
    if !ui.is_rect_visible(rect) {
        return response;
    }

    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    if current {
        let mark = egui::Rect::from_min_max(rect.min + vec2(HISTORY_MARK_INSET_LEFT, 0.0), rect.max - vec2(HISTORY_MARK_INSET_RIGHT, 0.0));
        painter.rect(mark, 0.0, tokens.field, egui::Stroke::new(1.0, tokens.accent), egui::StrokeKind::Inside);
    } else if response.hovered() {
        painter.rect_filled(rect, 0.0, tokens.row);
    }

    // Inset both text edges equally from the current-step outline
    let room = rect.width() - HISTORY_NAME_LEFT - HISTORY_MARK_INSET_RIGHT - (HISTORY_NAME_LEFT - HISTORY_MARK_INSET_LEFT);
    let mut job = egui::text::LayoutJob::simple_singleline(name.to_owned(), egui::FontId::proportional(HISTORY_NAME_SIZE), color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(room.max(0.0));
    let shown = painter.layout_job(job);
    painter.galley(egui::pos2(rect.left() + HISTORY_NAME_LEFT, rect.center().y - shown.size().y / 2.0), shown, color);
    if response.has_focus() {
        crate::property_sheet::paint_focus_outline(&painter, rect, tokens.text_strong);
    }
    response
}

/// Browser File › Export Mesh: pick the download format
#[cfg(target_arch = "wasm32")]
fn export_mesh(app: &mut TextureCraftApp, ctx: &egui::Context) {
    let formats = [
        ("glb", "glTF binary (.glb)", tr("Textures embedded; for game engines and most viewers")),
        ("usdz", "USDZ (.usdz)", tr("Textures packaged; for USD tools and AR Quick Look")),
        ("obj", "Wavefront OBJ (.obj)", tr("Geometry and UVs only")),
    ];
    if !app.ui.windows.export_mesh {
        return;
    }

    let mut open = true;
    let mut picked = None;
    dialog(ctx, "export_mesh", tr("Export Mesh"), &mut open).show(ctx, |ui| {
        ui.label(crate::theme::caption(tr("Download as")));
        for (extension, label, hint) in formats {
            if ui.add_sized(vec2(220.0, ui.spacing().interact_size.y), egui::Button::new(label)).on_hover_text(hint).clicked() {
                picked = Some(extension);
            }
        }
    });

    if let Some(extension) = picked {
        crate::web_files::export_mesh(app, extension);
        open = false;
    }
    app.ui.windows.export_mesh = open;
}

fn about(app: &mut TextureCraftApp, ctx: &egui::Context) {
    let tk = Tokens::get(ctx);
    let mut open = app.ui.windows.about;
    let name = crate::os_window::name();
    // A Nightly window names its channel in the title too; the stable title keeps its translations.
    let title = if name == "TextureCraft" { tr("About TextureCraft").to_owned() } else { trf("About {app}", &[("app", &name)]) };
    dialog(ctx, "about", &title, &mut open).show(ctx, |ui| {
        ui.vertical_centered(|ui| {
            ui.label(RichText::new(name).size(22.0).strong().color(tk.text_strong));
            ui.label(trf("Version {version}", &[("version", &crate::os_window::display_version())]));
            ui.add_space(6.0);
            ui.label(tr("3D texture painting: layers, masks, smart materials, mesh map baking and export."));
            ui.label(tr("Free and open source (MIT OR Apache-2.0), written in Rust."));
            if !app.account_project() {
                ui.add_space(6.0);
                ui.hyperlink_to(tr("Join the ArtCraft community on Discord"), "https://discord.gg/artcraft");
                ui.hyperlink_to("getartcraft.com/apps/texturecraft", "https://getartcraft.com/apps/texturecraft");
            }
            ui.add_space(6.0);
            ui.label(RichText::new(tr("Made by the ArtCraft team and community.")).color(tk.text_dim));
        });
    });
    app.ui.windows.about = open;
}

/// Render the session log as text, preserving each entry's occurrence time, severity and source.
pub(crate) fn log_text(entries: &[texturecraft_engine::LogEntry]) -> String {
    use std::fmt::Write as _;

    const UTC_FORMAT: &str = "%Y-%m-%dT%H:%M:%S%.6fZ";
    let mut text = String::from("TextureCraft log, exported ");
    let _ = chrono::Utc::now().naive_utc().format(UTC_FORMAT).write_to(&mut text);
    text.push('\n');

    for entry in entries {
        let timestamp = entry.time.naive_utc().format(UTC_FORMAT);
        for line in entry.message.split('\n') {
            text.push('[');
            let _ = timestamp.write_to(&mut text);
            let _ = writeln!(text, "] {:5} [{}] {line}", entry.level.as_str(), entry.source);
        }
    }

    text
}

/// Open the current run's log in the desktop's text-file handler.
pub(crate) fn show_log(app: &mut TextureCraftApp, _ctx: &egui::Context) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let result = match app.session_log_file.as_mut() {
            Some(file) => file.sync(app.session.log_id, &app.session.log).map(|()| file.path.clone()),
            None => Err(std::io::Error::other(tr("No session log file is available"))),
        };
        match result.and_then(|path| app.file_dialogs.show_folder(&path)) {
            Ok(()) => {}
            Err(error) => app.toast(trf("Could not open the log: {error}", &[("error", &error)]), true),
        }
    }
    #[cfg(target_arch = "wasm32")]
    export_log(app);
}

/// Help ▸ Export log...: saves the whole log to a text file chosen in a save dialog.
pub(crate) fn export_log(app: &mut TextureCraftApp) {
    let text = log_text(app.session.log.entries());
    #[cfg(not(target_arch = "wasm32"))]
    let text = if let Some(file) = &mut app.session_log_file {
        match file.sync(app.session.log_id, &app.session.log).and_then(|()| file.text()) {
            Ok(lines) => format!("{}{lines}", log_text(&[])),
            Err(error) => {
                app.toast(trf("Could not export the log: {error}", &[("error", &error)]), true);
                return;
            }
        }
    } else {
        text
    };
    let backend = app.render_state.as_ref().map(|state| format!("{:?}", state.adapter.get_info().backend)).unwrap_or_else(|| "CPU".into());
    let name =
        format!("Log_TextureCraft_{}_{}_{}_{}.txt", env!("CARGO_PKG_VERSION"), chrono::Utc::now().format("%Y-%m-%d_%H-%M-%S"), std::env::consts::OS, backend);
    #[cfg(not(target_arch = "wasm32"))]
    app.ask_file(FileDialog::save().filter(tr("Text file"), &["txt"]).file_name(&name), Bound::App, move |app, paths| {
        let Some(path) = paths.first() else { return };
        match std::fs::write(path, &text) {
            Ok(()) => app.toast(trf("Exported the log to {path}", &[("path", &path.display().to_string())]), false),
            Err(e) => app.toast(trf("Could not export the log: {error}", &[("error", &e.to_string())]), true),
        }
    });
    #[cfg(target_arch = "wasm32")]
    match crate::web_files::download(&name, text.as_bytes()) {
        Ok(()) => app.toast(tr("Exported the log"), false),
        Err(e) => app.toast(trf("Could not export the log: {error}", &[("error", &e)]), true),
    }
}

// ---------------------------------------------------------------------------------------------
// Files (wired to texturecraft-formats once it lands)

pub fn file_dialogs_available() -> bool {
    cfg!(not(target_arch = "wasm32"))
}

/// Remember a project path in File ▸ Recent projects.
pub fn remember(app: &mut TextureCraftApp, path: &str) {
    app.ui.recent.retain(|p| p != path);
    app.ui.recent.insert(0, path.to_string());
    app.ui.trim_recent();
}

/// Start a save picker in its library folder when available.
#[cfg(not(target_arch = "wasm32"))]
fn in_save_folder(app: &mut TextureCraftApp, dialog: FileDialog, dir: std::path::PathBuf) -> FileDialog {
    // Native pickers need an existing initial folder, but a different destination can still be writable
    match std::fs::create_dir_all(&dir) {
        Ok(()) => dialog.directory(dir),
        Err(error) => {
            app.session.log.warn(texturecraft_engine::log::LIBRARY_SOURCE, format!("Cannot open save folder {}: {error}", dir.display()));
            dialog
        }
    }
}

/// Window › Save UI Layout › Painting / Rendering / Baking mode: the panels, windows and view
/// settings as that mode shows them, as a JSON file.
#[cfg(not(target_arch = "wasm32"))]
pub fn save_layout(app: &mut TextureCraftApp, mode: crate::state::Mode) {
    let dir = crate::user_dir("layouts");
    let name = match mode {
        Mode::Painting => "painting-mode.json",
        Mode::Rendering => "rendering-mode.json",
        Mode::Baking => "baking-mode.json",
    };
    let dialog = in_save_folder(app, FileDialog::save().file_name(name).filter(tr("UI layout"), &["json"]), dir);
    app.ask_file(dialog, Bound::App, move |app, paths| {
        let Some(path) = paths.first() else { return };

        let layout = crate::mode_layout::ModeLayout::of(&app.ui, mode);
        let result = serde_json::to_vec_pretty(&layout)
            .map_err(|error| error.to_string())
            .and_then(|bytes| texturecraft_engine::formats::write_atomic(path, &bytes).map_err(|error| error.to_string()))
            .map(|_| trf("Saved UI layout {path}", &[("path", &path.display())]));
        match result {
            Ok(msg) => app.toast(msg, false),
            Err(e) => app.toast(trf("UI layout: {error}", &[("error", &e)]), true),
        }
    });
}

/// Window › Load UI Layout: read a layout file saved by Save UI Layout.
#[cfg(not(target_arch = "wasm32"))]
pub fn load_layout(app: &mut TextureCraftApp) {
    let dir = crate::user_dir("layouts");
    let dialog = FileDialog::open().title(tr("Select a UI layout file.")).filter(tr("UI layout"), &["json"]).directory(dir);
    app.ask_file(dialog, Bound::App, move |app, paths| {
        let Some(path) = paths.first() else { return };
        let result = std::fs::read(path).map_err(|e| e.to_string()).and_then(|bytes| crate::mode_layout::ModeLayout::read(&bytes)).map(|layout| {
            layout.apply(&mut app.ui);
            trf("Loaded UI layout {path}", &[("path", &path.display())])
        });
        match result {
            Ok(msg) => app.toast(msg, false),
            Err(e) => app.toast(trf("UI layout: {error}", &[("error", &e)]), true),
        }
    });
}

#[cfg(not(target_arch = "wasm32"))]
/// The template name a chosen file name stands for: only a trailing ".json" is dropped, so
/// "Metal v1.2" stays whole
pub(crate) fn template_name_of(file_name: &str) -> &str {
    match file_name.len().checked_sub(5) {
        Some(at) if file_name.is_char_boundary(at) && file_name[at..].eq_ignore_ascii_case(".json") => &file_name[..at],
        _ => file_name,
    }
}

/// File > More save options > Save as template...: the project's settings as a template in the
/// user templates folder. It saves without a confirmation and shows up in New project at once.
#[cfg(not(target_arch = "wasm32"))]
pub fn save_as_template(app: &mut TextureCraftApp) {
    let dir = app.session.templates.dir.clone().unwrap_or_else(|| crate::user_dir("templates"));
    let dialog = in_save_folder(app, FileDialog::save().title(tr("Save template")).filter(tr("Project template"), &["json"]), dir);
    app.ask_file(dialog, Bound::Project, |app, paths| {
        let Some(path) = paths.first() else { return };

        let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
            app.toast(tr("The template file name must be valid text"), true);
            return;
        };

        let name = template_name_of(file_name);
        let path = if name == file_name { path.with_file_name(format!("{file_name}.json")) } else { path.clone() };
        if let Some(path) = path.to_str() {
            app.run("project.template.save", json!({"name": name, "path": path}));
        } else {
            app.toast(tr("The template path must be valid text"), true);
        }
    });
}

#[cfg(target_arch = "wasm32")]
pub fn save_as_template(app: &mut TextureCraftApp) {
    app.toast(tr("Saving templates to files is available in the desktop app"), false);
}

/// The browser has no file paths; layouts persist with the rest of the UI state.
#[cfg(target_arch = "wasm32")]
pub fn save_layout(app: &mut TextureCraftApp, _mode: crate::state::Mode) {
    app.toast(tr("Saving UI layouts to files is available in the desktop app"), false);
}

#[cfg(target_arch = "wasm32")]
pub fn load_layout(app: &mut TextureCraftApp) {
    app.toast(tr("Saving UI layouts to files is available in the desktop app"), false);
}

/// The extension of MaterialX documents (`file.importMaterialX`)
#[cfg(not(target_arch = "wasm32"))]
pub(crate) const MATERIALX_EXT: &str = "mtlx";

/// Add the MaterialX material at `path` as a layer, logging what it could not read. Returns whether it was added.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn import_materialx(app: &mut TextureCraftApp, path: &str) -> bool {
    let Some(result) = app.run("file.importMaterialX", json!({"path": path})) else { return false };

    let name = result["material"].as_str().unwrap_or_default();
    for warning in result["warnings"].as_array().into_iter().flatten().filter_map(serde_json::Value::as_str) {
        app.session.log.warn(texturecraft_engine::log::LIBRARY_SOURCE, format!("MaterialX {name}: {warning}"));
    }
    app.toast(trf("Imported {name}", &[("name", &name)]), false);
    app.ui.dock.focus(crate::docking::Panel::Layers);
    true
}

/// File menu actions that need dialogs. Returns true when handled.
#[cfg(not(target_arch = "wasm32"))]
pub fn file_action(app: &mut TextureCraftApp, _ctx: &egui::Context, id: &str) -> bool {
    match id {
        "file.open" => {
            let dialog = FileDialog::open().filter(tr("TextureCraft project or mesh"), crate::web_files::OPEN_EXTS);
            app.ask_file(dialog, Bound::App, open_picked);
            true
        }
        "project.sample" => {
            let dialog = FileDialog::open().title(tr("Open Sample Project")).filter(tr("TextureCraft project"), &[texturecraft_engine::core::PROJECT_EXT]);
            let dialog = match crate::sample_project::install(&app.samples_folder) {
                Ok(()) => dialog.directory(app.samples_folder.clone()),
                Err(error) => {
                    app.toast(trf("Could not prepare the sample project: {error}", &[("error", &error)]), true);
                    dialog
                }
            };
            app.ask_file(dialog, Bound::App, open_picked);
            true
        }
        "file.save" | "file.saveAs" => {
            if id == "file.save"
                && let Some(path) = app.session.path.clone()
            {
                if !app.start_save(&path, true, app.saving_for_prompt, false) {
                    app.saving_for_prompt = false;
                }
            } else {
                ask_save_project(app, "file.saveAs");
            }
            true
        }
        "file.saveCopy" => {
            ask_save_project(app, "file.saveCopy");
            true
        }
        "material.load" => {
            app.ask_file(FileDialog::open_many().filter(tr("Materials"), crate::web_files::MATERIAL_EXTS), Bound::Project, |app, paths| {
                for path in paths {
                    app.run("material.load", json!({"path": path.display().to_string()}));
                }
            });
            true
        }
        "file.importResources" | "resource.import" => {
            crate::import_resources::open(app);
            true
        }
        "file.importMaterialX" => {
            app.ask_file(FileDialog::open().filter(tr("MaterialX materials"), &[MATERIALX_EXT]), Bound::Project, |app, paths| {
                if let Some(path) = paths.first() {
                    import_materialx(app, &path.display().to_string());
                }
            });
            true
        }
        "file.importPbrFolder" => {
            crate::pbr_import::pick(app);
            true
        }
        "file.exportMesh" => {
            let name = format!("{}.obj", texturecraft_engine::formats::export::sanitize_file_stem(&app.session.doc.project.name));
            let dialog = FileDialog::save()
                .filter(tr("Wavefront OBJ with MTL, textures alongside"), &["obj"])
                .filter(tr("glTF binary with textures"), &["glb"])
                .filter(tr("USDZ with textures"), &["usdz"])
                .filter(tr("USD text, textures alongside"), &["usda"])
                .filter(tr("USD binary, textures alongside"), &["usdc"])
                .file_name(name);
            app.ask_file(dialog, Bound::Project, |app, paths| {
                if let Some(path) = paths.first()
                    && let Some(result) =
                        app.run("file.exportMesh", json!({"path": path.display().to_string(), "recomputeNormals": app.ui.mesh_recompute_normals}))
                {
                    let saved_path = result["path"].as_str().unwrap_or_default();
                    app.toast(trf("Exported mesh to {path}", &[("path", &saved_path)]), false);
                }
            });
            true
        }
        "file.reimportMesh" => {
            // Ask for a replacement only when the mesh source is missing
            if let Some(path) = app.session.remembered_mesh_path().map(str::to_string) {
                reimport_mesh(app, path);
                return true;
            }

            let dialog = FileDialog::open().filter(tr("3D meshes"), &texturecraft_engine::formats::mesh_import::MESH_EXTENSIONS);
            app.ask_file(dialog, Bound::Project, |app, paths| {
                if let Some(path) = paths.first() {
                    reimport_mesh(app, path.display().to_string());
                }
            });
            true
        }
        _ => false,
    }
}

/// Opens the project or mesh a file dialog picked
#[cfg(not(target_arch = "wasm32"))]
fn open_picked(app: &mut TextureCraftApp, paths: Vec<std::path::PathBuf>) {
    if let Some(path) = paths.first() {
        open_path(app, &path.display().to_string());
    }
}

/// Asks where to save the project and starts the save with the answer. Each caller is its own dialog
/// request, so Save As and Save a Copy queue separately.
#[cfg(not(target_arch = "wasm32"))]
#[track_caller]
fn ask_save_project(app: &mut TextureCraftApp, cmd: &'static str) {
    let name = crate::web_files::project_file_name(app);
    let dialog = FileDialog::save().filter(tr("TextureCraft project"), &[texturecraft_engine::core::PROJECT_EXT]).file_name(name);

    // Saving a copy cannot satisfy the unsaved-changes prompt
    let for_prompt = app.saving_for_prompt && cmd == "file.saveAs";
    let project_id = app.session.project_id;
    let asked = app.ask_file(dialog, Bound::Project, move |app, paths| {
        let for_prompt = for_prompt && app.saving_for_prompt && app.session.project_id == project_id;
        let started = paths.first().is_some_and(|p| app.start_save(&p.display().to_string(), cmd != "file.saveCopy", for_prompt, true));

        // A canceled picker or failed start lets the prompt retry
        if for_prompt && !started {
            app.saving_for_prompt = false;
        }
    });

    // Keep the buttons usable if the picker was already queued
    if for_prompt && !asked {
        app.saving_for_prompt = false;
    }
}

/// Reimport the mesh; painted strokes follow the surface when the new mesh's UVs differ.
#[cfg(not(target_arch = "wasm32"))]
fn reimport_mesh(app: &mut TextureCraftApp, path: String) {
    app.run("file.reimportMesh", json!({"path": path, "preserveStrokes": true}));
}

/// Open a project or mesh by path (menus, Recent projects, drag and drop).
#[cfg(not(target_arch = "wasm32"))]
pub fn open_path(app: &mut TextureCraftApp, path: &str) {
    #[cfg(not(target_arch = "wasm32"))]
    if ask_to_save(app, crate::state::Unsaved::Open(path.into())) {
        return;
    }

    if app.run("file.open", json!({"path": path})).is_some() {
        remember(app, path);
        app.ui.mode = Mode::Painting;
    }
}

/// In the browser, Open and Import use the file picker and Save downloads the project.
#[cfg(target_arch = "wasm32")]
pub fn file_action(app: &mut TextureCraftApp, ctx: &egui::Context, id: &str) -> bool {
    match id {
        "file.open" => crate::web_files::open(ctx),
        "project.sample" => crate::web_files::open_sample_project(ctx),
        "file.importResources" | "resource.import" => crate::web_files::import_images(ctx),
        "material.load" => crate::web_files::import_material(ctx),
        "file.save" | "file.saveAs" | "file.saveCopy" => crate::web_files::save_project(app),
        "file.exportMesh" => app.ui.windows.export_mesh = true,
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_template_name_keeps_dots_and_loses_only_json() {
        assert_eq!(super::template_name_of("Metal v1.2.json"), "Metal v1.2");
        assert_eq!(super::template_name_of("Metal v1.2"), "Metal v1.2");
        assert_eq!(super::template_name_of("wood.2k.JSON"), "wood.2k");
        assert_eq!(super::template_name_of("plain"), "plain");
    }

    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT as _, Queryable as _};

    use super::*;
    use crate::state::Unsaved;

    fn harness() -> Harness<'static, TextureCraftApp> {
        let session = texturecraft_engine::sample_session(256, 64).unwrap();
        let mut h = Harness::builder()
            .with_size(vec2(1600.0, 960.0))
            .with_context_setup(crate::framework::install_headless)
            .build_eframe(|cc| TextureCraftApp::new(cc, session));

        // Match English labels independently of the system locale
        h.state_mut().ui.prefs.language = "en".into();
        h.run_steps(2);
        h
    }

    #[test]
    fn account_file_menu_preserves_the_dirty_project_until_the_host_acts() {
        use std::{cell::RefCell, rc::Rc};

        use crate::AccountProjectRequest as Request;

        let context = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(context.clone());
        let session =
            texturecraft_engine::Session::new_project("Painted", texturecraft_engine::geom::primitives::cube(1.0), "builtin:cube", None, 128).unwrap();
        let project = session.project_id;
        let requests = Rc::new(RefCell::new(Vec::new()));
        let received = requests.clone();
        let mut app = TextureCraftApp::new_for_account(&cc, session, move |request| {
            received.borrow_mut().push(request);
            Ok(())
        });
        app.run("layer.add.paint", json!({"name": "Account paint layer"})).unwrap();
        for command in ["file.open", "file.save", "file.saveAs", "project.sample", "file.close"] {
            crate::menus::invoke(&mut app, &context, command);
        }
        assert_eq!(*requests.borrow(), [Request::Open, Request::Save, Request::SaveAs, Request::Sample, Request::Close]);
        assert!(app.run("file.close", json!({})).is_none());
        assert_eq!(app.session.project_id, project);
        assert!(app.session.modified && app.session.path.is_none());
        assert!(app.ui.windows.unsaved.is_none());
    }

    #[test]
    fn feedback_export_scroll_reaches_the_last_set_with_the_footer_visible() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut harness = harness();
        let project = &mut harness.state_mut().session.doc.project;
        for index in 1..40 {
            project.texture_sets.push(texturecraft_engine::core::TextureSet::new(format!("Export set {index}"), index, 32));
        }
        let last_index = project.texture_sets.len() - 1;
        harness.state_mut().ui.windows.export = true;
        harness.run_steps(5);
        let footer = harness.get_by_role_and_label(egui::Role::Button, "Reset all").rect();
        let first = harness.get_by_role_and_label(egui::Role::Button, "Export set 1");
        first.hover();
        harness.run_steps(2);

        harness.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, -2000.0),
            modifiers: egui::Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
        });
        harness.run_steps(15);
        let last = harness.get_by_role_and_label(egui::Role::Button, "Export set 39");
        last.click();
        harness.run_steps(4);

        assert_eq!(harness.state().ui.export.page, Some(last_index), "the last texture set is clickable after scrolling");
        let footer_after = harness.get_by_role_and_label(egui::Role::Button, "Reset all").rect();
        assert_eq!(footer_after, footer, "scrolling keeps the footer in place");
        assert!(footer_after.bottom() < 960.0, "the footer is inside the window");

        if let Some(directory) = std::env::var_os("TC_UI_SNAPSHOTS") {
            let path = std::path::PathBuf::from(directory).join("export-texture-set-scroll.png");
            harness.render().unwrap().save(path).unwrap();
        }
    }

    #[test]
    fn a_canceled_save_dialog_does_not_answer_the_prompt() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();
        let app = h.state_mut();
        app.file_dialogs.set_override(Some(Box::new(|_| crate::file_dialogs::Answer::Cancelled)));
        app.ui.windows.unsaved = Some(Unsaved::Quit);

        // A script saved the project while the dialog was open
        app.session.modified = false;
        app.saving_for_prompt = true;
        ask_save_project(app, "file.saveAs");
        h.run_steps(3);
        assert_eq!(h.state().ui.windows.unsaved, Some(Unsaved::Quit), "the prompt still waits for an answer");
    }

    #[test]
    fn the_prompts_buttons_wait_for_its_save_dialog() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();
        let app = h.state_mut();
        app.ui.windows.unsaved = Some(Unsaved::Quit);
        app.session.modified = true;
        h.run_steps(2);
        for label in ["Save", "Don't save", "Cancel"] {
            assert!(!h.get_by_label(label).accesskit_node().is_disabled(), "{label} answers while no dialog is open");
        }
        h.state_mut().saving_for_prompt = true;
        h.run_steps(2);
        for label in ["Save", "Don't save", "Cancel"] {
            assert!(h.get_by_label(label).accesskit_node().is_disabled(), "{label} waits for the Save dialog");
        }
    }

    #[test]
    fn a_save_a_copy_answer_does_not_end_the_prompts_wait() {
        // The harness draws the UI, and the i18n tests switch the process-wide language to ones its fonts cannot draw
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();
        let app = h.state_mut();
        app.file_dialogs.set_override(Some(Box::new(|_| crate::file_dialogs::Answer::Cancelled)));
        app.saving_for_prompt = true;
        ask_save_project(app, "file.saveCopy");
        h.run_steps(3);
        assert!(h.state().saving_for_prompt, "only the prompt's own Save As ends the wait");
    }

    #[test]
    fn a_save_as_already_on_its_way_ends_the_prompts_wait() {
        // The harness draws the UI, and the i18n tests switch the process-wide language to ones its fonts cannot draw
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();
        let app = h.state_mut();

        // One call site, as File › Save As and the prompt's Save share one
        for waiting in [false, true] {
            app.saving_for_prompt = waiting;
            ask_save_project(app, "file.saveAs");
        }
        assert_eq!(app.file_dialogs.pending(), 1);
        assert!(!app.saving_for_prompt, "the prompt's buttons work again");
    }

    /// A change that lands after the Save dialog saved (a bake finishing that frame) keeps the
    /// question open with buttons that still answer.
    #[test]
    fn a_change_after_the_dialog_saved_leaves_the_prompt_usable() {
        // The harness keeps the process-wide language at English while this asserts on labels
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut h = harness();
        let app = h.state_mut();
        app.ui.windows.unsaved = Some(Unsaved::Quit);
        app.session.modified = true;
        app.prompt_saved = true;
        h.run_steps(2);
        assert_eq!(h.state().ui.windows.unsaved, Some(Unsaved::Quit), "the project has unsaved changes again");
        assert!(!h.state().saving_for_prompt);
        h.get_by_label("Cancel").click();
        h.run_steps(2);
        assert!(h.state().ui.windows.unsaved.is_none());
    }

    /// The History panel runs each step name through the translator (skipped when this build
    /// embeds no catalog that translates "Remove layer"; `i18n` tests cover the template matching)
    #[test]
    fn history_rows_are_shown_in_the_interface_language() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(code) = crate::i18n::LANGUAGES.iter().map(|l| l.code).find(|code| {
            crate::i18n::set_language(code);
            *code != "en" && crate::i18n::tr("Remove layer") != "Remove layer"
        }) else {
            crate::i18n::set_language("en");
            return;
        };

        let translated = crate::i18n::tr("Remove layer").to_string();
        let mut h = harness();
        {
            let app = h.state_mut();
            let layer = app.session.selected_layer().unwrap();
            texturecraft_engine::execute(&mut app.session, "layer.remove", &json!({"layer": layer.0})).unwrap();
            app.ui.dock.focus(crate::docking::Panel::History);
            app.ui.prefs.language = code.into();
        }
        h.run_steps(4);
        let shown = h.query_all_by_label(&translated).count();
        let untranslated = h.query_all_by_label("Remove layer").count();
        h.state_mut().ui.prefs.language = "en".into();
        h.run_steps(4);
        assert!(shown > 0 && untranslated == 0, "{code}: translated rows {shown}, English rows {untranslated}");
        assert!(h.query_all_by_label("Remove layer").count() > 0);
    }
}

#[cfg(test)]
mod log_export_tests {
    use super::*;

    #[test]
    fn log_text_keeps_distinct_recorded_times_and_levels() {
        use texturecraft_engine::{LogEntry, LogLevel};

        let entries = [
            LogEntry {
                time: chrono::DateTime::from_timestamp(1_709_164_799, 0).unwrap(),
                source: "Importer".into(),
                level: LogLevel::Info,
                message: "Loaded".into(),
            },
            LogEntry {
                time: chrono::DateTime::from_timestamp(1_709_164_800, 0).unwrap(),
                source: "Library agent".into(),
                level: LogLevel::Warning,
                message: "Skipped".into(),
            },
        ];

        let text = log_text(&entries);

        assert_eq!(
            text.lines().skip(1).collect::<Vec<_>>(),
            ["[2024-02-28T23:59:59.000000Z] INFO  [Importer] Loaded", "[2024-02-29T00:00:00.000000Z] WARN  [Library agent] Skipped"]
        );
    }
}
