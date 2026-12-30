use craft::ui::patterns::preferences::{PageSpec, PrefValue, PreferencesDraft, PreferencesModel};
use craft::ui::runtime::env::Label;
use egui::Ui;

use crate::TextureCraftApp;
use crate::i18n::tr;
use crate::keymap::Keymap;
use crate::state::Prefs;

use super::libraries_page::built_in_locations;
use super::{GeneralShown, SHORTCUT_ERRORS, SettingsPage, shortcuts_page};

/// What the Settings window shows and edits until OK or Cancel.
#[derive(Clone, Debug)]
pub struct SettingsDraft {
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) id: u64,
    pub prefs: Prefs,
    pub keymap: Keymap,
    /// The shortcuts when the window opened: OK applies only what the Shortcuts page changed,
    /// so a shortcut rebound meanwhile in Help > Shortcuts stays.
    pub keymap_at_open: Keymap,
    /// The Libraries page's Name and Path fields.
    pub library_name: String,
    pub library_path: String,
    /// The AI Agents page's values under [`AGENTS`] (`craft::control::agents::AgentSettings`), as the
    /// shared Agents page edits them.
    #[cfg(not(target_arch = "wasm32"))]
    pub agents: craft::ui::patterns::preferences::SettingsDraft,
    /// The Shortcuts dialog the Shortcuts page opens over the window, while it is open: its own working state, which
    /// `shortcuts_page` reads and writes and OK there turns into [`SettingsDraft::keymap`].
    pub(crate) shortcuts: Option<craft::menu::shortcuts::DialogState>,
}

// The nested Shortcuts dialog's state is how the window is shown, not a setting: two drafts with the same settings
// are equal whatever that dialog shows.
impl PartialEq for SettingsDraft {
    fn eq(&self, other: &Self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        let same_platform_fields = self.id == other.id && self.agents == other.agents;
        #[cfg(target_arch = "wasm32")]
        let same_platform_fields = true;
        same_platform_fields
            && self.prefs == other.prefs
            && self.keymap == other.keymap
            && self.keymap_at_open == other.keymap_at_open
            && self.library_name == other.library_name
            && self.library_path == other.library_path
    }
}

/// The key the AI Agents page keeps the agent settings under in [`SettingsDraft::agents`].
#[cfg(not(target_arch = "wasm32"))]
pub const AGENTS: &str = "agents";

impl SettingsDraft {
    pub(super) fn of(app: &TextureCraftApp) -> SettingsDraft {
        #[cfg(not(target_arch = "wasm32"))]
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

        SettingsDraft {
            #[cfg(not(target_arch = "wasm32"))]
            id: NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            prefs: app.ui.prefs.clone(),
            keymap: app.ui.keymap.clone(),
            keymap_at_open: app.ui.keymap.clone(),
            library_name: String::new(),
            library_path: String::new(),
            #[cfg(not(target_arch = "wasm32"))]
            agents: {
                let mut draft = craft::ui::patterns::preferences::SettingsDraft::default();
                if let Some(agents) = &app.agents
                    && let Err(error) = draft.replace(&serde_json::json!({ AGENTS: shown_agent_settings(agents) }))
                {
                    log::warn!("the agent settings could not be shown: {error}");
                }
                draft
            },
            shortcuts: None,
        }
    }

    /// The agent settings the AI Agents page shows now; `None` when they don't read as settings.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn agent_settings(&self) -> Option<craft::control::agents::AgentSettings> {
        self.agents.get(AGENTS)
    }

    /// TextureCraft's own agents consent the AI Agents page shows now (`connectAgents`).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn connect_agents(&self) -> Option<bool> {
        self.agents.get(&format!("{AGENTS}.{}", texturecraft_automation::agents::CONNECT_AGENTS))
    }

    /// Whether the Name and Path fields make a new location: both filled, a name not taken yet.
    pub fn can_add_library(&self) -> bool {
        let name = self.library_name.trim();
        !name.is_empty()
            && !self.library_path.trim().is_empty()
            && !built_in_locations().iter().any(|(built_in, _)| built_in == name)
            && !self.prefs.libraries.iter().any(|location| location.name == name)
    }
}

/// The agent settings as the AI Agents page edits them: the framework's, and TextureCraft's own consent.
#[cfg(not(target_arch = "wasm32"))]
fn shown_agent_settings(agents: &crate::agents::Agents) -> serde_json::Value {
    let mut shown = serde_json::to_value(agents.settings()).unwrap_or_default();
    if let Some(fields) = shown.as_object_mut() {
        fields.insert(texturecraft_automation::agents::CONNECT_AGENTS.into(), serde_json::Value::Bool(agents.connect_agents()));
    }
    shown
}

/// The Settings window's side of the framework preferences window for one pass: the app, the working copy, what the
/// pass reads once for the General page, and what the pages asked for that runs once the window is drawn.
pub(super) struct SettingsHost<'a> {
    pub(super) app: &'a mut TextureCraftApp,
    pub(super) draft: &'a mut SettingsDraft,
    /// The context the shortcut checker reads the platform from.
    pub(super) ctx: egui::Context,
    pub(super) shown: GeneralShown,
    /// The data folder's Browse was pressed: the folder dialog opens once the draft is back in the app, where its
    /// answer is written.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) ask_data_folder: bool,
    /// The Libraries page's Browse was pressed: asked like the data folder, once the draft is back in the app.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) ask_library_folder: bool,
}

impl SettingsHost<'_> {
    /// The shortcut checker follows the working copy, so OK, Apply and the footer know of a shared shortcut.
    pub(super) fn follow(&mut self) {
        crate::keymap::follow(&mut self.app.settings_bindings, &self.draft.keymap, &self.ctx);
    }

    /// Whether two shortcuts of the working copy share a key combination.
    fn shortcut_conflict(&self) -> bool {
        crate::keymap::has_conflict(&self.app.settings_bindings)
    }
}

impl PreferencesModel for SettingsHost<'_> {
    fn pages(&self) -> Vec<PageSpec<'_>> {
        let page = |page: SettingsPage| (page.id(), tr(page.label()), page.icon());
        let (id, title, icon) = page(SettingsPage::General);
        let mut general = PageSpec::new(id, title, Vec::new()).icon(icon).resettable(false);
        general.groups = super::general_groups(&self.draft.prefs, &self.shown);
        let mut pages = vec![general];
        for custom in [SettingsPage::Shortcuts, SettingsPage::Libraries] {
            let (id, title, icon) = page(custom);
            pages.push(PageSpec::custom(id, title).icon(icon).resettable(false));
        }
        if super::agents_page_shown(&*self.app) {
            let (id, title, icon) = page(SettingsPage::Agents);
            pages.push(PageSpec::custom(id, title).icon(icon).resettable(false));
        }
        pages
    }

    fn set(&mut self, key: &str, value: PrefValue) {
        super::set_general(&mut self.draft.prefs, &self.shown, key, value);
    }

    fn custom_row(&mut self, ui: &mut Ui, key: &str) -> bool {
        super::general_row(self, ui, key)
    }

    fn custom_page(&mut self, ui: &mut Ui, page: &str) -> bool {
        let changed = match SettingsPage::from_id(page) {
            Some(SettingsPage::Shortcuts) => shortcuts_page::show(ui, self.draft),
            Some(SettingsPage::Libraries) => {
                // PLAN: assumed `libraries_page::show -> LibrariesOutput { changed, browse }` (chrome-w11, ruling #35)
                let output = super::libraries_page::show(ui, self.draft, self.app.session.project_open);
                #[cfg(not(target_arch = "wasm32"))]
                {
                    self.ask_library_folder |= output.browse;
                }
                output.changed
            }
            Some(SettingsPage::Agents) => super::agents_page(self.app, self.draft, ui),
            Some(SettingsPage::General) | None => false,
        };
        if changed {
            self.follow();
        }
        changed
    }

    /// No page offers Reset Section (as in the reference window, every page is built `resettable(false)`), so there is
    /// nothing to reset.
    fn reset_page(&mut self, _page: &str) {}

    fn nested(&mut self, ui: &mut Ui) {
        let keymap = self.draft.keymap.clone();
        shortcuts_page::nested(ui, self.draft);
        if self.draft.keymap != keymap {
            self.follow();
        }
    }

    fn nested_open(&self) -> bool {
        shortcuts_page::nested_open(&*self.draft)
    }
}

impl PreferencesDraft for SettingsHost<'_> {
    fn differs(&self) -> bool {
        let prefs = &self.draft.prefs;
        // Display Settings changes the texture resolution while the window is open, and OK keeps that choice.
        let prefs_differ = Prefs { viewport_texture: self.app.ui.prefs.viewport_texture, ..prefs.clone() } != self.app.ui.prefs;
        #[cfg(not(target_arch = "wasm32"))]
        let agents_differ = self.app.agents.as_ref().is_some_and(|agents| {
            self.draft.agent_settings().is_some_and(|next| &next != agents.settings())
                || self.draft.connect_agents().is_some_and(|connect| connect != agents.connect_agents())
        });
        #[cfg(target_arch = "wasm32")]
        let agents_differ = false;
        prefs_differ || self.draft.keymap != self.draft.keymap_at_open || agents_differ
    }

    fn ok_blocked(&self) -> Option<Label> {
        self.shortcut_conflict().then(|| Label::from(tr(SHORTCUT_ERRORS)))
    }

    fn apply(&mut self) -> Result<(), String> {
        // A page of this pass can have made a conflict after the window read `ok_blocked`.
        self.follow();
        if self.shortcut_conflict() {
            return Err(tr(SHORTCUT_ERRORS).to_owned());
        }
        super::apply(self.app, self.draft.clone());
        // Apply keeps the window open: the next Apply applies only what changes from here.
        self.draft.keymap_at_open = self.draft.keymap.clone();
        Ok(())
    }

    /// Nothing is previewed before OK, so Cancel has nothing to undo; the window drops the draft when it closes.
    fn cancel(&mut self) {}
}
