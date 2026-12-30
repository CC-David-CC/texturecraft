//! The strip at the top of the window: the app icon at the very left, the menus and the mode label. It is
//! craft-ui's `shell::TitleBar`: where the app draws the frame its free area moves the window, follows the system's
//! double-click setting and carries the caption buttons of the desktop's layout; where the system draws the frame it
//! is the menu bar. The window's grips resize it.
//!
//! Who draws the frame is decided once at startup ([`TitleBar::decide`]): Windows draws no OS
//! frame, macOS keeps its traffic lights over the strip (a full-size content view with a hidden
//! title), Linux and the BSDs follow craft-window's probe (the app draws the frame where the
//! compositor leaves it to the app, as GNOME does). `TEXTURECRAFT_TITLEBAR=app` or `=system`
//! overrides that, and Settings › Interface › System title bar brings the OS frame back on the
//! next start. The web build has no window frame: the strip is the menu bar.

use craft::ui::contract::Show as _;
use craft::ui::display::{Picture, Shade, Text};
use craft::ui::runtime::windows::{WindowAction, WindowHost};
use craft::window::policy::{Decision, TitleBarPref};
use craft::window::{Frame, Layout};
use egui::{Color32, Ui, ViewportId};

use crate::TextureCraftApp;
use crate::i18n::tr;
use crate::state::Mode;

/// Who draws the window's title bar.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum TitleBar {
    /// The system (or the browser) draws it: the strip is the menu bar.
    #[default]
    System,
    /// macOS: the traffic lights sit over the strip, which keeps room for them at its left.
    Integrated,
    /// No OS frame: the strip is the title bar, with the window buttons in this layout.
    App(Layout),
}

/// The app icon's PNGs (`assets/app-icon/hicolor`), smallest first, by side in pixels
const ICONS: [(f32, &[u8]); 5] = [
    (16.0, include_bytes!("../../../assets/app-icon/hicolor/16x16/apps/ai.storyteller.texturecraft.png")),
    (24.0, include_bytes!("../../../assets/app-icon/hicolor/24x24/apps/ai.storyteller.texturecraft.png")),
    (32.0, include_bytes!("../../../assets/app-icon/hicolor/32x32/apps/ai.storyteller.texturecraft.png")),
    (48.0, include_bytes!("../../../assets/app-icon/hicolor/48x48/apps/ai.storyteller.texturecraft.png")),
    (64.0, include_bytes!("../../../assets/app-icon/hicolor/64x64/apps/ai.storyteller.texturecraft.png")),
];

/// The override variable's prefix: `TEXTURECRAFT_TITLEBAR`.
const PREFIX: craft::window::Prefix = craft::window::Prefix::new("TEXTURECRAFT");

/// The Nightly strip's icon PNGs, same sizes: the deeper background tells the two windows apart at
/// a glance and matches the packaged Nightly icon.
const NIGHTLY_ICONS: [(f32, &[u8]); 5] = [
    (16.0, include_bytes!("../../../assets/app-icon/nightly/16.png")),
    (24.0, include_bytes!("../../../assets/app-icon/nightly/24.png")),
    (32.0, include_bytes!("../../../assets/app-icon/nightly/32.png")),
    (48.0, include_bytes!("../../../assets/app-icon/nightly/48.png")),
    (64.0, include_bytes!("../../../assets/app-icon/nightly/64.png")),
];

impl TitleBar {
    /// Decide who draws the title bar; call once at startup, before the window is created, and
    /// hand the decision to the window ([`viewport`]) and the runtime (`framework::install`).
    /// `system` is Settings › Interface › System title bar; `backend` is the one the window opens on.
    pub fn decide(system: bool, backend: craft::host::target::Backend) -> Decision {
        let choice = craft::window::Choice::probe(PREFIX);
        let wanted = Self::from_choice(choice.frame(), choice.overridden(), system);
        let pref = if wanted == TitleBar::System { TitleBarPref::System } else { TitleBarPref::Integrated };
        craft::window::policy::decide_for(PREFIX, backend, pref)
    }

    /// The bar a decided `frame` gives.
    pub fn of(frame: &craft::window::policy::Frame) -> TitleBar {
        use craft::window::policy::Frame as Decided;
        match frame {
            Decided::Native => TitleBar::System,
            Decided::Inset(_) => TitleBar::Integrated,
            Decided::Integrated(captions) => TitleBar::App(captions.layout.clone()),
        }
    }

    /// `TEXTURECRAFT_TITLEBAR` (`overridden`) wins, then the System title bar setting. Otherwise
    /// Windows draws its own caption, macOS integrates the traffic lights and the other systems
    /// take craft-window's `frame`.
    fn from_choice(frame: &Frame, overridden: Option<bool>, system: bool) -> TitleBar {
        if overridden.is_none() && system {
            return TitleBar::System;
        }

        match frame {
            Frame::App(layout) => TitleBar::App(layout.clone()),
            Frame::Desktop if overridden.is_some() => TitleBar::System,
            Frame::Desktop if cfg!(windows) => TitleBar::App(Layout::default()),
            Frame::Desktop if cfg!(target_os = "macos") => TitleBar::Integrated,
            Frame::Desktop => TitleBar::System,
        }
    }

    /// The name `ui.inspect` reports: `app`, `integrated` or `system`.
    pub fn name(&self) -> &'static str {
        match self {
            TitleBar::System => "system",
            TitleBar::Integrated => "integrated",
            TitleBar::App(_) => "app",
        }
    }
}

/// `builder` with the decided frame: decorations off for the app's own, and on macOS the content
/// under a transparent title bar without its title.
pub fn viewport(decision: &Decision, builder: egui::ViewportBuilder) -> egui::ViewportBuilder {
    craft::window::policy::apply(builder, &decision.frame)
}

/// The strip: the app icon and the menus at its start, the mode label at its end. The Close caption goes through the
/// window host, whose root close runs the unsaved-changes guard.
pub fn show(app: &mut TextureCraftApp, ui: &mut Ui) {
    let mode = match app.ui.mode {
        Mode::Painting => tr("Painting"),
        Mode::Baking => tr("Baking"),
        Mode::Rendering => tr("Rendering"),
    }
    .to_string();
    let bar = craft::ui::shell::TitleBar::new().show_fitted(
        ui,
        |ui, cx| {
            app_icon(ui);
            crate::menus::menu_bar(app, ui, cx);
        },
        move |ui, _| {
            Text::new(mode.clone()).role(craft::ui::style::TypeRole::Caption).shade(Shade::Faint).show(ui);
        },
    );
    if bar.close_requested {
        WindowHost::of(ui.ctx()).act(ViewportId::ROOT, WindowAction::Close);
    }
}

/// The app icon, at the icon side of the strip's controls: the PNG that fills it at the screen's scale without being stretched.
/// Decoration, so it carries no name.
fn app_icon(ui: &mut Ui) {
    let stable = crate::os_window::stable_services_allowed();
    let icons = if stable { &ICONS } else { &NIGHTLY_ICONS };
    let key = u64::from(!stable);
    Picture::sized("", key, |side| {
        let Some(&(_, png)) = icons.iter().find(|(px, _)| *px >= side as f32 - 0.5).or(icons.last()) else { return blank() };
        let Ok(image) = craft::image_codecs::decode(png) else { return blank() };
        let size = [image.width() as usize, image.height() as usize];
        egui::ColorImage::from_rgba_unmultiplied(size, &image.to_rgba8())
    })
    .show(ui);
}

/// What the icon shows where its PNG does not decode: nothing.
fn blank() -> egui::ColorImage {
    egui::ColorImage::filled([1, 1], Color32::TRANSPARENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_override_wins_then_the_setting_then_the_platform() {
        let gnome = Frame::App(Layout::parse("appmenu:close"));

        // The environment override wins regardless of the saved setting
        for system in [false, true] {
            assert_eq!(TitleBar::from_choice(&gnome, Some(true), system), TitleBar::App(Layout::parse("appmenu:close")));
            assert_eq!(TitleBar::from_choice(&Frame::Desktop, Some(false), system), TitleBar::System);
        }

        // The saved setting selects the system frame without an override
        assert_eq!(TitleBar::from_choice(&gnome, None, true), TitleBar::System);
        assert_eq!(TitleBar::from_choice(&Frame::Desktop, None, true), TitleBar::System);

        // Otherwise the desktop determines who draws the frame
        assert_eq!(TitleBar::from_choice(&gnome, None, false), TitleBar::App(Layout::parse("appmenu:close")));
        let desktop = TitleBar::from_choice(&Frame::Desktop, None, false);
        let expected = if cfg!(windows) {
            TitleBar::App(Layout::default())
        } else if cfg!(target_os = "macos") {
            TitleBar::Integrated
        } else {
            TitleBar::System
        };
        assert_eq!(desktop, expected);
    }
}
