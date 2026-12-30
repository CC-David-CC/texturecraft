//! The app's faces for the framework's font stack: Inter (regular and semibold) and the Phosphor icon font are the
//! app's own; the Japanese, Simplified Chinese and Arabic faces are craft-fonts', embedded at build time when
//! `CRAFT_FONTS_DIR` points at a checkout (`build.rs`). Other scripts come from the system fonts the stack asks.

use craft::ui::fonts::{EmbeddedFace, FontRef, I18nScripts, SEMIBOLD, Stack, UiFonts};
use egui::{FontData, FontTweak};

use crate::i18n::LANGUAGES;

/// The scripts of the interface languages.
static SCRIPTS: I18nScripts = I18nScripts;

/// The craft-fonts faces this build embeds: empty without `CRAFT_FONTS_DIR`.
static CRAFT_FONTS: &[EmbeddedFace] = include!(concat!(env!("OUT_DIR"), "/craft_fonts.rs"));

// `APP_FACES`: the app's Latin faces by stack name, `("inter", ..)` and `("inter-semibold", ..)`; empty without
// the craft-fonts Latin manifest.
include!(concat!(env!("OUT_DIR"), "/app_fonts.rs"));

/// Inter is drawn a little under its size: its letters are wide.
const INTER_SCALE: f32 = 0.92;

/// The icon font's bytes, `None` where the page has not fetched them.
fn icon_font() -> Option<&'static [u8]> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        Some(egui_phosphor::Variant::Regular.font_bytes())
    }
    #[cfg(target_arch = "wasm32")]
    {
        crate::web_assets::icon_font()
    }
}

/// The font configuration for UI language `language`: the app's faces, the craft-fonts faces and the stack's own
/// fallbacks.
pub fn ui_fonts(language: &str) -> UiFonts<'static> {
    let codes: Vec<&str> = LANGUAGES.iter().map(|l| l.code).collect();
    let mut fonts = UiFonts::new(&SCRIPTS).languages(&codes).ui_language(language).craft_faces(CRAFT_FONTS);
    for &(name, bytes) in APP_FACES {
        let family = if name == "inter-semibold" { FontRef::named(SEMIBOLD) } else { FontRef::proportional() };
        let data = FontData::from_static(bytes).tweak(FontTweak { scale: INTER_SCALE, ..Default::default() });
        fonts = fonts.app_face(name, data, &[family]);
    }
    if let Some(bytes) = icon_font() {
        fonts = fonts.app_face("phosphor", FontData::from_static(bytes), &[FontRef::proportional(), FontRef::named(SEMIBOLD)]);
    }
    fonts
}

/// The font stack installed in the egui context, and the language it was built for.
pub struct InstalledFonts {
    stack: Stack,
    language: String,
}

impl InstalledFonts {
    /// Rebuilds and installs the stack when the UI language changed, so the language's own script leads.
    pub fn follow(&mut self, ctx: &egui::Context, language: &str) {
        if self.language != language {
            *self = install(ctx, language);
        }
    }

    /// Whether the stack draws the scripts of language `code` (the picker lists a language no font draws by its
    /// English name).
    pub fn covers_language(&self, code: &str) -> bool {
        self.stack.covers_language(code, true)
    }
}

fn install(ctx: &egui::Context, language: &str) -> InstalledFonts {
    InstalledFonts { stack: ui_fonts(language).install(ctx), language: language.to_owned() }
}

/// Installs the app's fonts for `language` in `ctx`, once at startup.
pub fn install_fonts(ctx: &egui::Context, language: &str) -> InstalledFonts {
    #[cfg(target_arch = "wasm32")]
    texturecraft_engine::text_cmds::provide_built_in_fonts(engine_fonts);
    install(ctx, language)
}

/// The engine's built-in text fonts, Ubuntu Light and Hack, copied once from the deflated defaults. Empty when a face
/// is unavailable (the text command then reports the font as unusable).
#[cfg(target_arch = "wasm32")]
fn engine_fonts() -> [&'static [u8]; 2] {
    let fonts = craft::ui::fonts::deflated_default_definitions();
    let face = |name: &str| -> &'static [u8] {
        match fonts.font_data.get(name) {
            Some(data) => Vec::leak((*data.font).as_ref().to_vec()),
            None => &[],
        }
    };
    [face("Ubuntu-Light"), face("Hack")]
}
