//! Keyboard and mouse shortcuts: every menu item and every command a key can run, the user's overrides
//! (`UiState::keymap`, id → one line per alternative, "Ctrl+Shift+E" or a mouse button "Alt+K+LMB", or "" for
//! unbound), conflict detection, the catalog and overrides the runtime's key stage runs them with, the mouse gestures
//! and hold keys of the viewports. Edit ▸ Settings ▸ Shortcuts edits them in the framework's shortcuts dialog
//! (`settings_window::shortcuts_page`).

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::sync::{Arc, OnceLock};

use craft::keymap::{Active, Chord, Click, CommandDef, CommandRef, ConflictKind, KeyInput, Layout, Lookup, Mods, Overrides, Platform, Scope, Scopes, Trigger};
use craft::ui::runtime::commands::{AppCatalog, ChromeCommand, CommandSet as _, NavCommand, QuitCommand};
use craft::ui::shell::ScreenModeCommands;
use egui::{Key, KeyboardShortcut, Modifiers};

use crate::i18n::{tr, trf};
use crate::menus::CATALOG;

mod button;
mod hold;
mod mouse;
mod route;
mod routing;
pub(crate) use hold::Hold;
pub(crate) use mouse::Mouse;
pub(crate) use routing::in_input_order;
mod shortcut_list_entry;

use shortcut_list_entry::ShortcutListEntry;

pub type Keymap = BTreeMap<String, String>;

/// Something a shortcut can trigger.
#[derive(PartialEq, Eq)]
pub struct Binding {
    pub id: &'static str,
    /// Menu (or command group) it belongs to.
    pub group: &'static str,
    pub label: &'static str,
    pub default: Option<&'static str>,
}

/// Rows the reference lists whose function TextureCraft does not have yet, as (listed before the
/// row of this id, action, shortcut). The shortcuts dialog lists them as fixed rows.
///
/// They are not in [`bindings`], so no key runs them, but another item given their key is reported
/// as sharing it ([`reserved_by`]).
pub static NOT_AVAILABLE_ACTIONS: [(&str, Binding); 2] = [
    ("file.reimportMesh", Binding { id: "ui.pauseEngine", group: "Commands", label: "Pause Engine Computation", default: Some("Shift+Esc") }),
    ("viewport.frame", Binding { id: "ui.toggleAnimation", group: "Viewport", label: "Toggle animation", default: Some("Space") }),
];

/// Shortcut reference rows shown before Reimport mesh. Their example keys stay available to bind.
pub const REFERENCE_ACTIONS: [Binding; 7] = [
    Binding { id: "ui.particles.paint", group: "Tools", label: "Paint with particles", default: Some("Ctrl+1") },
    Binding { id: "ui.particles.erase", group: "Tools", label: "Erase with particles", default: Some("Ctrl+2") },
    Binding { id: "ui.particles.project", group: "Tools", label: "Project with particles", default: Some("Ctrl+3") },
    Binding { id: "ui.warpEdit", group: "Viewport", label: "Toggle warp editing", default: Some("Shift+V") },
    Binding {
        id: "ui.layer.copyContent",
        group: "Layers",
        label: "Copy paint and effects only",
        default: Some(if cfg!(target_os = "macos") { "Ctrl+Alt+C" } else { "Ctrl+Shift+C" }),
    },
    Binding {
        id: "ui.layer.pasteContent",
        group: "Layers",
        label: "Paste paint and effects only",
        default: Some(if cfg!(target_os = "macos") { "Ctrl+Alt+V" } else { "Ctrl+Shift+V" }),
    },
    Binding { id: "ui.geometry.exclude", group: "Viewport", label: "Hide excluded geometry", default: Some("Alt+H") },
];
pub(crate) const fn quit_shortcut(mac: bool) -> &'static str {
    if mac { "Ctrl+Q" } else { "Alt+F4" }
}

/// The shortcut list's first rows, in the reference's order. The `>` and `<` of the reference are
/// the shifted Period and Comma keys.
const LISTED_SHORTCUTS: &[ShortcutListEntry] = &[
    ShortcutListEntry::new("window.toggle_panels", "Hide UI", Some("Tab")),
    ShortcutListEntry::new("edit.undo", "Undo", Some("Ctrl+Z")),
    ShortcutListEntry::new("edit.redo", "Redo", Some("Ctrl+Y")),
    ShortcutListEntry::new("file.open", "Open project", Some("Ctrl+O")),
    ShortcutListEntry::new("file.close", "Close project", Some(texturecraft_engine::file_cmds::close_shortcut(cfg!(target_os = "macos")))),
    ShortcutListEntry::new("file.save", "Save project", Some("Ctrl+S")),
    ShortcutListEntry::new("file.saveAs", "Save as project", None),
    ShortcutListEntry::new("ui.newProject", "New project", Some("Ctrl+N")),
    ShortcutListEntry::new("ui.quit", "Quit application", Some(crate::keymap::quit_shortcut(cfg!(target_os = "macos")))),
    ShortcutListEntry::new("ui.export", "Export Textures...", Some("Ctrl+Shift+E")),
    ShortcutListEntry::new("ui.manipulator.toggle", "Toggle transform handles", Some("Q")),
    ShortcutListEntry::new("ui.manipulator.grow", "Enlarge transform handles", Some("Plus")),
    ShortcutListEntry::new("ui.manipulator.shrink", "Shrink transform handles", Some("Minus")),
    ShortcutListEntry::new("ui.manipulator.space", "Switch transform coordinate space", Some("T")),
    ShortcutListEntry::new("ui.manipulator.translate", "Move with transform handles", Some("W")),
    ShortcutListEntry::new("ui.manipulator.rotate", "Rotate with transform handles", Some("E")),
    ShortcutListEntry::new("ui.manipulator.scale", "Scale with transform handles", Some("R")),
    ShortcutListEntry::new("ui.manipulator.surface", "Place transform handles on the surface", Some("Shift+W")),
    ShortcutListEntry::new("file.reimportMesh", "Reimport mesh", None),
    ShortcutListEntry::new("ui.mode.bake", "Switch to baking mode", Some("F8")),
    ShortcutListEntry::new("ui.mode.paint", "Switch to edition mode", Some("F9")),
    ShortcutListEntry::new("ui.mode.render", "Switch to rendering mode (path traced)", Some("F10")),
    ShortcutListEntry::new("ui.soloTextureSet", "Show only the selected texture set", Some("Alt+Q")),
    ShortcutListEntry::new("ui.toggleSymmetry", "Toggle symmetry", Some("L")),
    ShortcutListEntry::new("ui.toggleLazy", "Toggle lazy mouse", Some("D")),
    ShortcutListEntry::new("ui.wireframe", "Show mesh wireframe", None),
    ShortcutListEntry::new("camera.perspective", "Camera projection: Perspective view", Some("F5")),
    ShortcutListEntry::new("camera.orthographic", "Camera projection: Orthographic view", Some("F6")),
    ShortcutListEntry::new("viewport.nextChannel", "Display next channel", Some("C")),
    ShortcutListEntry::new("viewport.previousChannel", "Display previous channel", Some("Shift+C")),
    ShortcutListEntry::new("viewport.displayMaterial", "Display material", Some("M")),
    ShortcutListEntry::new("viewport.nextMeshMap", "Display next mesh map", Some("B")),
    ShortcutListEntry::new("viewport.previousMeshMap", "Display previous mesh map", Some("Shift+B")),
    ShortcutListEntry::new("viewport.frame", "Show entire mesh/path", Some("F")),
    ShortcutListEntry::new("camera.next", "Select next camera", None),
    ShortcutListEntry::new("camera.previous", "Select previous camera", None),
    ShortcutListEntry::new("ui.brush.smaller", "Decrease brush size", Some("OpenBracket")),
    ShortcutListEntry::new("ui.brush.larger", "Increase brush size", Some("CloseBracket")),
    ShortcutListEntry::new("ui.selectAllLayers", "Select all visible layer rows", None),
    ShortcutListEntry::new("tool.path", "Path", None),
    ShortcutListEntry::new("viewport.quickMask.toggleEdit", "Toggle quick mask editing", Some("U")),
    ShortcutListEntry::new("viewport.quickMask.clear", "Clear quick mask", Some("Y")),
    ShortcutListEntry::new("viewport.quickMask", "Enable quick mask", None),
    ShortcutListEntry::new("viewport.quickMask.edit", "Edit quick mask", None),
    ShortcutListEntry::new("viewport.quickMask.invert", "Invert quick mask", Some("I")),
    ShortcutListEntry::new("ui.layout.split", "Viewers layout: 3D/2D", Some("F1")),
    ShortcutListEntry::new("ui.layout.3d", "Viewers layout: 3D only", Some("F2")),
    ShortcutListEntry::new("ui.layout.2d", "Viewers layout: 2D only", Some("F3")),
    ShortcutListEntry::new("ui.layout.swap", "Viewers layout: Swap 3D/2D", Some("F4")),
    ShortcutListEntry::new("ui.layout.saveAs", "Save current layout as...", None),
    ShortcutListEntry::new("ui.layout.manage", "Manage layouts...", None),
    ShortcutListEntry::new("ui.resetPanelLayout", "Reset panel layout", None),
    ShortcutListEntry::new("ui.navButtons", "Navigation buttons", None),
    ShortcutListEntry::new("ui.uvChecker", "UV checker", None),
    ShortcutListEntry::new("ui.bake.highPolyCage", "Show/hide high poly and cage", None),
];

/// The listed rows that neither the menu catalog nor the engine's commands give a group, with their group.
const LISTED_GROUPS: [(&str, &str); 2] = [("ui.brush.smaller", "Tools"), ("ui.brush.larger", "Tools")];

/// Ids a saved keymap may still use, as (saved id, the id it stands for).
const RETIRED_IDS: [(&str, &str); 1] = [("ui.hideUi", "window.toggle_panels")];

/// The menu a command without a menu entry is listed under, from its id.
fn group_of(id: &str) -> &'static str {
    match id.split('.').next().unwrap_or("") {
        "layer" | "mask" | "effect" | "material" | "textureSet" => "Layers",
        "tool" | "brush" | "alpha" | "text" => "Tools",
        "camera" | "viewport" => "Viewport",
        "file" | "project" | "export" | "resource" => "File",
        "edit" => "Edit",
        "bake" => "Mode",
        _ => "Commands",
    }
}

/// The group of a menu catalog item: its menu, or for an item outside the menus the group of its id.
fn menu_group(menu: &'static str, id: &str) -> &'static str {
    if menu.is_empty() { group_of(id) } else { menu }
}

/// Every bindable item: the listed rows, the menu catalog, every command that has a default shortcut or that a key can
/// run (see [`texturecraft_engine::CommandSpec::bindable`]), then the viewports' hold keys.
pub fn bindings() -> &'static [Binding] {
    static ALL: std::sync::OnceLock<Vec<Binding>> = std::sync::OnceLock::new();
    ALL.get_or_init(|| {
        let mut v: Vec<Binding> = Vec::new();
        for entry in LISTED_SHORTCUTS {
            let listed = LISTED_GROUPS.iter().find(|(id, _)| *id == entry.id).map(|(_, group)| *group);
            let group = match (listed, CATALOG.iter().find(|i| i.id == entry.id)) {
                (Some(group), _) => group,
                (None, Some(item)) => menu_group(item.menu, item.id),
                (None, None) => {
                    texturecraft_engine::command_specs().iter().find(|c| c.id == entry.id).and_then(|c| c.menu.first().copied()).unwrap_or("Viewport")
                }
            };
            v.push(Binding { id: entry.id, group, label: entry.label, default: entry.default });
        }
        for i in CATALOG.iter().filter(|i| i.label != "-" && !crate::menus::UNAVAILABLE.contains(&i.id)) {
            if !v.iter().any(|b| b.id == i.id) {
                v.push(Binding { id: i.id, group: menu_group(i.menu, i.id), label: i.label, default: i.shortcut });
            }
        }
        for c in texturecraft_engine::command_specs().iter().filter(|c| c.shortcut.is_some() || c.bindable()) {
            if !v.iter().any(|b| b.id == c.id) {
                v.push(Binding { id: c.id, group: c.menu.first().copied().unwrap_or_else(|| group_of(c.id)), label: c.label, default: c.shortcut });
            }
        }
        v.extend(Hold::ALL.map(Hold::binding));
        v
    })
}

fn default_for(binding: &Binding, platform: Platform) -> Option<&'static str> {
    if matches!(binding.id, "ui.layer.copyContent" | "ui.layer.pasteContent") {
        return Some(match (binding.id, platform.is_mac()) {
            ("ui.layer.copyContent", true) => "Ctrl+Alt+C",
            ("ui.layer.copyContent", false) => "Ctrl+Shift+C",
            (_, true) => "Ctrl+Alt+V",
            (_, false) => "Ctrl+Shift+V",
        });
    }

    if binding.id == "file.close" {
        return Some(texturecraft_engine::file_cmds::close_shortcut(platform.is_mac()));
    }

    if binding.id == "ui.quit" {
        return Some(quit_shortcut(platform.is_mac()));
    }
    binding.default
}

/// The shortcut `b` currently has.
pub fn shortcut<'a>(keymap: &'a Keymap, b: &'a Binding) -> Option<&'a str> {
    shortcut_for(keymap, b, Platform::current())
}

fn shortcut_for<'a>(keymap: &'a Keymap, b: &Binding, platform: Platform) -> Option<&'a str> {
    match keymap.get(b.id) {
        Some(s) => s.lines().find(|line| !is_click(line)),
        None => default_for(b, platform),
    }
}

/// The shortcut of item `id` (for menu labels and tooltips).
pub fn shortcut_of<'a>(keymap: &'a Keymap, id: &str) -> Option<&'a str> {
    shortcut_of_for(keymap, id, Platform::current())
}

pub(crate) fn shortcut_of_for<'a>(keymap: &'a Keymap, id: &str, platform: Platform) -> Option<&'a str> {
    bindings().iter().find(|b| b.id == id).and_then(|b| shortcut_for(keymap, b, platform))
}

/// "Label (Shortcut)" for an icon button's tooltip.
pub fn tip(keymap: &Keymap, label: &str, id: &str) -> String {
    match shortcut_of(keymap, id) {
        Some(s) => format!("{label} ({})", shown(s)),
        None => label.to_owned(),
    }
}

/// craft-keymap's text of a shortcut: "Ctrl" here is the command modifier (Cmd on macOS), which the
/// crate writes "Cmd".
fn crate_text(text: &str) -> String {
    text.split('+').map(|part| if part == "Ctrl" { "Cmd" } else { part }).collect::<Vec<_>>().join("+")
}

/// The app's notation of craft-keymap binding text, the inverse of [`crate_text`]: the command
/// modifier is written "Ctrl", the Control key of macOS "Control", and the key by its egui name, so
/// [`parse`] reads it back to the same chord.
fn app_text(text: &str) -> String {
    let Ok(binding) = craft::keymap::Binding::parse(text) else { return text.to_owned() };
    let click = binding.trigger.as_click();
    let (mods, key) = match (click, binding.trigger.chord()) {
        (Some(click), _) => (click.mods, click.key.map(|key| key.to_egui().name())),
        (None, Some(chord)) => (chord.mods, Some(chord.to_egui_shortcut().logical_key.name())),
        (None, None) => return text.to_owned(),
    };
    let mut parts = Vec::new();
    for (held, name) in [(mods.cmd, "Ctrl"), (mods.ctrl, "Control"), (mods.shift, "Shift"), (mods.alt, "Alt")] {
        if held {
            parts.push(name);
        }
    }
    parts.extend(key);
    parts.extend(click.map(|click| click.button.name()));
    parts.join("+")
}

/// Whether a stored line is a click (`Shift+K+MMB`), not a key.
fn is_click(text: &str) -> bool {
    Click::parse(&crate_text(text)).is_ok()
}

/// Read "Ctrl+Shift+E" notation.
pub fn parse(text: &str) -> Option<Chord> {
    Chord::parse(&crate_text(text)).ok()
}

/// "Ctrl+Shift+E" notation (the inverse of [`parse`]).
pub fn format_shortcut(sc: &KeyboardShortcut) -> String {
    let m = sc.modifiers;
    let mut s = String::new();
    if m.ctrl && (!m.command || m.mac_cmd) {
        s.push_str("Control+");
    }
    if m.command || m.mac_cmd {
        s.push_str("Ctrl+");
    }
    if m.shift {
        s.push_str("Shift+");
    }
    if m.alt {
        s.push_str("Alt+");
    }
    s.push_str(sc.logical_key.name());
    s
}

/// The function TextureCraft does not have yet whose listed key is `chord`: that key stays taken
/// although nothing runs it, so a shortcut on it is a conflict and the shortcuts dialog refuses it.
pub(crate) fn reserved_by(chord: Chord) -> Option<&'static Binding> {
    NOT_AVAILABLE_ACTIONS.iter().map(|(_, row)| row).find(|row| row.default.and_then(parse) == Some(chord))
}

const BAKE_SHORTCUT: Chord = Chord::new(Mods { shift: true, ..Mods::CMD }, craft::keymap::Key::B);

/// A user binding takes precedence over a newly introduced key or an alternate.
fn unclaimed(overrides: &Overrides, platform: Platform, chord: Chord) -> bool {
    let alternate = Trigger::single(chord);
    let app_scope = Scope::app();
    let mut seen_variant_ids = BTreeSet::new();
    for (key, texts) in overrides.iter() {
        let command;
        let id = if key.contains(' ') {
            let Some(parsed) = CommandRef::parse_key(key) else { continue };
            command = parsed;

            // The shared keymap prefers exact keys, then the first variant in key order
            if command.key_text() != command.id || overrides.get(&command.id).is_some() || !seen_variant_ids.insert(command.id.clone()) {
                continue;
            }

            command.id.as_str()
        } else {
            key
        };

        let claims_alternate = texts
            .iter()
            .filter_map(|text| craft::keymap::Binding::parse(text).ok())
            .any(|binding| binding.scope_or(&app_scope).is_app() && binding.trigger.effective(platform) == alternate);
        if claims_alternate && bindings().iter().any(|binding| binding.id == id) {
            return false;
        }
    }

    true
}

fn alternate_for(id: &str) -> Option<Chord> {
    (id == "ui.mode.bake").then_some(BAKE_SHORTCUT)
}

/// The linked sets' commands whose default keys the app does not take: Redo's and Select All's (production has Ctrl+Y and
/// none) and the canvas opacity digits.
const FRAMEWORK_DEFAULTS_DROPPED: [&str; 22] = [
    "edit.redo",
    "edit.select_all",
    "toolOpacity.opacity_one",
    "toolOpacity.opacity_two",
    "toolOpacity.opacity_three",
    "toolOpacity.opacity_four",
    "toolOpacity.opacity_five",
    "toolOpacity.opacity_six",
    "toolOpacity.opacity_seven",
    "toolOpacity.opacity_eight",
    "toolOpacity.opacity_nine",
    "toolOpacity.opacity_zero",
    "toolOpacity.second_one",
    "toolOpacity.second_two",
    "toolOpacity.second_three",
    "toolOpacity.second_four",
    "toolOpacity.second_five",
    "toolOpacity.second_six",
    "toolOpacity.second_seven",
    "toolOpacity.second_eight",
    "toolOpacity.second_nine",
    "toolOpacity.second_zero",
];

/// A new default must not displace an explicit assignment later in the action list.
fn yields_to_saved(id: &str) -> bool {
    id.starts_with("ui.manipulator.")
        || id.starts_with("ui.hold.")
        || id.starts_with("viewport.quickMask.")
        || id.starts_with("tool.clone.")
        || matches!(id, "ui.soloTextureSet" | "ui.toggleSymmetry" | "ui.toggleLazy" | "ui.brush.smaller" | "ui.brush.larger" | "file.close" | "ui.quit")
}
/// The catalog for craft-keymap in `bindings()` order, with each label in the interface language.
/// The first listed command wins a shared shortcut in one scope; a menu item's panel scope wins over the
/// app scope inside its instance. A default that yields to the stored shortcuts (`yields_to_saved`) and an
/// alternate default are left out while a stored shortcut of another item holds their chord.
pub(crate) fn catalog(stored: &Overrides, platform: Platform) -> Vec<CommandDef> {
    // The stencil's mouse gestures follow its hold key
    let hold = Hold::Stencil;
    let stencil: Vec<Chord> = match stored.get(hold.binding().id) {
        Some(texts) => texts.iter().filter_map(|text| Chord::parse(text).ok()).collect(),
        None => hold.default_chord(platform).into_iter().collect(),
    };
    bindings()
        .iter()
        .map(|binding| {
            let mut command = CommandDef::new(binding.id, tr(binding.label), home_scope(binding.id));
            if let Some(chord) = default_for(binding, platform).and_then(parse)
                && (!yields_to_saved(binding.id)
                    || (unclaimed(stored, platform, chord)
                        // The layout also accepts + for a saved = key.
                        && (chord.key != craft::keymap::Key::Plus || unclaimed(stored, platform, Chord::new(Mods::NONE, craft::keymap::Key::Equals)))))
            {
                command = command.with_default(craft::keymap::Binding::new(chord));
            }
            if let Some(chord) = alternate_for(binding.id)
                && unclaimed(stored, platform, chord)
            {
                command = command.with_default(craft::keymap::Binding::new(chord));
            }
            // The Export window's buttons run its commands from inside the window, a modal dialog
            if crate::menus::is_export_command(binding.id) {
                command = command.with_modal(craft::keymap::ModalRule::InDialogs);
            }

            command
        })
        .chain(Mouse::ALL.map(|gesture| gesture.command(platform, &stencil)))
        .collect()
}

/// The scope whose keys run the command `id`: its menu item's panel scope, else the app scope.
fn home_scope(id: &str) -> Scope {
    CATALOG.iter().find(|item| item.id == id).and_then(|item| item.scope).and_then(Scope::new).unwrap_or_else(Scope::app)
}

/// The panel scopes of the menu catalog's items.
fn panel_scopes() -> Scopes {
    CATALOG.iter().filter_map(|item| item.scope).fold(Scopes::new(), |scopes, scope| scopes.with_panel(scope))
}

/// craft-keymap's text of a stored shortcut. A symbol that needs Shift is looked up without it, so
/// "Shift+Colon" is ":".
fn override_text(text: &str) -> String {
    match parse(text) {
        Some(chord) => Layout::new().resolve(&KeyInput::new(chord.mods).with_typed(chord.key)).unwrap_or(chord).to_string(),
        None => crate_text(text),
    }
}

/// The id a stored entry is for: its own, or the id a retired one stands for.
pub(crate) fn current_id(id: &str) -> &str {
    RETIRED_IDS.iter().find(|(retired, _)| *retired == id).map_or(id, |(_, current)| *current)
}

/// The stored shortcuts, keys and mouse clicks, as craft-keymap overrides (no line = no shortcut). An entry under a
/// retired id counts for its current id, unless the keymap also holds one under the current id.
fn stored_overrides(keymap: &Keymap) -> Overrides {
    let mut out = Overrides::new();
    for (id, text) in keymap {
        let current = current_id(id);
        if current != id && keymap.contains_key(current) {
            continue;
        }
        let texts = text.lines().map(override_text).collect();

        // The shared keymap enforces its storage limits here
        let _ = out.insert(current, texts);
    }
    out
}

/// The overrides the runtime's key stage receives: the stored shortcuts, and no key for the
/// framework commands whose default keys TextureCraft's own table holds. Ctrl+Q is `ui.quit` and F6
/// is `camera.orthographic` (Shift+F6 stays free for it), so the framework's quit and pane moves are
/// unbound, as is Shift+Tab's panels toggle except tools (TextureCraft has one Hide UI). F and Shift+F are
/// `viewport.frame` and `viewport.frameSelection`, and TextureCraft has no screen modes, so the window's screen-mode
/// cycle keys are unbound too.
pub(crate) fn overrides(keymap: &Keymap) -> Overrides {
    let mut out = stored_overrides(keymap);
    for id in [
        QuitCommand::Quit.id(),
        NavCommand::NextPane.id(),
        NavCommand::PreviousPane.id(),
        ChromeCommand::TogglePanelsKeepTools.id(),
        ScreenModeCommands::Cycle.id(),
        ScreenModeCommands::CycleBack.id(),
    ] {
        if out.get(id).is_none() {
            let _ = out.insert(id, Vec::new());
        }
    }
    out
}

/// The craft-keymap map of `commands` with the stored shortcuts `stored`.
fn keymap_of(commands: Vec<CommandDef>, stored: Overrides, platform: Platform) -> craft::keymap::Keymap {
    craft::keymap::Keymap::new(commands, panel_scopes(), platform).with_overrides(stored).with_delete_keys(craft::keymap::DeleteKeys::Apart)
}

/// The keymap with `keymap`'s shortcuts for `platform`.
pub(crate) fn resolved(keymap: &Keymap, platform: Platform) -> craft::keymap::Keymap {
    let stored = stored_overrides(keymap);
    let commands = catalog(&stored, platform);
    keymap_of(commands, stored, platform)
}

/// Writes the shortcuts of `keymap`, as the shortcuts dialog edited it, back into the stored
/// shortcuts `draft` (the inverse of [`resolved`]): an item without an override has none stored (its defaults), an
/// empty override is "" and each binding, key or click, is a line in the app's notation. Only the items whose
/// shortcuts changed are written, so an entry nobody touched keeps its stored text.
pub(crate) fn stored_from(keymap: &craft::keymap::Keymap, draft: &mut Keymap) {
    let before = stored_overrides(draft);
    let after = keymap.overrides();
    for id in bindings().iter().map(|binding| binding.id).chain(Mouse::ALL.into_iter().map(Mouse::id)) {
        let edited = after.get(id);
        if edited == before.get(id) {
            continue;
        }

        for (retired, _) in RETIRED_IDS.iter().filter(|(_, current)| *current == id) {
            draft.remove(*retired);
        }
        match edited {
            None => {
                draft.remove(id);
            }
            Some(texts) => {
                draft.insert(id.to_owned(), texts.iter().map(|text| app_text(text)).collect::<Vec<_>>().join("\n"));
            }
        }
    }
}

/// The resolved keymap of the stored shortcuts, what the runtime's key stage receives, the viewports' mouse gestures
/// and hold keys, and the clicks bound to commands, built together from the same inputs: the stored shortcuts,
/// the platform and the interface language.
pub struct Bindings {
    stored: Keymap,
    language: &'static str,
    map: craft::keymap::Keymap,
    overrides: Arc<Overrides>,
    catalog: Option<AppCatalog>,
    mouse: [Vec<Click>; Mouse::ALL.len()],
    holds: [Vec<Chord>; Hold::ALL.len()],
    routing: routing::Routing,
    layout: Layout,
    conflicts: OnceLock<BTreeMap<&'static str, &'static Binding>>,
}

impl Default for Bindings {
    fn default() -> Bindings {
        Bindings::built(&Keymap::new(), Platform::current(), crate::i18n::current().code)
    }
}

impl Bindings {
    fn built(keymap: &Keymap, platform: Platform, language: &'static str) -> Bindings {
        let stored = stored_overrides(keymap);
        let commands = catalog(&stored, platform);

        // The runtime rebuilds its keymap when the generation changes, so it covers every input of the rows
        let mut hasher = DefaultHasher::new();
        keymap.hash(&mut hasher);
        platform.hash(&mut hasher);
        language.hash(&mut hasher);
        // PLAN: ch.A5 says `catalog(&self) -> AppCatalog`; `AppCatalog::new` is fallible and has no empty form, so `catalog` returns `Option<AppCatalog>` and hub-state's `frame_input` passes it only when `Some`.
        let catalog = match AppCatalog::new(commands.clone(), hasher.finish()) {
            // No shortcut runs while a text field has the keys, as in production (a bound function key included); the
            // framework's own defaults the app does not take are dropped
            Ok(catalog) => Some(
                FRAMEWORK_DEFAULTS_DROPPED
                    .iter()
                    .fold(catalog.typing_rule(craft::keymap::TypingRule::AllWait), |catalog, id| catalog.replace_defaults(*id, Vec::new())),
            ),
            Err(error) => {
                log::error!("the shortcut catalog was refused: {error:?}");
                None
            }
        };

        let map = keymap_of(commands, stored, platform);
        let holds = Hold::keys(&map);
        let mut mouse = Mouse::resolve(&map);
        // A saved plain left click bound to a command cannot take painting away: the paint gesture keeps it
        let plain = Click::new(Mods::NONE, craft::keymap::Button::Primary);
        if mouse.iter().all(|clicks| !clicks.contains(&plain)) && matches!(map.lookup_click(&Layout::new(), plain, &Active::NONE), Lookup::Run(_)) {
            mouse[Mouse::Tool as usize].push(plain);
        }

        Bindings {
            stored: keymap.clone(),
            language,
            map,
            overrides: Arc::new(overrides(keymap)),
            catalog,
            mouse,
            holds,
            routing: routing::Routing::default(),
            layout: Layout::new(),
            conflicts: OnceLock::new(),
        }
    }

    /// Follows the stored shortcuts, the platform and the interface language; a no-op while none
    /// changed, so the runtime keeps its keymap. A mouse press in progress keeps its gesture.
    pub(crate) fn sync(&mut self, keymap: &Keymap, platform: Platform) {
        let language = crate::i18n::current().code;
        if self.stored != *keymap || self.map.platform() != platform || self.language != language {
            let routing = std::mem::take(&mut self.routing);
            *self = Bindings::built(keymap, platform, language);
            self.routing = routing;
        }
    }

    /// The resolved keymap (the menu bar shows its chords).
    pub(crate) fn map(&self) -> &craft::keymap::Keymap {
        &self.map
    }

    /// The overrides for the runtime's key stage ([`overrides`]); the same `Arc` until [`Self::sync`] rebuilds them.
    pub(crate) fn overrides_arc(&self) -> Arc<Overrides> {
        Arc::clone(&self.overrides)
    }

    /// The command catalog for the runtime's key stage, labels in the interface language. `None`
    /// when the runtime refused it (the error is logged).
    pub(crate) fn catalog(&self) -> Option<AppCatalog> {
        self.catalog.clone()
    }

    pub(crate) fn mouse(&self, action: Mouse, held: egui::Modifiers) -> bool {
        let platform = self.map.platform();
        let mods = Mods::from_egui(&held, platform);
        if let Some((active, mut click)) = self.routing.active {
            // Only a plain tool drag can hand off to the camera when a modifier is pressed
            if active == Mouse::Tool && click.is_plain() && !mods.is_none() {
                click.button = button::from_egui(active.spec(platform).2);
                click.mods = mods;
                return self.mouse[action as usize].contains(&click);
            }
            return active == action;
        }
        let delivered = button::from_egui(action.spec(platform).2);
        self.mouse[action as usize].iter().any(|click| click.key.is_none() && click.mods == mods && click.button == delivered)
    }

    /// A drag keeps its delivered button across a tool-to-camera handoff. When a popup
    /// receives the press first, match the viewport's unmodified button identities instead
    pub(crate) fn pan_button(&self, held: egui::Modifiers) -> Option<egui::PointerButton> {
        let platform = self.map.platform();
        if let Some((active, _)) = self.routing.active {
            return self.mouse(Mouse::Translate, held).then(|| active.spec(platform).2);
        }
        let mods = Mods::from_egui(&held, platform);
        self.mouse[Mouse::Translate as usize].iter().find(|click| click.key.is_none() && click.mods == mods).and_then(|click| button::to_egui(click.button))
    }

    pub(crate) fn stencil_action(&self, shift: bool) -> Option<Mouse> {
        let (active, mut click) = self.routing.active?;
        if matches!(active, Mouse::StencilRotate | Mouse::StencilSnap) && shift != click.mods.shift {
            click.mods.shift = shift;
            let other = if active == Mouse::StencilSnap { Mouse::StencilRotate } else { Mouse::StencilSnap };
            if self.mouse[other as usize].contains(&click.normalized(&self.layout)) {
                return Some(other);
            }
        }

        active.stencil().then_some(active)
    }

    pub(crate) fn platform(&self) -> Platform {
        self.map.platform()
    }

    /// The chords bound to `hold`; the tool host says which of them are down.
    pub(crate) fn hold_chords(&self, hold: Hold) -> &[Chord] {
        &self.holds[hold as usize]
    }

    /// Refresh browser capture from the same bindings the runtime runs.
    #[cfg(any(test, target_arch = "wasm32"))]
    pub(crate) fn sync_captured(&self) {
        refresh_captured(&self.stored, self.map.platform(), || captured_alternates(&self.map));
    }

    fn displaced_default(&self, id: &str) -> bool {
        yields_to_saved(id) && !self.stored.contains_key(id) && self.map.shown_chord(&CommandRef::new(id)).is_none()
    }

    /// The shortcut text of item `id` for menus, buttons and tooltips; none while a stored shortcut of another item
    /// displaced its default.
    pub(crate) fn hint(&self, id: &str) -> Option<Cow<'_, str>> {
        if self.displaced_default(id) {
            return None;
        }

        let platform = self.map.platform();
        shortcut_of_for(&self.stored, id, platform).map(|key| display_for(key, platform))
    }

    /// "Label (Shortcut)" for a button's tooltip.
    pub(crate) fn tip(&self, label: &str, id: &str) -> String {
        match self.hint(id) {
            Some(key) => format!("{label} ({key})"),
            None => label.to_owned(),
        }
    }

    /// The first conflicting action for each shortcut, computed only when a checker needs it. The shortcuts dialog
    /// marks the rows itself; this is what the Settings window's OK and its error read.
    fn conflicts(&self) -> &BTreeMap<&'static str, &'static Binding> {
        self.conflicts.get_or_init(|| bindings().iter().filter_map(|binding| self.find_conflict(binding).map(|other| (binding.id, other))).collect())
    }

    fn find_conflict(&self, b: &Binding) -> Option<&'static Binding> {
        let clash = self.map.conflicts_with(&CommandRef::new(b.id)).into_iter().find(|c| c.kind == ConflictKind::Clash);
        if let Some(clash) = clash {
            return bindings().iter().find(|x| x.id == clash.b.0.id);
        }

        // The reserved keys of paused computation and animation count against every key of the item
        self.map.bindings(&CommandRef::new(b.id)).iter().find_map(|key| key.trigger.chord().and_then(reserved_by))
    }
}

/// Bind `b` to `value` ("" = no shortcut); the default is stored as no override.
pub fn rebind(keymap: &mut Keymap, b: &Binding, value: &str) {
    rebind_for(keymap, b, value, Platform::current());
}

fn rebind_for(keymap: &mut Keymap, b: &Binding, value: &str, platform: Platform) {
    if default_for(b, platform).unwrap_or("") == value {
        keymap.remove(b.id);
    } else {
        keymap.insert(b.id.to_owned(), value.to_owned());
    }
}

/// The keymap, platform and shortcuts for the web build's `keydown` listener.
static CAPTURED: std::sync::Mutex<Option<(Keymap, Platform, Vec<KeyboardShortcut>)>> = std::sync::Mutex::new(None);

/// Refresh [`captured`] from stored shortcuts for the current platform.
pub fn sync_captured(keymap: &Keymap) {
    let platform = Platform::current();
    refresh_captured(keymap, platform, || captured_alternates(&resolved(keymap, platform)));
}

const CAPTURE_ALTERNATES: [Chord; 1] = [BAKE_SHORTCUT];

fn captured_alternates(map: &craft::keymap::Keymap) -> [bool; 1] {
    CAPTURE_ALTERNATES.map(|key| !matches!(map.lookup(&key, false, &Active::NONE), Lookup::None))
}

fn refresh_captured(keymap: &Keymap, platform: Platform, alternate_bound: impl FnOnce() -> [bool; 1]) {
    let mut captured = CAPTURED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if captured.as_ref().is_some_and(|(stored, stored_platform, _)| stored == keymap && *stored_platform == platform) {
        return;
    }

    // Copy, cut and paste stay with the browser because egui reads clipboard events
    let clipboard = [Key::C, Key::V, Key::X];
    let mut keys: Vec<KeyboardShortcut> = bindings()
        .iter()
        .flat_map(|binding| keymap.get(binding.id).map(String::as_str).or_else(|| default_for(binding, platform)).unwrap_or_default().lines())
        .filter_map(parse)
        .filter(|chord| !CAPTURE_ALTERNATES.contains(&chord.effective(platform)))
        .map(|chord| chord.to_egui_shortcut())
        .filter(|shortcut| {
            let function_key = shortcut.logical_key.name().strip_prefix('F').is_some_and(|number| number.parse::<u8>().is_ok());
            let clipboard_key = shortcut.modifiers.command && !shortcut.modifiers.shift && clipboard.contains(&shortcut.logical_key);
            (shortcut.modifiers.command || shortcut.modifiers.alt || function_key) && !clipboard_key
        })
        .collect();

    // Only admitted bindings can claim the alternate for the app
    for (chord, bound) in CAPTURE_ALTERNATES.into_iter().zip(alternate_bound()) {
        if bound {
            keys.push(chord.to_egui_shortcut());
        }
    }

    log::debug!("browser shortcuts taken over: {}", keys.len());
    *captured = Some((keymap.clone(), platform, keys));
}

/// Whether a key press is one of the app's shortcuts the browser must leave alone.
pub fn captured(mods: Modifiers, key: Key) -> bool {
    let captured = CAPTURED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some((_, platform, keys)) = captured.as_ref() else { return false };

    keys.iter().filter(|shortcut| shortcut.logical_key == key).any(|shortcut| {
        // A shifted key must not take over an unrelated browser action
        if matches!(key, Key::Z | Key::B) {
            Mods::from_egui(&mods, *platform) == Mods::from_egui(&shortcut.modifiers, *platform)
        } else {
            mods.matches_logically(shortcut.modifiers)
        }
    })
}

/// The reference's shortcut text of `text`: `>` and `<` are the shifted Period and Comma keys.
pub fn shown(text: &str) -> Cow<'_, str> {
    display_for(text, Platform::current())
}

fn display_for(text: &str, platform: Platform) -> Cow<'_, str> {
    match text {
        "Plus" => Cow::Borrowed("+"),
        "Minus" => Cow::Borrowed("-"),
        "OpenBracket" => Cow::Borrowed("["),
        "CloseBracket" => Cow::Borrowed("]"),
        "Shift+Period" => Cow::Borrowed(">"),
        "Shift+Comma" => Cow::Borrowed("<"),
        _ if platform.is_mac() && text.contains('+') => parse(text).map_or(Cow::Borrowed(text), |key| Cow::Owned(key.display(platform))),
        _ => Cow::Borrowed(text),
    }
}

/// Whether the shortcuts in `edited` (kept in step with the working copy) have an item that
/// shares its shortcut with another.
pub(crate) fn has_conflict(edited: &Bindings) -> bool {
    !edited.conflicts().is_empty()
}

/// Follow `keymap` with the checker of the Settings window.
pub(crate) fn follow(edited: &mut Bindings, keymap: &Keymap, ctx: &egui::Context) {
    edited.sync(keymap, craft::keymap::egui::platform(ctx));
}

/// The viewports' gestures that are not clicks the dialog edits, as (gesture, what it does) rows: the wheel, the hold
/// keys that combine with a click, and the path tool's keys.
pub(crate) fn fixed_gestures(keymap: &Keymap, platform: Platform) -> Vec<(String, String)> {
    let map = resolved(keymap, platform);
    let held = |action: Hold| {
        shortcut_of_for(keymap, action.binding().id, platform).map(|key| display_for(key, platform)).unwrap_or_else(|| Cow::Borrowed(tr("Unassigned")))
    };
    let clone = held(Hold::CloneSource);
    let mac = platform.is_mac();
    let left = Mouse::Tool.describe(&map);
    let mut rows: Vec<(String, String)> = vec![
        (tr("Wheel").into(), tr("Zoom").into()),
        (tr("Shift + wheel").into(), tr("Brush size").into()),
        (tr(if mac { "Command + wheel" } else { "Ctrl + wheel" }).into(), tr("Brush size (wheel up smaller, down larger)").into()),
        (trf("Shift + {button}", &[("button", &Mouse::Size.describe(&map))]), tr("Brush size and hardness in fine steps").into()),
        (trf("{key} + {button}", &[("key", &clone), ("button", &left)]), tr("Clone: pick the point to copy from").into()),
        (held(Hold::IgnoreStencil).into_owned(), tr("Ignore stencil for the next brush stroke").into()),
        (held(Hold::Resume).into_owned(), tr("Continue from the previous stroke").into()),
        (tr("Click (Path tool)").into(), tr("Path: add a point; on the curve it inserts one").into()),
        (tr("LMB drag on a point (Path tool)").into(), tr("Path: move the point").into()),
        (tr("Click the first point (Path tool)").into(), tr("Path: close it (needs 3 points)").into()),
        ("Enter".into(), tr("Path: apply it with the brush").into()),
        ("Backspace".into(), tr("Path: remove the selected or last point").into()),
        ("Esc".into(), tr("Cancel the stroke").into()),
        (tr("Esc (Path tool)").into(), tr("Path: cancel it").into()),
    ];
    if let Some(pick) = shortcut_of_for(keymap, "ui.pickLayer", platform) {
        rows.push((trf("{key} + {button}", &[("key", &display_for(pick, platform)), ("button", &left)]), tr("Select the layer under the cursor").into()));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft::keymap::Key as K;
    use egui::Event;

    #[test]
    fn the_browser_leaves_app_shortcuts_alone_but_keeps_the_clipboard() {
        let mut resolved = bindings_for(&Keymap::from([("file.close".into(), "Alt+W".into())]));
        resolved.sync_captured();
        let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
        assert!(captured(Modifiers::ALT, Key::W));
        assert!(captured(Modifiers::NONE, Key::F9));
        assert!(!captured(ctrl, Key::C), "clipboard keys reach the browser");
        assert!(!captured(Modifiers::NONE, Key::M), "plain keys need no capture");

        resolved.sync(&Keymap::new(), Platform::Mac);
        resolved.sync_captured();

        let command = Modifiers::MAC_CMD | Modifiers::COMMAND;
        assert!(captured(command | Modifiers::SHIFT, Key::B));
        assert!(!captured(ctrl | Modifiers::SHIFT, Key::B), "physical Control on macOS does not run Bake");
    }

    #[test]
    fn shortcuts_round_trip_through_parse_and_format() {
        for b in bindings() {
            if let Some(s) = b.default {
                let chord = parse(s).unwrap_or_else(|| panic!("{} has an unparsable shortcut {s}", b.id));
                assert_eq!(format_shortcut(&chord.to_egui_shortcut()), s);
            }
        }
    }

    fn bindings_for(keymap: &Keymap) -> Bindings {
        let mut out = Bindings::default();
        out.sync(keymap, Platform::Windows);
        out
    }

    fn binding(id: &str) -> &'static Binding {
        bindings().iter().find(|b| b.id == id).unwrap()
    }

    /// The other action `b` shares its shortcut with in `checker`: what makes the Settings window refuse OK
    fn conflict(checker: &Bindings, b: &Binding) -> Option<&'static Binding> {
        checker.conflicts().get(b.id).copied()
    }

    /// The command a press of `chord` runs with `keymap`'s shortcuts: the catalog and overrides the
    /// runtime's key stage gets.
    fn runs_on(keymap: &Keymap, platform: Platform, chord: Chord) -> Option<String> {
        match resolved(keymap, platform).lookup(&chord, false, &Active::NONE) {
            Lookup::Run(command) => Some(command.id),
            _ => None,
        }
    }

    fn runs(keymap: &Keymap, mods: Mods, key: K) -> Option<String> {
        runs_on(keymap, Platform::Windows, Chord::new(mods, key))
    }

    const CMD_SHIFT: Mods = Mods { shift: true, ..Mods::CMD };

    #[test]
    fn tool_handoff_and_stencil_snap_follow_the_initiating_chord() {
        let mut keys = bindings_for(&Keymap::from([("mouse.tool".into(), "Alt+K+LMB\nLMB".into())]));
        let start = |action, text: &str| (action, Click::parse(&crate_text(text)).unwrap().effective(Platform::Windows));
        keys.routing.active = Some(start(Mouse::Tool, "Alt+K+LMB"));
        assert!(keys.mouse(Mouse::Tool, Modifiers::ALT));
        assert!(!keys.mouse(Mouse::Rotate, Modifiers::ALT));
        keys.routing.active = Some(start(Mouse::Tool, "LMB"));
        assert!(keys.mouse(Mouse::Rotate, Modifiers::ALT));

        keys.routing.active = Some(start(Mouse::Tool, "RMB"));
        assert!(keys.mouse(Mouse::Rotate, Modifiers::ALT));
        assert!(!keys.mouse(Mouse::Zoom, Modifiers::ALT));

        keys.routing.active = Some(start(Mouse::StencilRotate, "S+LMB"));
        assert_eq!(keys.stencil_action(true), Some(Mouse::StencilSnap));
        keys.routing.active = Some(start(Mouse::StencilSnap, "Shift+S+LMB"));
        assert_eq!(keys.stencil_action(false), Some(Mouse::StencilRotate));
        keys.sync(&Keymap::from([("mouse.stencil.snap".into(), "K+RMB".into())]), Platform::Windows);
        keys.routing.active = Some(start(Mouse::StencilRotate, "S+LMB"));
        assert_eq!(keys.stencil_action(true), Some(Mouse::StencilRotate));
    }

    #[test]
    fn shift_used_to_type_the_stencil_key_does_not_change_the_drag() {
        let ctx = egui::Context::default();
        let mut keys = bindings_for(&Keymap::from([("ui.hold.stencil".into(), "Colon".into())]));
        for (button, expected) in [(egui::PointerButton::Secondary, Mouse::StencilScale), (egui::PointerButton::Primary, Mouse::StencilRotate)] {
            let mut input = egui::RawInput::default();
            input.events = vec![
                press_at(Key::Colon, Key::Semicolon, Modifiers::SHIFT),
                Event::PointerButton { pos: egui::pos2(30.0, 30.0), button, pressed: true, modifiers: Modifiers::SHIFT },
            ];
            keys.route_buttons(&ctx, &mut input, false, |_| true);
            assert_eq!(keys.stencil_action(true), Some(expected));
        }
    }

    #[test]
    fn repeated_mouse_commands_stay_interleaved_with_keyboard_commands() {
        let ctx = egui::Context::default();
        let pos = egui::pos2(30.0, 30.0);
        let mut keys = bindings_for(&Keymap::from([("ui.mode.paint".into(), "Shift+K+MMB".into())]));
        let click = |pressed| Event::PointerButton { pos, button: egui::PointerButton::Middle, pressed, modifiers: Modifiers::SHIFT };
        let mut input = egui::RawInput::default();
        input.events = vec![
            Event::PointerMoved(pos),
            press(Key::ShiftLeft, Modifiers::SHIFT),
            press(Key::K, Modifiers::SHIFT),
            click(true),
            click(false),
            click(true),
            click(false),
            press(Key::F10, Modifiers::NONE),
            Event::Key { key: Key::F10, physical_key: None, pressed: false, modifiers: Modifiers::NONE, repeat: false },
            click(true),
            click(false),
        ];
        keys.route_buttons(&ctx, &mut input, false, |_| true);
        // The key stage fires F10 from its place among the pass's events
        let f10 = input.events.iter().position(|event| matches!(event, Event::Key { key: Key::F10, pressed: true, .. }));
        let fired = vec![(f10, "ui.mode.render")];
        assert_eq!(in_input_order(fired, keys.take_clicked()), ["ui.mode.paint", "ui.mode.paint", "ui.mode.render", "ui.mode.paint"]);
    }

    #[test]
    fn mac_control_round_trips_separately_from_command() {
        let physical = format_shortcut(&KeyboardShortcut::new(Modifiers::CTRL, Key::K));
        let command = format_shortcut(&KeyboardShortcut::new(Modifiers::MAC_CMD | Modifiers::COMMAND, Key::K));
        assert_ne!(display_for(&physical, Platform::Mac), display_for(&command, Platform::Mac));
        let keymap = Keymap::from([("file.save".into(), physical), ("file.open".into(), command)]);
        assert_eq!(runs_on(&keymap, Platform::Mac, Chord::new(Mods::CTRL, K::K)).as_deref(), Some("file.save"));
        assert_eq!(runs_on(&keymap, Platform::Mac, Chord::new(Mods::CMD, K::K)).as_deref(), Some("file.open"));
    }

    #[test]
    fn a_saved_command_displaces_the_quick_mask_default_in_dispatch_and_settings() {
        assert_eq!(runs(&Keymap::new(), Mods::NONE, K::I).as_deref(), Some("viewport.quickMask.invert"));

        let keymap = Keymap::from([("mask.invert".into(), "I".into())]);
        assert_eq!(runs(&keymap, Mods::NONE, K::I).as_deref(), Some("mask.invert"));
        assert!(bindings_for(&keymap).hint("viewport.quickMask.invert").is_none());
    }

    #[test]
    fn the_shortcuts_dialog_writes_back_every_alternative_keys_and_clicks() {
        let platform = Platform::Windows;
        let mut edited = Overrides::new();
        assert!(edited.insert("file.save", vec!["F7".to_owned(), "F8".to_owned(), "Shift+LMB".to_owned()]));
        let map = keymap_of(catalog(&edited, platform), edited, platform);

        let mut draft = Keymap::new();
        stored_from(&map, &mut draft);

        let lines: Vec<&str> = draft["file.save"].lines().collect();
        assert_eq!(lines, ["F7", "F8", "Shift+LMB"]);
    }

    #[test]
    fn a_stored_click_replaces_the_default_click_of_a_gesture() {
        let click = |keymap: &Keymap, click: Click| match resolved(keymap, Platform::Windows).lookup_click(&Layout::new(), click, &Active::NONE) {
            Lookup::Run(command) => Some(command.id),
            _ => None,
        };
        let shift_left = Click::new(Mods::SHIFT, craft::keymap::Button::Primary);
        let shift_middle = Click::new(Mods::SHIFT, craft::keymap::Button::Middle);
        assert_eq!(click(&Keymap::new(), shift_left).as_deref(), Some("mouse.line"));

        let keymap = Keymap::from([("mouse.line".into(), "Shift+MMB".into())]);
        assert_eq!(click(&keymap, shift_middle).as_deref(), Some("mouse.line"));
        assert_ne!(click(&keymap, shift_left).as_deref(), Some("mouse.line"), "the default click is gone");
    }

    #[test]
    fn saved_shortcuts_win_over_both_clone_modes_regardless_of_command_order() {
        for platform in [Platform::Mac, Platform::Windows] {
            for (clone, key, mods) in [("tool.clone.relative", "6", Mods::NONE), ("tool.clone.absolute", "Ctrl+6", Mods::CMD)] {
                let mut keys = Bindings::default();
                keys.sync(&Keymap::new(), platform);
                let chord = Chord::new(mods, K::Num6);
                assert_eq!(runs_on(&Keymap::new(), platform, chord).as_deref(), Some(clone));

                for saved in ["layer.flatten", "viewport.frameSelection", "camera.bookmark1"] {
                    let map = Keymap::from([("tool.clone".into(), "K".into()), (saved.into(), key.into())]);
                    keys.sync(&map, platform);

                    assert_eq!(runs_on(&map, platform, chord).as_deref(), Some(saved), "{platform:?} {key}");
                    assert!(!has_conflict(&keys), "{saved} must leave Settings usable");
                    assert!(keys.displaced_default(clone));
                    assert!(keys.hint(clone).is_none());
                }
            }
        }
    }

    #[test]
    fn new_defaults_leave_saved_keys_available_without_settings_conflicts() {
        // Exercise the added defaults independently of the catalog's precedence rule
        let actions = [
            "file.close",
            "ui.quit",
            "ui.manipulator.toggle",
            "ui.manipulator.grow",
            "ui.manipulator.shrink",
            "ui.manipulator.space",
            "ui.manipulator.translate",
            "ui.manipulator.rotate",
            "ui.manipulator.scale",
            "ui.manipulator.surface",
            "ui.soloTextureSet",
            "ui.toggleSymmetry",
            "ui.toggleLazy",
            "ui.brush.smaller",
            "ui.brush.larger",
            "viewport.quickMask.toggleEdit",
            "viewport.quickMask.clear",
            "viewport.quickMask.invert",
            "ui.hold.stencil",
            "ui.hold.clone",
            "ui.hold.ignoreStencil",
            "ui.hold.resume",
            "tool.clone.relative",
            "tool.clone.absolute",
        ];
        let saved = "viewport.frameSelection";
        for platform in [Platform::Mac, Platform::Windows] {
            let mut keys = Bindings::default();
            for action in actions {
                let key = default_for(binding(action), platform).unwrap();
                keys.sync(&Keymap::from([(saved.into(), key.into())]), platform);

                assert_eq!(keys.map.holder(&parse(key).unwrap()), Some(CommandRef::new(saved)), "{action} on {platform:?}");
                assert!(conflict(&keys, binding(saved)).is_none(), "{action} on {platform:?}");
                assert!(keys.hint(action).is_none(), "{action} on {platform:?}");
            }
        }
    }

    #[test]
    fn recording_close_uses_the_runtime_platform() {
        let close = binding("file.close");
        let mut keymap = Keymap::new();
        for (platform, custom, default) in [(Platform::Mac, "Ctrl+F4", "Ctrl+W"), (Platform::Windows, "Ctrl+W", "Ctrl+F4")] {
            rebind_for(&mut keymap, close, custom, platform);
            let mut keys = bindings_for(&keymap);
            keys.sync(&keymap, platform);
            assert_eq!(keys.map().shown_chord(&CommandRef::new(close.id)), parse(custom));
            rebind_for(&mut keymap, close, default, platform);
            assert!(!keymap.contains_key(close.id));
        }
    }

    fn press(key: Key, modifiers: Modifiers) -> Event {
        Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
    }

    fn press_at(key: Key, physical: Key, modifiers: Modifiers) -> Event {
        Event::Key { key, physical_key: Some(physical), pressed: true, repeat: false, modifiers }
    }

    #[test]
    fn a_second_default_key_yields_to_the_stored_shortcuts() {
        let second = |keymap: &Keymap| runs(keymap, CMD_SHIFT, K::B);
        let mut keymap = Keymap::new();

        assert_eq!(second(&keymap).as_deref(), Some("ui.mode.bake"));

        // Another item the user put on that key keeps it, without a shared-shortcut warning
        keymap.insert("file.save".into(), "Control+Shift+B".into());
        assert_eq!(second(&keymap).as_deref(), Some("file.save"));
        assert!(conflict(&bindings_for(&keymap), binding("file.save")).is_none());

        // Changing or clearing Bake replaces both of its keys
        for stored in ["F7", ""] {
            keymap = Keymap::from([("ui.mode.bake".into(), stored.into())]);
            assert_eq!(second(&keymap), None, "Bake stored as {stored:?}");
        }

        rebind(&mut keymap, binding("ui.mode.bake"), "F8");
        assert_eq!(second(&keymap).as_deref(), Some("ui.mode.bake"), "reset restores the second key");
    }

    #[test]
    fn a_shadowed_override_does_not_take_bakes_second_key() {
        let mut keymap = Keymap::from([("file.save {}".into(), "Ctrl+Shift+B".into()), ("file.save".into(), "F7".into())]);
        let mut checker = bindings_for(&keymap);
        let second = |map: &craft::keymap::Keymap| match map.lookup(&Chord::new(CMD_SHIFT, K::B), false, &Active::NONE) {
            Lookup::Run(command) => Some(command.id),
            _ => None,
        };

        assert_eq!(second(checker.map()).as_deref(), Some("ui.mode.bake"));

        keymap.remove("file.save");
        checker.sync(&keymap, Platform::Windows);

        assert_eq!(second(checker.map()).as_deref(), Some("file.save"));
    }

    #[test]
    fn a_saved_keymap_from_before_every_command_was_bindable_still_loads() {
        let old: Keymap = serde_json::from_str(r#"{"file.save":"F5","edit.undo":"","ui.layout.3d":"Ctrl+Shift+H"}"#).unwrap();
        for platform in [Platform::Mac, Platform::Windows] {
            let run = |mods, key| runs_on(&old, platform, Chord::new(mods, key));

            assert_eq!(run(Mods::NONE, K::F5).as_deref(), Some("file.save"), "{platform:?}");
            assert_eq!(run(Mods::CMD, K::Z), None, "Undo stays cleared on {platform:?}");
            assert_eq!(run(CMD_SHIFT, K::H).as_deref(), Some("ui.layout.3d"), "{platform:?}");
            if platform.is_mac() {
                assert_eq!(run(Mods { shift: true, ..Mods::CTRL }, K::H), None, "a saved Ctrl is Command on macOS, not physical Control");
            }
        }
    }

    #[test]
    fn every_command_is_listed_at_most_once() {
        let mut seen = std::collections::BTreeSet::new();
        for b in bindings() {
            assert!(seen.insert(b.id), "{} appears twice", b.id);
        }
        assert!(Bindings::default().catalog().is_some(), "the runtime accepts the shortcut catalog");
    }
}
