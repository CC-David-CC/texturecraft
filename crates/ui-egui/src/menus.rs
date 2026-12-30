//! The menu catalog, the menu bar built from it, the app-scope command states and the commands the runtime fires.
//! The catalog follows the menu layout of a standard texture-painting workflow, with stable ids; an item is live when
//! the engine (or the shell, for `ui.*` and the window shell's ids) implements its id. The same catalog drives
//! `docs/parity.md`, the keymap's catalog and `ui.menu.list`.

// PLAN: `crates/ui-egui/Cargo.toml` (not in this set's Files table) needs the `craft` facade with its `menu` feature,
// in place of a direct `craft-menu` dependency; the owner of the manifest (hub-lib) adds it.
use craft::menu::{ItemState, Menu, MenuBar, MenuBarUi, Node, apply_keymap, apply_state};
use craft::ui::contract::BodyCx;
use craft::ui::runtime::commands::{self, ChromeCommand, CommandRef, CommandSet, CommandState, CommandStates, FirePhase, FireSource, Fired};
use craft::ui::runtime::windows::{WindowAction, WindowHost};
use serde_json::{Value, json};
use texturecraft_engine::Tool;
use texturecraft_engine::brush_ranges::{MAX_BRUSH_SIZE, MIN_BRUSH_SIZE};

use crate::TextureCraftApp;
use crate::i18n::tr;
use crate::state::{Mode, ViewLayout};

#[cfg(any(target_os = "macos", test))]
pub(crate) mod native;

/// One catalog entry. `label == "-"` is a separator; `sub` names a submenu group; an empty `menu` is a command with no
/// menu item, which a button or a panel scope runs.
#[derive(Clone, Copy, Debug)]
pub struct Item {
    pub menu: &'static str,
    pub sub: Option<&'static str>,
    pub label: &'static str,
    pub id: &'static str,
    pub shortcut: Option<&'static str>,
    /// The panel scope whose instance runs the item's keys; `None` is the app scope.
    pub scope: Option<&'static str>,
    /// The longer hover text of the command: a button bound to it shows it beside the label.
    pub hint: Option<&'static str>,
}

impl Item {
    /// The item's keys work only inside an instance of `scope`, where `shortcut` wins over an app-scope binding of the
    /// same chord.
    const fn in_scope(self, scope: &'static str, shortcut: &'static str) -> Item {
        Item { scope: Some(scope), shortcut: Some(shortcut), ..self }
    }

    /// The hover text a button bound to the command shows beside its label.
    const fn hint(self, hint: &'static str) -> Item {
        Item { hint: Some(hint), ..self }
    }
}

const fn it(menu: &'static str, label: &'static str, id: &'static str, shortcut: Option<&'static str>) -> Item {
    Item { menu, sub: None, label, id, shortcut, scope: None, hint: None }
}

const fn sub(menu: &'static str, sub: &'static str, label: &'static str, id: &'static str, shortcut: Option<&'static str>) -> Item {
    Item { menu, sub: Some(sub), label, id, shortcut, scope: None, hint: None }
}

const fn sep(menu: &'static str) -> Item {
    Item { menu, sub: None, label: "-", id: "", shortcut: None, scope: None, hint: None }
}

/// A catalog command with no menu item: a button or a panel scope runs it, and the keymap lists it, so its label and
/// its keys come from the one catalog.
const fn command(label: &'static str, id: &'static str) -> Item {
    Item { menu: "", sub: None, label, id, shortcut: None, scope: None, hint: None }
}

pub const TOP: [&str; 6] = ["File", "Edit", "Mode", "Window", "Viewport", "Help"];

/// The command scope of the Output templates tab; its container is an instance of it, so F2 there renames a template
/// instead of switching the view layout.
pub const TEMPLATES_SCOPE: &str = "exportTemplates";

/// The window shell's command that shows or hides every panel of the window.
const TOGGLE_PANELS: &str = "window.toggle_panels";
/// Opens a recent project; its `path` parameter names it. Each Recent Projects row carries its own path.
const RECENT_OPEN: &str = "ui.recent.open";
/// The prefix of the Export window's commands.
const EXPORT_COMMANDS: &str = "ui.export.";

/// Whether `id` is a command of the Export window.
pub(crate) fn is_export_command(id: &str) -> bool {
    id.starts_with(EXPORT_COMMANDS)
}

/// The menu catalog (the target menu tree with our ids), then the commands without a menu item.
pub const CATALOG: &[Item] = &[
    it("File", "New Project", "ui.newProject", Some("Ctrl+N")),
    it("File", "Open", "file.open", Some("Ctrl+O")),
    sub("File", "Recent Projects", "Clear", "ui.recent.clear", None),
    sep("File"),
    it("File", "Open Sample Project", "project.sample", None),
    sep("File"),
    it("File", "Close", "file.close", Some(texturecraft_engine::file_cmds::close_shortcut(cfg!(target_os = "macos")))),
    sep("File"),
    it("File", "Save", "file.save", Some("Ctrl+S")),
    it("File", "Save As", "file.saveAs", None),
    sub("File", "More Save Options", "Save As Template", "ui.saveAsTemplate", None),
    sub("File", "More Save Options", "Save and Reduce File Size", "ui.saveReduced", None),
    sub("File", "More Save Options", "Save As Copy", "file.saveCopy", None),
    it("File", "Remove Unused Resources", "file.removeUnused", None),
    sep("File"),
    it("File", "Import Resources", "resource.import", None),
    it("File", "Export Textures...", "ui.export", Some("Ctrl+Shift+E")),
    it("File", "Export Mesh...", "file.exportMesh", None),
    sep("File"),
    it("File", "Quit", "ui.quit", Some(crate::keymap::quit_shortcut(cfg!(target_os = "macos")))),
    it("Edit", "Undo", "edit.undo", Some("Ctrl+Z")),
    it("Edit", "Redo", "edit.redo", Some("Ctrl+Y")),
    it("Edit", "Project Configuration", "ui.projectConfig", None),
    it("Edit", "Reimport Mesh", "file.reimportMesh", None),
    it("Edit", "Settings", "ui.settings", None),
    it("Mode", "Bake Mesh Maps", "ui.mode.bake", Some("F8")),
    it("Mode", "Painting", "ui.mode.paint", Some("F9")),
    it("Mode", "Rendering", "ui.mode.render", Some("F10")).hint("Rendering (path traced)"),
    sub("Window", "Views", "Assets", "ui.view.assets", None),
    sub("Window", "Views", "Baking Log", "ui.view.bakingLog", None),
    sub("Window", "Views", "Common Settings", "ui.view.bakeSettings", None),
    sub("Window", "Views", "Display Settings", "ui.view.display", None),
    sub("Window", "Views", "Export", "ui.view.export", None),
    sub("Window", "Views", "History", "ui.view.history", None),
    sub("Window", "Views", "Layers", "ui.view.layers", None),
    sub("Window", "Views", "Log", "ui.view.log", None),
    sub("Window", "Views", "Mesh Map Bakers", "ui.view.meshMapBakers", None),
    sub("Window", "Views", "Mesh Map Settings", "ui.view.bakeMaps", None),
    sub("Window", "Views", "Properties", "ui.view.properties", None),
    sub("Window", "Views", "Renderer Settings", "ui.view.renderer", None),
    sub("Window", "Views", "Shader Settings", "ui.view.shader", None),
    sub("Window", "Views", "Texture Set List", "ui.view.textureSetList", None),
    sub("Window", "Views", "Texture Set Settings", "ui.view.textureSetSettings", None),
    sub("Window", "Toolbars", "Docks", "ui.toolbar.docks", None),
    sub("Window", "Toolbars", "Tools", "ui.toolbar.tools", None),
    sep("Window"),
    sub("Window", "Save UI Layout", "Painting Mode", "ui.layout.save.painting", None),
    sub("Window", "Save UI Layout", "Rendering Mode", "ui.layout.save.rendering", None),
    sub("Window", "Save UI Layout", "Baking Mode", "ui.layout.save.baking", None),
    it("Window", "Load UI Layout", "ui.layout.load", None),
    sep("Window"),
    it("Window", "Hide UI", TOGGLE_PANELS, Some("Tab")),
    it("Window", "Reset UI", "ui.resetUi", None),
    it("Viewport", "Display Material", "viewport.displayMaterial", Some("M")),
    it("Viewport", "Display Next Channel", "viewport.nextChannel", Some("C")),
    it("Viewport", "Display Previous Channel", "viewport.previousChannel", Some("Shift+C")),
    it("Viewport", "Display Next Mesh Map", "viewport.nextMeshMap", Some("B")),
    it("Viewport", "Display Previous Mesh Map", "viewport.previousMeshMap", Some("Shift+B")),
    sep("Viewport"),
    it("Viewport", "Show Entire Mesh/Path", "viewport.frame", Some("F")),
    sep("Viewport"),
    it("Viewport", "Enable Quick Mask", "viewport.quickMask", None),
    it("Viewport", "Edit Quick Mask", "viewport.quickMask.edit", None),
    it("Viewport", "Invert Quick Mask", "viewport.quickMask.invert", Some("I")),
    it("Help", "Release Notes", "ui.help.releaseNotes", None),
    it("Help", "Documentation", "ui.help.docs", None),
    it("Help", "Shortcuts List", "ui.help.shortcuts", None),
    sep("Help"),
    it("Help", "Discord", "ui.help.discord", None),
    it("Help", "Report a Bug", "ui.help.bug", None),
    it("Help", "Show Log", "ui.help.showLog", None),
    it("Help", "Export Log", "ui.help.exportLog", None),
    sep("Help"),
    #[cfg(not(target_arch = "wasm32"))]
    it("Help", "Check for Updates", "ui.help.checkForUpdates", None),
    it("Help", "About TextureCraft", "ui.about", None),
    // PLAN: chrome-w7's `keymap::catalog()` reads `Item::hint` as the command's description, which buttons show as tooltip
    command("Include all", "ui.export.includeAll").hint("Select every texture set, UV tile and output map"),
    command("Open output directory", "ui.export.openOutputDirectory"),
    command("Reset to default", "ui.export.resetParameters"),
    // `keymap::catalog()` builds this command in its panel scope; the templates tab's container is its instance.
    command("Rename", "ui.export.renameTemplate").in_scope(TEMPLATES_SCOPE, "F2"),
];

/// Ids of the window shell's commands, which the shell handles as it does the `ui.` ids.
const SHELL_IDS: [&str; 1] = [TOGGLE_PANELS];

/// Ids the shell handles itself.
fn is_ui(id: &str) -> bool {
    id.starts_with("ui.") || SHELL_IDS.contains(&id)
}

/// Shell items that act on the open project: greyed while none is open
fn ui_needs_project(id: &str) -> bool {
    matches!(id, "ui.export" | "ui.projectConfig" | "ui.uvChecker" | "ui.mode.bake" | "ui.mode.paint" | "ui.mode.render" | "ui.saveAsTemplate")
}

/// Menu items the reference has and TextureCraft has no function for yet: shown greyed with the
/// hint "Not available yet", never run, and not listed as implemented
pub const UNAVAILABLE: [&str; 4] = ["ui.saveReduced", "ui.view.pythonConsole", "ui.view.onlineAssets", "ui.toolbar.plugins"];

/// The text of a menu item: the Properties view names the tool, as "Properties - Paint", while a
/// project is open
fn item_label(app: &TextureCraftApp, item: &Item) -> String {
    if item.id == "ui.view.properties" && app.session.project_open {
        return format!("{} - {}", tr(item.label), tr(app.session.tool.tool.label()));
    }

    tr(item.label).to_string()
}

/// The tooltip the reference shows on a menu item
fn tooltip_of(id: &str) -> Option<&'static str> {
    match id {
        "ui.saveAsTemplate" => Some("Save as template"),
        _ => None,
    }
}

/// Keep external help links out of the account workspace.
pub(crate) fn visible_in_workspace(hosted: bool, id: &str) -> bool {
    !hosted || !matches!(id, "ui.help.discord" | "ui.help.website" | "ui.help.bug" | "ui.help.releaseNotes" | "ui.help.checkForUpdates")
}

/// The tool a `tool.<id>` command selects; the Clone modes select Clone.
fn tool_of(id: &str) -> Option<Tool> {
    if matches!(id, "tool.clone.relative" | "tool.clone.absolute") {
        return Some(Tool::Clone);
    }
    id.strip_prefix("tool.").and_then(|tool_id| Tool::ALL.into_iter().find(|tool| tool.id() == tool_id))
}

/// Whether an item can run now
pub fn enabled(app: &TextureCraftApp, id: &str) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    if app.save_job.is_some() && crate::manual_save::is_save(id) {
        return false;
    }

    // The open project waits for the one being read
    #[cfg(not(target_arch = "wasm32"))]
    if app.loading() {
        return false;
    }

    if UNAVAILABLE.contains(&id) || !visible_in_workspace(app.account_project(), id) {
        return false;
    }

    if id == "ui.manipulator.toggle" {
        return app.session.project_open && app.ui.mode == Mode::Painting;
    }

    if id.starts_with("ui.manipulator.") {
        return crate::frame_gizmo::warp_toolbar::WarpTarget::of(app).is_some();
    }

    if id == "ui.soloTextureSet" {
        return app.session.project_open && app.session.doc.project.texture_sets.len() > 1;
    }

    if matches!(id, "ui.toggleSymmetry" | "ui.toggleLazy" | "ui.brush.smaller" | "ui.brush.larger") {
        return app.session.project_open && app.ui.mode == Mode::Painting;
    }

    if id == "ui.recent.clear" {
        return !app.ui.recent.is_empty();
    }

    // Opening the import dialog is independent of importing into a project
    #[cfg(not(target_arch = "wasm32"))]
    if id == "resource.import" {
        return true;
    }

    if let Some(panel) = crate::docking::view_panel(id) {
        let mode = if app.session.project_open { app.ui.mode } else { Mode::Painting };
        return panel.available_in(mode);
    }

    // In Baking the Paint tool is the cage or skew brush while one of them is painted; Rendering has no tools
    if id.starts_with("tool.") {
        match app.ui.mode {
            Mode::Baking => return tool_of(id) == Some(Tool::Paint) && app.ui.bake_paint_brush.on,
            Mode::Rendering => return false,
            Mode::Painting => {}
        }
    }

    if app.ui.mode != Mode::Painting && id.starts_with("viewport.quickMask") {
        return false;
    }

    if is_export_command(id) {
        // The browser has no folder to show
        #[cfg(target_arch = "wasm32")]
        if id == "ui.export.openOutputDirectory" {
            return false;
        }

        return app.session.project_open && app.ui.windows.export;
    }

    if id == "ui.layout.manage" {
        return !app.ui.named_layouts.is_empty();
    }

    if id == "ui.layout.swap" && app.session.stroke_active() {
        return false;
    }

    // A shortcut has no explicit layer to toggle
    if id == "mask.toggle" && app.session.selected_layer().is_none() {
        return false;
    }

    if is_ui(id) {
        return app.session.project_open || !ui_needs_project(id);
    }

    // Scripts may pick any tool, but the shelf and its shortcuts offer only those that can act
    if tool_of(id).is_some_and(|tool| !app.session.tool_usable(tool)) {
        return false;
    }

    texturecraft_engine::find(id).is_some_and(|command| texturecraft_engine::check_enabled(command, &app.session).is_ok())
}

/// Whether an id is implemented at all (parity report).
pub fn implemented(id: &str) -> bool {
    (!UNAVAILABLE.contains(&id) && is_ui(id)) || texturecraft_engine::find(id).is_some()
}

/// Invoke a menu item (menus, shortcuts, palette, control channel `ui.menu.invoke`)
pub fn invoke(app: &mut TextureCraftApp, ctx: &egui::Context, id: &str) {
    // The id Hide UI had before the shell's command replaced it stays valid for scripts
    // PLAN: chrome-w7's keymap `RETIRED_IDS` is the one alias table; read it here once it is `pub(crate)`
    let id = if id == "ui.hideUi" { TOGGLE_PANELS } else { id };
    if !visible_in_workspace(app.account_project(), id) {
        return;
    }
    if !enabled(app, id) {
        return;
    }

    if app.account_project() {
        use crate::AccountProjectRequest as Request;
        let request = match id {
            "file.open" => Some(Request::Open),
            "file.save" => Some(Request::Save),
            "file.saveAs" => Some(Request::SaveAs),
            "file.close" | "ui.quit" => Some(Request::Close),
            "project.sample" => Some(Request::Sample),
            _ => None,
        };
        if let Some(request) = request {
            app.ask_account_project(request);
            return;
        }
    }

    // An undo ends a held gizmo drag first, so the drag's step is not undone half-made
    if matches!(id, "edit.undo" | "edit.redo") {
        crate::projection_gizmo::end_drag_before_undo(app, ctx);
    }

    // On the desktop Open asks once a file is picked (`windows::open_path`), so the question names what replaces the project
    if (id == "file.close" || (cfg!(target_arch = "wasm32") && id == "file.open"))
        && crate::windows::ask_to_save(app, crate::state::Unsaved::Command(id.into()))
    {
        return;
    }

    if let Some(panel) = crate::docking::view_panel(id) {
        crate::docking::toggle_panel(app, panel);
        return;
    }

    match id {
        "ui.recent.clear" => app.ui.recent.clear(),
        "ui.newProject" => crate::new_project_advanced::open(app),
        "ui.export" => app.ui.windows.export = true,

        // The mesh export options come first; their Export leads to the file choice
        "file.exportMesh" => app.ui.windows.mesh_export_options = Some(app.session.project_id),

        // The one close route: the root window's close guard asks about unsaved changes
        "ui.quit" => {
            let _ = WindowHost::of(ctx).act(egui::ViewportId::ROOT, WindowAction::Close);
        }
        #[cfg(not(target_arch = "wasm32"))]
        "ui.projectConfig" => crate::project_config::open(app),
        "ui.saveAsTemplate" => crate::windows::save_as_template(app),

        // The browser cannot change the mesh file, so open Display instead
        #[cfg(target_arch = "wasm32")]
        "ui.projectConfig" => crate::docking::open_panel(app, crate::docking::Panel::Display),
        "ui.settings" => app.ui.windows.settings = true,
        "ui.soloTextureSet" => {
            app.run("textureSet.visibility", serde_json::json!({"mode":"solo"}));
        }
        "ui.manipulator.toggle" => {
            let show = !app.session.doc.project.display.projection_gizmos;
            app.run("display.set", serde_json::json!({"projectionGizmos": show}));
        }
        // Pointer-scoped: the fired path runs it while the pointer is over the Layers panel (`run_fired_command`)
        "ui.selectAllLayers" => {}
        // The viewport reads the resolved key for the duration of the hold.
        "ui.pickLayer" | "ui.hold.stencil" | "ui.hold.clone" | "ui.hold.ignoreStencil" | "ui.hold.resume" => {}
        key if key.starts_with("ui.manipulator.") => app.ui.warp_toolbar.shortcut(key),
        "ui.toggleSymmetry" => crate::symmetry::toggle_brush(app),
        "ui.toggleLazy" => {
            let lazy = crate::toolbar::toggled_lazy_distance(app.session.tool.brush.lazy);
            app.run("tool.brush", serde_json::json!({ "lazy": lazy }));
        }
        "ui.brush.smaller" | "ui.brush.larger" => {
            const STEP: f32 = 1.15;
            let scale = if id == "ui.brush.larger" { STEP } else { 1.0 / STEP };
            let size = (app.session.tool.brush.size * scale).clamp(MIN_BRUSH_SIZE, MAX_BRUSH_SIZE);
            app.run("tool.brush", serde_json::json!({"size": size * 100.0 / MAX_BRUSH_SIZE}));
        }
        "ui.mode.bake" => app.ui.mode = Mode::Baking,
        "ui.mode.paint" => app.ui.mode = Mode::Painting,
        "ui.mode.render" => app.ui.mode = Mode::Rendering,
        TOGGLE_PANELS => {
            let _ = commands::fire(ctx, CommandRef::new(TOGGLE_PANELS), FireSource::Menu);
        }
        "ui.wireframe" => app.ui.mesh_wireframe = !app.ui.mesh_wireframe,
        "ui.navButtons" => app.ui.nav_buttons = !app.ui.nav_buttons,
        "ui.resetPanelLayout" => app.ui.reset_panel_layout(),
        "ui.resetUi" => crate::windows::ask_reset_ui(app, ctx),
        "ui.layout.save" => {
            let mode = app.ui.mode;
            crate::windows::save_layout(app, mode);
        }
        "ui.layout.save.painting" => crate::windows::save_layout(app, Mode::Painting),
        "ui.layout.save.rendering" => crate::windows::save_layout(app, Mode::Rendering),
        "ui.layout.save.baking" => crate::windows::save_layout(app, Mode::Baking),
        "ui.layout.load" => crate::windows::load_layout(app),
        "ui.toolbar.docks" => app.ui.toolbar_docks = !app.ui.toolbar_docks,
        "ui.toolbar.tools" => app.ui.toolbar_tools = !app.ui.toolbar_tools,
        // PLAN: assumed chrome-w11's `crate::layout_dialog::LayoutDialog` with `Save(String)` and a unit `Manage`
        "ui.layout.saveAs" => app.ui.layout_dialog = Some(crate::layout_dialog::LayoutDialog::Save(String::new())),
        "ui.layout.manage" => app.ui.layout_dialog = Some(crate::layout_dialog::LayoutDialog::Manage),
        "ui.uvChecker" => {
            app.run("viewport.view", json!({"mode": "uvChecker"}));
        }
        "ui.layout.split" => app.ui.layout = ViewLayout::Split,
        "ui.layout.3d" => app.ui.layout = ViewLayout::Only3D,
        "ui.layout.2d" => app.ui.layout = ViewLayout::Only2D,
        "ui.layout.swap" => app.ui.swap_views = !app.ui.swap_views,
        "ui.bake.highPolyCage" => app.ui.bake_visualization.toggle_hiding(),
        "ui.help.shortcuts" => {
            app.ui.windows.settings = true;
            app.ui.windows.settings_state.selected = crate::settings_window::SettingsPage::Shortcuts.id().into();
            if let Some(draft) = &mut app.ui.windows.settings_draft {
                crate::settings_window::shortcuts_page::open_on(draft);
            }
        }
        "ui.about" => crate::windows::open_about(app, ctx),
        #[cfg(not(target_arch = "wasm32"))]
        "ui.help.checkForUpdates" => crate::updates_ui::request_check(app, ctx),
        "ui.help.discord" => ctx.open_url(egui::OpenUrl::new_tab("https://discord.gg/artcraft")),
        "ui.help.website" => ctx.open_url(egui::OpenUrl::new_tab("https://getartcraft.com/apps/texturecraft")),
        "ui.help.docs" if app.account_project() => app.ui.windows.guide = true,
        "ui.help.docs" => ctx.open_url(egui::OpenUrl::new_tab("https://github.com/storytold/texturecraft#readme")),
        "ui.help.releaseNotes" => ctx.open_url(egui::OpenUrl::new_tab("https://github.com/storytold/texturecraft/releases")),
        "ui.help.showLog" => crate::log_panel::show_log(app, ctx),
        "ui.help.exportLog" => crate::log_panel::export_log(app),
        "ui.help.bug" => ctx.open_url(egui::OpenUrl::new_tab("https://github.com/storytold/texturecraft/issues")),
        "ui.export.includeAll" => crate::export_window::job::include_all(app),
        #[cfg(not(target_arch = "wasm32"))]
        "ui.export.openOutputDirectory" => crate::export_window::job::open_output_directory(app, ctx),
        // PLAN: assumed outputs-w4's `crate::export_window::global_page::reset_parameters(app)` (ot.A8 names `global_page.rs`)
        "ui.export.resetParameters" => crate::export_window::global_page::reset_parameters(app),
        "ui.export.renameTemplate" => crate::export_templates::start_rename(app, ctx),
        _ => {
            if crate::windows::file_action(app, ctx, id) {
                return;
            }

            app.run(id, Value::Null);
        }
    }
}

/// The check mark an item shows: view items, toolbars, the quick mask and the selected tool (None: not checkable).
/// `window.toggle_panels` is the shell's own state, which [`command_states`] reads from the shell.
pub fn checked(app: &TextureCraftApp, id: &str) -> Option<bool> {
    match id {
        "viewport.quickMask" => Some(!app.session.project_open || app.session.quick_mask.enabled),
        "ui.navButtons" => Some(app.ui.nav_buttons),
        "ui.toolbar.docks" => Some(app.ui.toolbar_docks),
        "ui.toolbar.tools" => Some(app.ui.toolbar_tools),
        "camera.perspective" => Some(!app.session.camera.ortho),
        "camera.orthographic" => Some(app.session.camera.ortho),

        // A greyed tool never shows as selected, even while it stays equipped
        id if id.starts_with("tool.") => {
            let tool = tool_of(id)?;
            Some(app.session.tool.tool == tool && enabled(app, id))
        }
        // A view's check follows what its item toggles (`docking::toggle_panel`): the flyout for a panel of an
        // iconic column, else the dock
        id => crate::docking::view_panel(id)
            .map(|p| if app.ui.dock.workspace().layout().opens_in_flyout(&p) { app.ui.flyout == Some(p) } else { app.ui.dock.is_open(p) }),
    }
}

/// One menu entry of the catalog.
fn entry(app: &TextureCraftApp, item: &Item) -> Node {
    if item.label == "-" {
        return Node::Separator;
    }

    let mut row = craft::menu::Item::new(CommandRef::new(item.id), item_label(app, item)).english(item.label);
    if let Some(tip) = tooltip_of(item.id) {
        row = row.tooltip(tr(tip));
    }
    if UNAVAILABLE.contains(&item.id) {
        row = row.enabled(false).tooltip(tr("Not available yet"));
    }
    row.into()
}

/// The menu bar from the catalog: one menu per [`TOP`] title, a submenu per `sub` group, and the recent projects
/// above Clear. The labels carry the language, the recent list and the tool, so [`sync`] builds it each frame and
/// writes it only when it changed.
pub(crate) fn model(app: &TextureCraftApp) -> MenuBar {
    let menus: Vec<Menu> = TOP
        .iter()
        .map(|&top| {
            let items: Vec<&Item> = CATALOG.iter().filter(|item| item.menu == top).collect();
            let mut children = Vec::new();
            let mut groups: Vec<&str> = Vec::new();
            for item in &items {
                let Some(group) = item.sub else {
                    children.push(entry(app, item));
                    continue;
                };
                if groups.contains(&group) {
                    continue;
                }

                groups.push(group);
                let mut members = Vec::new();
                if group == "Recent Projects" {
                    for path in &app.ui.recent {
                        members.push(craft::menu::Item::new(CommandRef::with_params(RECENT_OPEN, json!({"path": path})), path.clone()).into());
                    }
                    if !app.ui.recent.is_empty() {
                        members.push(Node::Separator);
                    }
                }
                members.extend(items.iter().filter(|member| member.sub == Some(group)).map(|member| entry(app, member)));
                let submenu = Node::submenu(tr(group), members).english(group);
                children.push(match group {
                    "More Save Options" => submenu.enabled(app.session.project_open),
                    // With no recent project it still opens on its greyed Clear
                    "Recent Projects" => submenu.open_with_disabled_children(true),
                    _ => submenu,
                });
            }
            Menu::new(tr(top), children).english(top)
        })
        .collect();
    MenuBar::new(menus)
}

/// The app-scope state of every command the keymap lists (the listed rows, the catalog, the bindable engine
/// commands), from [`enabled`] and [`checked`]: the menu bar, the tool shelf, the keys and the control channel read the
/// same states.
pub(crate) fn command_states(app: &TextureCraftApp, ctx: &egui::Context) -> CommandStates {
    let chrome_hidden = craft::ui::shell::chrome_state(ctx, egui::ViewportId::ROOT).chrome_hidden;
    let mut states = CommandStates::new();
    for binding in crate::keymap::bindings() {
        let check = if binding.id == TOGGLE_PANELS { Some(chrome_hidden) } else { checked(app, binding.id) };
        let mut state = CommandState::new().enabled(enabled(app, binding.id));
        if let Some(check) = check {
            state = state.checked(check);
        }
        states.set(CommandRef::new(binding.id), state);
    }
    states
}

/// Refreshes the command states and the menu bar before the pass; each is written, and its revision moves, only when a
/// value differs, so the runtime and the bar's memoized view rerun only on a change.
pub(crate) fn sync(app: &mut TextureCraftApp, ctx: &egui::Context) {
    use std::hash::{Hash, Hasher};

    // Rebuild the menu model only when language, recent projects, project state or tool changes
    // Apply state and keys separately so they can update without rebuilding the bar
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    crate::i18n::current().code.to_string().hash(&mut hasher);
    app.ui.recent.hash(&mut hasher);
    app.session.project_open.hash(&mut hasher);
    if app.session.project_open {
        app.session.tool.tool.id().hash(&mut hasher);
    }
    let key = hasher.finish();
    let key_id = egui::Id::unique("menus.model_key");
    if ctx.data(|data| data.get_temp::<u64>(key_id)) != Some(key) {
        let model = model(app);
        app.menu_bar.edit(|current| *current = model);
        ctx.data_mut(|data| data.insert_temp(key_id, key));
    }

    let states = command_states(app, ctx);
    apply_state(&mut app.menu_bar, |command| match states.get(command) {
        Some(state) => ItemState::default().enabled(state.is_enabled()).checked(state.is_checked()),
        // Unavailable items have no keymap state but must stay disabled
        None => ItemState::default().enabled(!UNAVAILABLE.contains(&command.id.as_str())),
    });
    apply_keymap(&mut app.menu_bar, app.bindings.map());

    let changed = crate::keymap::bindings().iter().any(|binding| {
        let command = CommandRef::new(binding.id);
        app.command_states.get(&command) != states.get(&command)
    });
    if changed {
        app.command_states.edit(|current| *current = states);
    }
}

/// The menu bar in the title bar's leading row. A chosen row comes back as a fired command, which [`run_fired`] runs.
// PLAN: the mode label production shows at the bar's right end belongs to the title bar's trailing closure
// (`TitleBar::show_fitted`), chrome-w5's titlebar.rs.
pub(crate) fn menu_bar(app: &mut TextureCraftApp, ui: &mut egui::Ui, _cx: &mut BodyCx<'_>) {
    // The native macOS menu bar, once installed, shows the menus in place of the window's bar
    #[cfg(any(target_os = "macos", test))]
    if app.native_menu.is_some() {
        return;
    }
    let _ = MenuBarUi::new(&app.menu_bar).show(ui);
}

/// Runs the app's catalog commands the runtime fired this frame: menu rows, keys in any of the app's windows, the palette.
/// A held key's repeats run its command again; a release runs nothing. A command the runtime's modal rule or gate
/// refuses, or a key the Shortcuts recorder takes, never reaches this list, so it cannot run later. While a paint
/// release commits, the commands wait behind it and run in order once it is done.
pub(crate) fn run_fired(app: &mut TextureCraftApp, ctx: &egui::Context, fired: Vec<Fired>) {
    let over_layers = std::mem::take(&mut app.layers_view.takes_select_all);
    // The shortcut recorder takes the keys while it records: a key it took never runs a command, now or later. The runtime
    // applies the window shell's own commands (Hide UI) itself; running them here would toggle twice.
    let recording = app.ui.windows.settings_draft.as_ref().is_some_and(crate::settings_window::shortcuts_page::recording);

    // A panel-scope command of the app's catalog (F2 in the Output templates tab) arrives with its instance as its
    // target, and runs here as any other.
    let fired = fired
        .into_iter()
        .filter(|fired| {
            matches!(fired.phase, FirePhase::Press | FirePhase::Repeat)
                && !(recording && matches!(fired.source, FireSource::Key))
                && ChromeCommand::from_ref(&fired.command).is_none()
        })
        .map(|fired| (fired.place, fired))
        .collect();

    // A command bound to a mouse button on a view runs among the keys in the order of their input
    let time = ctx.input(|input| input.time);
    let clicked =
        app.bindings.take_clicked().into_iter().map(|(at, id)| (at, Fired::new(CommandRef::new(id), FireSource::Pointer, FirePhase::Press, time))).collect();
    let fired = crate::keymap::in_input_order(fired, clicked);

    // The open project waits for the one being read: what fired while it loads runs nothing, now or later
    if app.project_loading() {
        return;
    }

    #[cfg(not(target_arch = "wasm32"))]
    let fired: Vec<Fired> = {
        let project = app.session.project_id;

        let mut queue = app.paint_release.take_replayed_fired(project).unwrap_or_default();
        queue.extend(fired);
        if app.paint_release.defer_fired(&mut queue, project) {
            return;
        }
        queue
    };

    for fired in fired {
        run_fired_command(app, ctx, &fired, over_layers);
    }
}

/// One fired command: the edit commands act on the layer stack (Select All only with the pointer over the Layers
/// panel, `over_layers`), a recent project row opens its path.
fn run_fired_command(app: &mut TextureCraftApp, ctx: &egui::Context, fired: &Fired, over_layers: bool) {
    match fired.command.id.as_str() {
        "edit.select_all" | "ui.selectAllLayers" if over_layers => {
            app.run("layer.select", json!({"all": true}));
        }
        "edit.copy" => run_shortcut(app, ctx, "layer.copy"),
        "edit.cut" => run_shortcut(app, ctx, "layer.cut"),
        "edit.paste" => run_shortcut(app, ctx, "layer.paste"),
        "edit.delete" => run_shortcut(app, ctx, "layer.remove"),
        RECENT_OPEN =>
        {
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(path) = fired.command.params.get("path").and_then(Value::as_str) {
                crate::windows::open_path(app, path);
            }
        }
        id => run_shortcut(app, ctx, id),
    }
}

/// What the window's untaken Escape ends, innermost first.
enum EscapeRung {
    PointPick,
    IdColorPick,
    SymmetryPick,
    Stroke,
}

/// The window's Escape that no component took: it ends the innermost armed pick, else the stroke and the Path tool's
/// path in progress (a press held takes Escape first, so a point drag ends alone). A popup or dialog takes Escape
/// itself: while a layer that takes keys is open (a menu, a popover, a dialog), its Escape is left to it, since the
/// window offers a focused stop's Escape here before the layer's own pass reads it. The rung is chosen before the
/// intent is taken, so an Escape nothing here uses stays for later readers. The intent belongs to the pass that
/// received the key: a second pass of the frame finds none.
pub(crate) fn window_intents(app: &mut TextureCraftApp, ctx: &egui::Context) {
    use craft::ui::runtime::overlay::{OpenFilter, any_open};

    if any_open(ctx, OpenFilter::Keys) {
        return;
    }

    let rung = if app.generator_point_pick.is_some() {
        EscapeRung::PointPick
    } else if app.picking_id_color.is_some() {
        EscapeRung::IdColorPick
    } else if app.picking_symmetry_plane {
        EscapeRung::SymmetryPick
    } else if app.ui.mode == Mode::Painting {
        EscapeRung::Stroke
    } else {
        return;
    };
    if !crate::framework::take_window_cancel(ctx) {
        return;
    }

    match rung {
        EscapeRung::PointPick => app.generator_point_pick = None,
        EscapeRung::IdColorPick => crate::id_color_pick::IdColorPick::end(app),
        EscapeRung::SymmetryPick => app.picking_symmetry_plane = false,
        EscapeRung::Stroke => {
            app.session.cancel_stroke();
            app.session.cancel_path();
        }
    }
}

/// Layer shortcuts act on the selected effect instead of its layer (copy, cut, duplicate,
/// remove), and paste a copied effect onto the selection.
fn effect_command<'a>(app: &TextureCraftApp, id: &'a str) -> &'a str {
    let effect = matches!(app.session.target, texturecraft_engine::StackTarget::Effect(_));
    match id {
        "layer.copy" if effect => "effect.copy",
        "layer.cut" if effect => "effect.cut",
        "layer.duplicate" if effect => "effect.duplicate",
        "layer.remove" if effect => "effect.remove",
        "layer.paste" if enabled(app, "effect.paste") => "effect.paste",
        _ => id,
    }
}

/// Runs the command a shortcut is bound to. A layer copy or cut also puts the layer's name on the system clipboard:
/// Ctrl+V reaches the app only while that clipboard holds text or an image.
fn run_shortcut(app: &mut TextureCraftApp, ctx: &egui::Context, id: &str) {
    if matches!(id, "layer.copy" | "layer.cut")
        && let Some(layer) = app.session.selected_layer().and_then(|layer| app.session.doc.project.layers.get(&layer))
    {
        ctx.copy_text(layer.name.clone());
    }

    invoke(app, ctx, effect_command(app, id));
}
#[cfg(test)]
mod workspace_help_tests {
    use super::{CATALOG, visible_in_workspace};

    #[test]
    fn hosted_help_contains_local_tools_and_reading_material() {
        let visible: Vec<_> = CATALOG.iter().filter(|item| item.menu == "Help" && visible_in_workspace(true, item.id)).map(|item| item.id).collect();
        assert_eq!(visible, ["ui.help.docs", "ui.help.shortcuts", "", "ui.help.showLog", "ui.help.exportLog", "", "ui.about"]);
    }
}
