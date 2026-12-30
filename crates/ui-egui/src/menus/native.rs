//! Native macOS menus from the same menu model the in-window bar shows ([`super::model`]), with the current shortcut
//! assignments and command states.

use craft::keymap::{CommandRef, Platform};
use craft::menu::{Gate, Item, ItemRole, LanguageChoice, LanguageLabels, LanguageMenu, LanguageRow, Layout, LayoutOptions, MenuBar, MenuRole, Node};
use craft::ui::runtime::overlay::{OpenFilter, any_open};
use craft::ui::runtime::windows::WindowHost;
use serde_json::{Value, json};

use super::{CATALOG, RECENT_OPEN, checked, enabled, invoke};
use crate::TextureCraftApp;
use crate::i18n::{self, tr};
use crate::theme::Brightness;

/// The Help items the app menu shows after About, with the labels they have there.
const APP_MENU_LINKS: [(&str, &str); 2] = [("ui.help.checkForUpdates", "Check for Updates…"), ("ui.help.discord", "Join the ArtCraft Discord…")];

pub(crate) fn install(app: &mut TextureCraftApp, ctx: &egui::Context) {
    app.bindings.sync(&app.ui.keymap, Platform::Mac);
    super::sync(app, ctx);
    let bar = layout(app).bar;
    app.native_menu = craft::menu::mac::install(ctx, &bar);
    // The minimal menu still sends Quit through the window's unsaved-changes prompt.
    if app.native_menu.is_none()
        && let Err(error) = craft::menu::mac::install_app_menu(ctx, crate::os_window::name())
    {
        log::warn!("could not install the app menu: {error}");
    }
}

fn language(app: &TextureCraftApp) -> Node {
    let current = match app.ui.prefs.language.as_str() {
        i18n::SYSTEM_LANGUAGE => LanguageChoice::Automatic,
        code => LanguageChoice::Code(code.to_owned()),
    };
    let rows = i18n::LANGUAGES.iter().filter(|lang| i18n::available(lang.code)).map(|lang| LanguageRow::new(lang.code, lang.name)).collect();
    let mut labels = LanguageLabels::default();
    labels.automatic = tr("Default (System Language)").into();
    LanguageMenu::new(rows, current).submenu(&labels)
}

fn brightness(app: &TextureCraftApp) -> Node {
    let rows = Brightness::ALL
        .into_iter()
        .map(|level| {
            let command = CommandRef::with_params("ui.brightness", json!({"level": level.label()}));
            Item::new(command, tr(level.label())).radio(level == app.ui.prefs.brightness).into()
        })
        .collect();
    Node::submenu(tr("Appearance"), rows).role(ItemRole::Appearance)
}

type States = [(bool, Option<bool>); CATALOG.len()];

fn states(app: &TextureCraftApp) -> States {
    std::array::from_fn(|at| {
        let id = CATALOG[at].id;
        (!id.is_empty() && enabled(app, id), checked(app, id))
    })
}

/// The menu bar the window shows (its states and keys applied by [`super::sync`]), laid out as a Mac app's: the app
/// menu takes About, Settings and Quit, and the Help links after About; Edit ends with the language and appearance.
fn layout(app: &TextureCraftApp) -> Layout {
    let keymap = app.bindings.map();
    let mut bar: MenuBar = (*app.menu_bar).clone();
    let mut links: Vec<Node> = Vec::new();
    for menu in &mut bar.menus {
        menu.children.retain(|node| !matches!(node, Node::Item(item) if APP_MENU_LINKS.iter().any(|(id, _)| item.command.id == *id)));
    }
    for (id, label) in APP_MENU_LINKS {
        if CATALOG.iter().any(|item| item.id == id) {
            let command = CommandRef::new(id);
            let mut link = Item::new(command.clone(), tr(label)).english(label).enabled(enabled(app, id));
            link.shortcut = keymap.shown_chord(&command);
            links.push(Node::Item(link));
        }
    }
    for (name, role) in [("File", MenuRole::File), ("Edit", MenuRole::Edit), ("Window", MenuRole::Window), ("Help", MenuRole::Help)] {
        bar.tag_menu(tr(name), role);
    }
    bar.tag_item(&CommandRef::new("ui.about"), ItemRole::About);
    bar.tag_item(&CommandRef::new("ui.settings"), ItemRole::Settings);
    bar.tag_item(&CommandRef::new("ui.quit"), ItemRole::Quit);
    for menu in &mut bar.menus {
        if menu.role == MenuRole::Edit {
            menu.children.extend([language(app), brightness(app)]);
        }
    }
    let label = |s| tr(s).to_owned();
    let keys = |chord: &craft::keymap::Chord| keymap.holder(chord);
    let options = LayoutOptions::new(crate::os_window::name()).label(&label).keys(&keys);
    let mut layout = craft::menu::mac_layout(&bar, &options);
    if let Some(menu) = layout.bar.menus.first_mut() {
        // mac_layout supplies Cmd+Q. An explicit replacement or removal still belongs to the user.
        for node in &mut menu.children {
            if let Node::Item(item) = node
                && item.role == Some(ItemRole::Quit)
                && app.ui.keymap.contains_key(&item.command.id)
            {
                item.shortcut = keymap.shown_chord(&item.command);
                item.layout_shortcut = false;
            }
        }
        if let Some(at) = menu.children.iter().position(|n| matches!(n, Node::Item(item) if item.role == Some(ItemRole::About))) {
            menu.children.splice(at + 1..at + 1, links);
        }
    }
    layout
}

/// What the native menus may run now: nothing but the system items while a modal dialog is open or the shortcuts dialog
/// records a chord.
fn gate(app: &TextureCraftApp, ctx: &egui::Context) -> Gate {
    let recording = app.ui.windows.settings_draft.as_ref().is_some_and(crate::settings_window::shortcuts_page::recording);
    Gate::default().modal(any_open(ctx, OpenFilter::Modal)).recording_shortcut(recording).text_editing(WindowHost::of(ctx).typing())
}

pub(crate) fn clicks(app: &mut TextureCraftApp, ctx: &egui::Context) {
    let Some(native) = &mut app.native_menu else { return };
    for command in native.take_clicks(ctx) {
        if !gate(app, ctx).allows_command(&command) {
            continue;
        }
        match command.id.as_str() {
            craft::menu::LANGUAGE_COMMAND => {
                let code = match LanguageChoice::from_command(&command) {
                    Some(LanguageChoice::Automatic) => i18n::SYSTEM_LANGUAGE.into(),
                    Some(LanguageChoice::Code(code)) => code,
                    _ => continue,
                };
                i18n::set_language(&code);
                app.ui.prefs.language = code;
            }
            "ui.brightness" => {
                if let Some(level) = Brightness::ALL.into_iter().find(|level| command.params["level"] == level.label()) {
                    app.ui.prefs.brightness = level;
                }
            }
            RECENT_OPEN => {
                if let Some(path) = command.params.get("path").and_then(Value::as_str) {
                    crate::windows::open_path(app, path);
                }
            }
            id => invoke(app, ctx, id),
        }
    }
}

pub(crate) fn sync(app: &mut TextureCraftApp, ctx: &egui::Context) {
    let Some(mut native) = app.native_menu.take() else { return };
    native.set_gate(gate(app, ctx));
    // Settings can apply a new binding in the UI pass, after the frame's key stage.
    app.bindings.sync(&app.ui.keymap, Platform::Mac);
    let states = states(app);
    let prefs = &app.ui.prefs;
    let project = (app.session.project_open, app.session.tool.tool.label(), &app.ui.recent);
    let inputs = (project, prefs.language.as_str(), prefs.brightness.label(), &app.ui.keymap, &states);
    native.sync_with(&inputs, || layout(app));
    app.native_menu = Some(native);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_menu_keeps_file_and_yields_the_settings_key_to_a_saved_command() {
        let session = texturecraft_engine::Session::closed().unwrap();
        let mut harness =
            egui_kittest::Harness::builder().with_context_setup(crate::framework::install_headless).build_eframe(|cc| TextureCraftApp::new(cc, session));
        let ctx = harness.ctx.clone();
        let app = harness.state_mut();
        let recent = "recent.tcraft";
        app.ui.recent.push(recent.into());
        app.ui.keymap.insert("file.open".into(), "Ctrl+Comma".into());
        app.ui.keymap.insert("ui.quit".into(), String::new());
        app.bindings.sync(&app.ui.keymap, Platform::Mac);
        super::super::sync(app, &ctx);
        let bar = layout(app).bar;
        let [application, file, ..] = &bar.menus[..] else { panic!("missing menu") };
        assert_eq!(application.role, MenuRole::App);
        assert_eq!(file.role, MenuRole::File);
        let file = MenuBar::new(vec![file.clone()]);
        assert!(file.find(&CommandRef::with_params(RECENT_OPEN, json!({"path": recent}))).is_some());
        assert_eq!(file.find(&CommandRef::new("file.open")).unwrap().shortcut, crate::keymap::parse("Ctrl+Comma"));
        assert!(bar.find(&CommandRef::new("ui.settings")).unwrap().shortcut.is_none());
        assert!(bar.find(&CommandRef::new("ui.quit")).unwrap().shortcut.is_none());
        for id in ["ui.about", "ui.help.checkForUpdates", "ui.help.discord", "ui.settings", "ui.quit"] {
            assert!(application.children.iter().any(|n| matches!(n, Node::Item(item) if item.command.id == id)), "{id}");
            assert_eq!(bar.items().iter().filter(|item| item.command.id == id).count(), 1, "{id}");
        }
    }
}
