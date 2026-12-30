use craft::behavior::IconId;

use crate::i18n::n_;

/// A page of the Settings window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SettingsPage {
    #[default]
    General,
    Shortcuts,
    Libraries,
    /// AI agents in the open window: shown on the desktop.
    Agents,
}

impl SettingsPage {
    /// The pages every build shows; [`SettingsPage::Agents`] follows them where it is shown.
    pub const ALL: [SettingsPage; 3] = [SettingsPage::General, SettingsPage::Shortcuts, SettingsPage::Libraries];

    /// The page's name in the page list and over the page, untranslated.
    pub fn label(self) -> &'static str {
        match self {
            SettingsPage::General => n_("General"),
            SettingsPage::Shortcuts => n_("Shortcuts"),
            SettingsPage::Libraries => n_("Libraries"),
            SettingsPage::Agents => n_("AI Agents"),
        }
    }

    /// The page's stable id: the preferences window's `selected` page and the automation's page name.
    pub fn id(self) -> &'static str {
        match self {
            SettingsPage::General => "general",
            SettingsPage::Shortcuts => "shortcuts",
            SettingsPage::Libraries => "libraries",
            SettingsPage::Agents => "agents",
        }
    }

    /// The page whose [`id`](SettingsPage::id) is `id`.
    pub fn from_id(id: &str) -> Option<Self> {
        SettingsPage::ALL.into_iter().chain([SettingsPage::Agents]).find(|page| page.id() == id)
    }

    /// The catalog icon the page list draws before the page's name.
    pub(super) fn icon(self) -> IconId {
        match self {
            SettingsPage::General => IconId::new("settings"),
            SettingsPage::Shortcuts => IconId::new("keyboard"),
            SettingsPage::Libraries => IconId::new("grid_small"),
            SettingsPage::Agents => IconId::new("robot"),
        }
    }
}
