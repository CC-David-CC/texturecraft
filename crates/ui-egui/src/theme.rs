//! The app's saved look settings (brightness and accent) and their mapping onto the framework's themes. Colours,
//! sizes and the rest of the style come from the framework's tokens; nothing here paints.

use craft::theme::{AccentSeeds, Mode, Rgba, ThemeId};
use egui::{Color32, FontFamily, FontId};
use serde::{Deserialize, Serialize};

use crate::i18n::n_;

/// The built-in theme of the Light and Dark brightness levels.
const THEME: &str = "craft.vectorcraft-modern";

/// The built-in theme of the Medium light and Medium dark brightness levels.
const THEME_MEDIUM: &str = "craft.vectorcraft-modern-medium";

/// Settings › Interface › Brightness: the greys of the interface. The 3D and 2D views keep their
/// studio slate in every level (they show a render, not chrome).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Brightness {
    Dark,
    MediumLight,
    Light,
    /// Charcoal, the default. An unknown value (a newer settings file) loads as this (serde wants
    /// it last).
    #[default]
    #[serde(other)]
    MediumDark,
}

impl Brightness {
    pub const ALL: [Brightness; 4] = [Brightness::Dark, Brightness::MediumDark, Brightness::MediumLight, Brightness::Light];

    /// The English label (translated where it is shown).
    pub fn label(self) -> &'static str {
        match self {
            Brightness::Dark => n_("Dark"),
            Brightness::MediumDark => n_("Medium dark"),
            Brightness::MediumLight => n_("Medium light"),
            Brightness::Light => n_("Light"),
        }
    }

    /// The built-in theme and mode this level shows.
    pub fn theme(self) -> (ThemeId, Mode) {
        let (id, mode) = match self {
            Brightness::Light => (THEME, Mode::Light),
            Brightness::Dark => (THEME, Mode::Dark),
            Brightness::MediumLight => (THEME_MEDIUM, Mode::Light),
            Brightness::MediumDark => (THEME_MEDIUM, Mode::Dark),
        };
        // The ids are constants that a test checks; the match only keeps non-test code from panicking.
        let id = match ThemeId::parse(id) {
            Ok(id) => id,
            Err(_) => ThemeId::suite_default(),
        };
        (id, mode)
    }
}

/// Settings › Interface › Accent color: the one colour for what is on, chosen or focused. Copper,
/// the default, is the app icon's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Accent {
    Coral,
    Blue,
    Violet,
    Green,
    Amber,
    Pink,
    /// An unknown value (a newer settings file) loads as this (serde wants it last).
    #[default]
    #[serde(other)]
    Copper,
}

impl Accent {
    pub const ALL: [Accent; 7] = [Accent::Copper, Accent::Coral, Accent::Blue, Accent::Violet, Accent::Green, Accent::Amber, Accent::Pink];

    /// The English label (translated where it is shown).
    pub fn label(self) -> &'static str {
        match self {
            Accent::Copper => n_("Copper"),
            Accent::Coral => n_("Coral"),
            Accent::Blue => n_("Blue"),
            Accent::Violet => n_("Violet"),
            Accent::Green => n_("Green"),
            Accent::Amber => n_("Amber"),
            Accent::Pink => n_("Pink"),
        }
    }

    /// The accent the theme derives its ramp from: a deeper shade on light panels and a brighter one on dark ones.
    /// These are the seeds of the saved accents; Copper's come from the app icon (#c2672b,
    /// assets/app-icon/texturecraft.svg).
    pub fn seeds(self) -> AccentSeeds {
        let (light, dark) = match self {
            Accent::Copper => (0xae5419, 0xe58a4e),
            Accent::Coral => (0xd9472f, 0xf06a52),
            Accent::Blue => (0x2563eb, 0x5b96ff),
            Accent::Violet => (0x7146dc, 0xa98bff),
            Accent::Green => (0x16955a, 0x3fcf8e),
            Accent::Amber => (0xb06d06, 0xf5b544),
            Accent::Pink => (0xcc3672, 0xf36aa3),
        };
        let rgba = |hex: u32| Rgba([(hex >> 16) as u8, (hex >> 8) as u8, hex as u8, 255]);
        AccentSeeds { light: rgba(light), dark: rgba(dark) }
    }
}

/// Interface text in the semibold weight: headings and window titles.
pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(craft::ui::fonts::SEMIBOLD.into()))
}

/// An axis arrow's shaft as the symmetry manipulator and the projection gizmos draw it: its width, the dark halo under it and the halo's extra width (points at the default size)
pub const SHAFT_WIDTH: f32 = 2.2;
pub const SHAFT_HALO: Color32 = Color32::from_black_alpha(128);
pub const SHAFT_HALO_EXTRA_WIDTH: f32 = 3.0;

/// The axes' letters, as the Axis switches and the 3D fields' tags show them
pub const AXIS_NAMES: [&str; 3] = ["X", "Y", "Z"];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_brightness_names_a_built_in_theme() {
        for b in Brightness::ALL {
            let (id, _) = b.theme();
            assert!(["craft.vectorcraft-modern", "craft.vectorcraft-modern-medium"].contains(&id.as_str()), "{b:?}: {id}");
        }
    }

    #[test]
    fn settings_round_trip_and_unknown_values_load_the_defaults() {
        for b in Brightness::ALL {
            let json = serde_json::to_value(b).unwrap();
            assert_eq!(serde_json::from_value::<Brightness>(json).unwrap(), b);
        }
        for a in Accent::ALL {
            let json = serde_json::to_value(a).unwrap();
            assert_eq!(serde_json::from_value::<Accent>(json).unwrap(), a);
        }
        assert_eq!(serde_json::to_value(Brightness::MediumDark).unwrap(), "mediumDark");
        assert_eq!(serde_json::from_value::<Brightness>("sepia".into()).unwrap(), Brightness::MediumDark);
        assert_eq!(serde_json::from_value::<Accent>("teal".into()).unwrap(), Accent::Copper);
    }
}
