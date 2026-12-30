//! Edit > Settings: the framework preferences window over the General, Shortcuts, Libraries and AI Agents pages.
//! Changes wait in a working copy until OK or Apply applies and keeps them; Cancel or closing the window drops them.

use craft::behavior::IconId;
use craft::color_ui::ui::{ColorPopover, PickedColor, ScreenPickGesture};
#[cfg(not(target_arch = "wasm32"))]
use craft::host::PickRequest;
use craft::theme::Srgba;
use craft::theme::variant::Tone;
use craft::ui::buttons::{Button, IconButton};
use craft::ui::contract::{Bind, Entry, Props as _, Show as _, ShowContainer as _, Sizing, TooltipSpec, clicked};
use craft::ui::layout_components::Row;
use craft::ui::notices::{Notice, NoticeLayout};
#[cfg(not(target_arch = "wasm32"))]
use craft::ui::patterns::form_dialogs::{BrowseLook, PathRow};
use craft::ui::patterns::preferences::{GroupSpec, PrefValue, PreferencesMode, PreferencesWindow, RowKind, RowSpec};
use craft::ui::runtime::env::Label;
#[cfg(not(target_arch = "wasm32"))]
use craft::ui::runtime::env::UnitKind;
use craft::ui::text::{NumberField, TextField};
use egui::Ui;

use crate::TextureCraftApp;
#[cfg(not(target_arch = "wasm32"))]
use crate::file_dialogs::Bound;
use crate::i18n::{LANGUAGES, SYSTEM_LANGUAGE, n_, tr, trf};
use crate::project_form::NOT_AVAILABLE;
use crate::state::{CAMERA_SPEED_RANGE, Prefs};
use crate::zoom_axis::ZoomAxis;

mod libraries_page;
mod settings_draft;
mod settings_page;
pub(crate) mod shortcuts_page;

#[cfg(not(target_arch = "wasm32"))]
use settings_draft::AGENTS;
pub use settings_draft::SettingsDraft;
use settings_draft::SettingsHost;
pub use settings_page::SettingsPage;

/// The Libraries page's note on when locations can change.
pub const PROJECT_OPEN_NOTE: &str = n_("Library locations can't be added/removed when a project is opened.");
/// The hint of the default library's "-".
pub const DEFAULT_LIBRARY_NOTE: &str = n_("Cannot remove the default library.");
/// The Baking options' note when there is no GPU to trace rays on.
pub const GPU_RAYTRACING_UNAVAILABLE: &str = n_("GPU raytracing not available for your hardware.");
/// The footer's text while two shortcuts share a key combination.
pub const SHORTCUT_ERRORS: &str = n_("One or several errors have been found in Shortcuts settings");

/// The purpose the data folder's folder dialog is filed under.
#[cfg(not(target_arch = "wasm32"))]
const DATA_FOLDER_PICK: &str = "settings.dataFolder";
/// The purpose the Libraries page's folder dialog is filed under.
#[cfg(not(target_arch = "wasm32"))]
const LIBRARY_PICK: &str = "settings.libraryPath";

/// The GPU memory budget in MB that unticking Auto starts from.
const CHOSEN_GPU_MEMORY_START_MB: u32 = 4096;

/// The Background color row's two sides, top then bottom: the well's name, which also names its eyedropper.
const BACKGROUND_SIDES: [&str; 2] = [n_("Top background"), n_("Bottom background")];

/// The ids of the Layer compositing choice.
const COMPOSITING_GPU: &str = "gpu";
const COMPOSITING_CPU: &str = "cpu";
/// The one Viewport Scaling the app has.
const VIEWPORT_SCALING_AUTO: &str = "auto";

/// The keys of the General page's rows: the row specs, the edits [`set_general`] takes and the custom rows
/// [`general_row`] draws name each row by them.
mod key {
    pub(super) const LANGUAGE: &str = "general.language";
    pub(super) const KEYBOARD_HELPER: &str = "general.keyboardHelper";
    pub(super) const WORLD_AXES: &str = "general.worldAxes";
    pub(super) const BACKGROUND: &str = "general.background";
    pub(super) const ONLY_SELECTED: &str = "general.onlySelectedMaterial";
    pub(super) const VIEWPORT_SCALING: &str = "general.viewportScaling";
    pub(super) const COMPOSITING: &str = "general.layerCompositing";
    pub(super) const GPU_BUDGET: &str = "general.gpuMemoryBudget";
    pub(super) const START_PREVIEW: &str = "general.lowResolutionPreview";
    pub(super) const UV_SCALE: &str = "general.defaultUvScale";
    pub(super) const SIMPLIFIED_THUMBNAILS: &str = "general.simplifiedThumbnails";
    pub(super) const ROTATION_SPEED: &str = "general.rotationSpeed";
    pub(super) const ZOOM_SPEED: &str = "general.zoomSpeed";
    pub(super) const ZOOM_INVERSE: &str = "general.zoomInverse";
    pub(super) const WHEEL_SPEED: &str = "general.wheelSpeed";
    pub(super) const WHEEL_INVERSE: &str = "general.wheelInverse";
    pub(super) const ZOOM_AXIS: &str = "general.zoomAxis";
    pub(super) const SAVE_PREPROCESSED: &str = "general.savePreprocessedScenes";
    pub(super) const LIVE_PREVIEW_BAKING: &str = "general.livePreviewBaking";
    pub(super) const GPU_RAYTRACING: &str = "general.gpuRaytracing";
    pub(super) const GPU_RAYTRACING_NOTE: &str = "general.gpuRaytracingNote";
    pub(super) const LOCAL_CACHE: &str = "general.localCacheDirectory";
    pub(super) const CACHE_BUDGET: &str = "general.cacheBudget";
    pub(super) const PREVIEW_SHADER: &str = "general.previewShader";
    pub(super) const CACHE_DIRECTORY: &str = "general.cacheDirectory";
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) const DATA_FOLDER: &str = "general.dataFolder";
    pub(super) const HARDWARE_ACCELERATION: &str = "general.hardwareAcceleration";
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) const WORK_THREADS: &str = "general.workThreads";
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) const RESERVED_CORES: &str = "general.reservedCores";
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) const SAVE_RAM: &str = "general.saveRamPercent";
    pub(super) const PROJECT_OPEN_LIMIT: &str = "general.projectOpenLimit";
    pub(super) const UNDO_STEPS: &str = "general.undoHistorySteps";
    pub(super) const RECENT_PROJECTS: &str = "general.recentProjectsLimit";
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) const AUTOSAVE: &str = "general.autosaveMinutes";
}

/// The Settings window, while `windows.settings` is set. The working copy lives in `windows.settings_draft` between
/// passes (the control channel merges its changes into it) and the page list's state in `windows.settings_state`.
///
/// A frame can run two passes: the window applies only its own pass's input, and a screen pick's answer is taken from
/// the app once, by the pass that finds it, into the working copy both passes share.
pub(crate) fn show(app: &mut TextureCraftApp, ui: &mut Ui) {
    if !app.ui.windows.settings {
        app.ui.windows.settings_draft = None;
        return;
    }

    let mut draft = app.ui.windows.settings_draft.take().unwrap_or_else(|| SettingsDraft::of(app));
    for index in 0..BACKGROUND_SIDES.len() {
        if let Some(linear) = crate::color_bar::take_picked(app, background_owner(index)) {
            draft.prefs.background[index] = linear;
        }
    }

    let mut state = std::mem::take(&mut app.ui.windows.settings_state);
    if SettingsPage::from_id(&state.selected) == Some(SettingsPage::Agents) && !agents_page_shown(app) {
        state.selected = SettingsPage::General.id().to_owned();
    }

    let shown = GeneralShown::of(app, &draft.prefs, ui.ctx());
    // Cores kept for the UI holds this machine's count at most: a preference saved on a larger machine, or an edit
    // past the count, comes down to it
    #[cfg(not(target_arch = "wasm32"))]
    {
        draft.prefs.reserved_cores = draft.prefs.reserved_cores.min(shown.cores);
    }
    let mut host = SettingsHost {
        app: &mut *app,
        draft: &mut draft,
        ctx: ui.ctx().clone(),
        shown,
        #[cfg(not(target_arch = "wasm32"))]
        ask_data_folder: false,
        #[cfg(not(target_arch = "wasm32"))]
        ask_library_folder: false,
    };
    host.follow();
    // In-app like production, with OK and Cancel only.
    // PLAN: assumed `PreferencesWindow::hide_apply()` flag (chrome-w2, ruling #34)
    let output =
        PreferencesWindow::new(Bind::bound(&mut state)).mode(PreferencesMode::Staged).embedded().hide_apply().title(tr("Settings")).show(ui, &mut host);
    #[cfg(not(target_arch = "wasm32"))]
    let (ask_data_folder, ask_library_folder) = (host.ask_data_folder, host.ask_library_folder);

    app.ui.windows.settings_state = state;
    if output.closed.is_some() {
        // OK has applied the working copy already (the window's apply); Cancel and the window's close drop it.
        app.ui.windows.settings = false;
        app.ui.windows.settings_draft = None;
    } else {
        app.ui.windows.settings_draft = Some(draft);
    }

    #[cfg(not(target_arch = "wasm32"))]
    if ask_data_folder {
        ask_folder(app);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if ask_library_folder {
        ask_library_folder_dialog(app);
    }
}

/// The ids of the Settings pages, in page-list order, for the automation's page names.
// PLAN: assumed `page_ids() -> Vec<&'static str>` for chrome-w18 (ruling #42)
pub fn page_ids() -> Vec<&'static str> {
    let pages = SettingsPage::ALL.into_iter().map(SettingsPage::id);
    #[cfg(not(target_arch = "wasm32"))]
    let pages = pages.chain([SettingsPage::Agents.id()]);
    pages.collect()
}

/// The screen pick owner of the Background color row's side `index`.
fn background_owner(index: usize) -> (&'static str, usize) {
    ("settings_background", index)
}

/// Whether Edit > Settings shows the AI Agents page: on the desktop, where the window can take agents (not a Nightly
/// profile or a run without saved settings).
#[cfg(not(target_arch = "wasm32"))]
fn agents_page_shown(app: &TextureCraftApp) -> bool {
    app.agents.is_some()
}

#[cfg(target_arch = "wasm32")]
fn agents_page_shown(_: &TextureCraftApp) -> bool {
    false
}

/// The AI Agents page: the shared page over the agent settings and, without the suite's `AI-MCP` flag, TextureCraft's
/// own consent under it. Returns whether the working copy changed.
#[cfg(not(target_arch = "wasm32"))]
fn agents_page(app: &TextureCraftApp, draft: &mut SettingsDraft, ui: &mut Ui) -> bool {
    let Some(agents) = &app.agents else { return false };
    let status = agents.status().clone();
    let mcp_flag = agents.mcp_flag();
    let mut changed = craft::automation::ui::agents::AgentsPage::new(AGENTS, &mut draft.agents, &status).mcp_flag(mcp_flag).show(ui).changed;
    if !mcp_flag {
        changed |= own_consent(ui, &mut draft.agents, &status);
    }
    changed
}

#[cfg(target_arch = "wasm32")]
fn agents_page(_: &TextureCraftApp, _: &mut SettingsDraft, _: &mut Ui) -> bool {
    false
}

/// Under the AI Agents page without the suite's `AI-MCP` flag: TextureCraft's own consent (`connectAgents`, off by
/// default), what it does, and where the link stands (the shared page shows its status only with the flag). Returns
/// whether the consent changed.
#[cfg(not(target_arch = "wasm32"))]
fn own_consent(ui: &mut Ui, draft: &mut craft::ui::patterns::preferences::SettingsDraft, status: &craft::automation::agents::AgentLinkStatus) -> bool {
    use craft::automation::ui::agents::AgentsWords;
    use craft::ui::choice::Checkbox;
    use craft::ui::contract::{FieldLayout, Politeness};
    use craft::ui::display::Text;
    use craft::ui::form::Field;
    use craft::ui::runtime::env::Env;

    let key = format!("{AGENTS}.{}", texturecraft_automation::agents::CONNECT_AGENTS);
    let on = draft.get::<bool>(&key).unwrap_or(false);
    let mut next = None;
    Field::new(tr("Let AI agents use this window")).id_salt("connect_agents").layout(FieldLayout::After).show(ui, |ui, _| {
        next = Checkbox::new(Bind::given(on)).show(ui).events.landed().copied();
    });
    let changed = next.is_some_and(|next| next != on);
    if changed {
        draft.set(&key, &!on);
    }
    Text::new(tr("AI apps on this computer then reach this window through texturecraft-cli mcp, which finds it by itself.")).show(ui);

    let env = Env::of(ui);
    let words = env.words::<AgentsWords>();
    let (tone, line) = if status.launch_flags {
        (Tone::Neutral, words.managed.as_str().to_owned())
    } else if let Some(problem) = &status.problem {
        (Tone::Neutral, words.problem(problem, texturecraft_automation::agents::APP_NAME))
    } else if let Some(port) = status.port {
        (Tone::Neutral, words.listening.fill(&[("port", &port.to_string())]))
    } else if status.starting {
        (Tone::Neutral, words.starting.as_str().to_owned())
    } else {
        (Tone::Neutral, tr("Agents can't connect now.").to_owned())
    };
    // The link's state changes on its own (a busy port retried, a switch elsewhere), so it is announced.
    Notice::new(tone, Label::from(line)).layout(NoticeLayout::Inline).announce(Politeness::Polite).show(ui);
    changed
}

/// OK on the AI Agents page: the agent settings saved where `texturecraft-cli mcp` reads them and applied to the
/// agent link. A save that fails keeps the settings in use and says why.
#[cfg(not(target_arch = "wasm32"))]
fn apply_agent_settings(app: &mut TextureCraftApp, draft: &SettingsDraft) {
    let Some(agents) = app.agents.as_mut() else { return };
    let Some(next) = draft.agent_settings() else { return };
    let connect_agents = draft.connect_agents().unwrap_or(agents.connect_agents());
    if &next == agents.settings() && connect_agents == agents.connect_agents() {
        return;
    }

    if let Err(error) = agents.set(next, connect_agents) {
        app.toast(trf("The AI agent settings were not saved: {error}", &[("error", &error)]), true);
    }
}

/// OK: the working copy becomes the settings in use.
fn apply(app: &mut TextureCraftApp, draft: SettingsDraft) {
    #[cfg(not(target_arch = "wasm32"))]
    apply_agent_settings(app, &draft);

    let libraries_changed = draft.prefs.libraries != app.ui.prefs.libraries;
    let previous_autosave_minutes = app.ui.prefs.autosave_minutes;

    // Display Settings can change the texture resolution while this draft is open
    app.ui.prefs = Prefs { viewport_texture: app.ui.prefs.viewport_texture, ..draft.prefs };
    app.ui.trim_recent();
    app.reschedule_autosave_if_changed(previous_autosave_minutes);

    let ids: std::collections::BTreeSet<&String> = draft.keymap.keys().chain(draft.keymap_at_open.keys()).collect();
    for id in ids.into_iter().filter(|id| draft.keymap.get(*id) != draft.keymap_at_open.get(*id)) {
        match draft.keymap.get(id) {
            Some(shortcut) => app.ui.keymap.insert(id.clone(), shortcut.clone()),
            None => app.ui.keymap.remove(id),
        };
    }
    app.ui.prefs.apply_resource_limits();

    // The shelf reads the saved materials of the locations again
    if libraries_changed {
        app.library = None;
    }
}

/// The data folder's folder dialog, answered into the working copy of the window that asked.
#[cfg(not(target_arch = "wasm32"))]
fn ask_folder(app: &mut TextureCraftApp) {
    let Some(draft) = &app.ui.windows.settings_draft else { return };

    let bound = Bound::Settings(draft.id);
    let start = crate::data_folder(&draft.prefs.data_folder);
    app.ask_file(PickRequest::folder(DATA_FOLDER_PICK).directory(start), bound, |app, paths| {
        if let (Some(dir), Some(draft)) = (paths.first(), app.ui.windows.settings_draft.as_mut()) {
            draft.prefs.data_folder = dir.display().to_string();
        }
    });
}

/// The Libraries page's folder dialog, answered into the working copy of the window that asked, so a reopened window
/// never takes an old answer. It starts in the typed folder, else the data folder.
#[cfg(not(target_arch = "wasm32"))]
fn ask_library_folder_dialog(app: &mut TextureCraftApp) {
    let Some(draft) = &app.ui.windows.settings_draft else { return };

    let bound = Bound::Settings(draft.id);
    let typed = draft.library_path.trim();
    let start = if typed.is_empty() { crate::data_dir() } else { std::path::PathBuf::from(typed) };
    app.ask_file(PickRequest::folder(LIBRARY_PICK).directory(start), bound, |app, paths| {
        if let (Some(dir), Some(draft)) = (paths.first(), app.ui.windows.settings_draft.as_mut()) {
            draft.library_path = dir.display().to_string();
        }
    });
}

/// Whether the platform or a missing adapter name rules out GPU baking.
/// The Settings control also checks the bake adapter's compute capabilities.
pub fn gpu_note_shown(adapter: Option<&str>) -> bool {
    adapter.is_none() || cfg!(target_arch = "wasm32")
}

/// The Enable GPU raytracing check box for the hardware and the stored choice: whether it can be
/// changed and whether it shows ticked. Without a GPU to trace on it is off and disabled; the
/// stored choice is kept for a machine that has one.
pub fn gpu_raytracing_check(adapter_supports_raytracing: bool, stored: bool) -> (bool, bool) {
    let supported = adapter_supports_raytracing && !cfg!(target_arch = "wasm32");
    (supported, supported && stored)
}

/// The Max CPU threads field's value for a stored `work_threads`: 0 (every thread) is the
/// field's end, the core count.
#[cfg(not(target_arch = "wasm32"))]
fn work_threads_shown(work_threads: u32, cores: u32) -> u32 {
    if work_threads == 0 { cores } else { work_threads.min(cores).max(1) }
}

/// The stored `work_threads` for the field at `threads`: its end keeps 0, so every thread works
/// on any machine.
#[cfg(not(target_arch = "wasm32"))]
fn work_threads_stored(threads: u32, cores: u32) -> u32 {
    if threads >= cores { 0 } else { threads }
}

/// The note after a core field: how many cores this machine has.
#[cfg(not(target_arch = "wasm32"))]
fn cores_in_total(cores: u32) -> String {
    trf("{count} cores in total", &[("count", &cores)])
}

/// A budget in MiB as a whole-number field gives it: empty is Auto (`None`), a typed size is held to
/// `1..=u32::MAX`.
fn budget_mib(value: Option<f64>) -> Option<u32> {
    value.filter(|value| value.is_finite()).map(|value| value.round().clamp(1.0, f64::from(u32::MAX)) as u32)
}

/// "−" on the local cache budget: half the cap, and Auto once it goes below 1 MB. A saved 0 is Auto too.
fn smaller_cache_budget(budget: Option<u32>) -> Option<u32> {
    budget.map(|mib| mib / 2).filter(|&mib| mib > 0)
}

/// "+" on the local cache budget: twice the cap, or from Auto (a saved 0 too) a cap at what the caches hold now,
/// `held_mib`.
fn larger_cache_budget(budget: Option<u32>, held_mib: u32) -> Option<u32> {
    Some(budget.filter(|&mib| mib > 0).map_or(held_mib, |mib| mib.saturating_mul(2)))
}

/// A camera speed as the window keeps it: tenths, so the value shown is the value used, inside the speed range.
fn camera_speed(value: f64) -> f32 {
    ((value as f32 * 10.0).round() / 10.0).clamp(*CAMERA_SPEED_RANGE.start(), *CAMERA_SPEED_RANGE.end())
}

/// A whole-number field's value as a stored count: below 0 is 0, past what `T` holds is `max`.
fn count<T: TryFrom<i64>>(value: i64, max: T) -> T {
    T::try_from(value.max(0)).unwrap_or(max)
}

/// What the General page shows besides the working copy, read once per pass: which languages a font draws, the
/// machine's cores and memory, the hardware's GPU raytracing, and the texts built from them.
struct GeneralShown {
    /// For each of [`LANGUAGES`], whether a font on this system draws it.
    drawable: Vec<bool>,
    gpu_raytracing_supported: bool,
    gpu_budget_help: &'static str,
    /// The folder the reference's (unavailable) Cache directory row shows.
    cache_directory: String,
    #[cfg(not(target_arch = "wasm32"))]
    cores: u32,
    #[cfg(not(target_arch = "wasm32"))]
    cores_note: String,
    #[cfg(not(target_arch = "wasm32"))]
    save_ram_help: String,
    /// The bytes the percentage stands for on this machine, shown with the row as the reference shows it beside it
    #[cfg(not(target_arch = "wasm32"))]
    save_ram_estimate: String,
    #[cfg(not(target_arch = "wasm32"))]
    local_cache_default: String,
    /// The Nightly profile's data folder, which the launcher fixes before the app starts.
    #[cfg(not(target_arch = "wasm32"))]
    data_root: Option<String>,
    #[cfg(not(target_arch = "wasm32"))]
    data_folder_default: String,
}

impl GeneralShown {
    fn of(app: &TextureCraftApp, prefs: &Prefs, ctx: &egui::Context) -> Self {
        let drawable = LANGUAGES.iter().map(|language| app.fonts.covers_language(language.code)).collect();
        let gpu_budget_help = tr(
            "This session uses the graphics driver's allocation limits. Auto frees cached layer inputs and retries when a GPU allocation fails. When the layer cache exceeds the selected budget, TextureCraft frees inputs from other texture sets, least recently used first. The active texture set keeps its inputs even if they exceed the budget. Compatible desktop texture exports use the CPU when their GPU working buffers exceed the selected budget.",
        );

        #[cfg(not(target_arch = "wasm32"))]
        {
            let (cores, available_ram_bytes) = settings_resources(ctx);
            let budget_bytes = texturecraft_engine::formats::save_ram_budget(available_ram_bytes, prefs.save_ram_percent);
            let save_ram_help = tr("Share of free memory that saving and imports may use. 0 % uses at least 1 %").to_owned();
            let save_ram_estimate = format!("≈ {:.2} GiB", budget_bytes as f64 / (1_u64 << 30) as f64);
            GeneralShown {
                drawable,
                gpu_raytracing_supported: texturecraft_render::gpu_bake::raytracing_available(),
                gpu_budget_help,
                cache_directory: std::env::temp_dir().display().to_string(),
                cores,
                cores_note: cores_in_total(cores),
                save_ram_help,
                save_ram_estimate,
                local_cache_default: crate::local_cache_folder("").display().to_string(),
                data_root: crate::has_data_root().then(|| crate::data_dir().display().to_string()),
                data_folder_default: crate::data_folder("").display().to_string(),
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (prefs, ctx);
            GeneralShown { drawable, gpu_raytracing_supported: false, gpu_budget_help, cache_directory: String::new() }
        }
    }
}

/// The General page's groups, in the reference window's order.
fn general_groups<'a>(prefs: &'a Prefs, shown: &'a GeneralShown) -> Vec<GroupSpec<'a>> {
    let not_available = tr(NOT_AVAILABLE);

    // A language whose script no font draws is listed by its English name and disabled
    let mut languages = vec![Entry::new(SYSTEM_LANGUAGE, tr("Default (System Language)"))];
    for (language, drawable) in LANGUAGES.iter().zip(&shown.drawable).filter(|(language, _)| crate::i18n::available(language.code)) {
        languages.push(if *drawable {
            Entry::new(language.code, language.name)
        } else {
            Entry::new(language.code, language.english).disabled_reason(tr("No font on this system can show this language"))
        });
    }
    let language = if LANGUAGES.iter().any(|language| language.code == prefs.language) { prefs.language.as_str() } else { SYSTEM_LANGUAGE };
    let interface = vec![
        RowSpec::new(key::LANGUAGE, tr("Language"), RowKind::choice(language, languages)).keywords("language locale"),
        RowSpec::new(key::KEYBOARD_HELPER, tr("Show keyboard helper"), RowKind::Bool(prefs.show_keyboard_helper)),
        RowSpec::new(key::WORLD_AXES, tr("Show world axes"), RowKind::Bool(prefs.show_world_axes)),
        RowSpec::new(key::BACKGROUND, tr("Background color"), RowKind::Custom).keywords("top bottom background colour eyedropper"),
        RowSpec::new(key::ONLY_SELECTED, tr("Only display the selected material when painting"), RowKind::Bool(prefs.only_selected_material_when_painting))
            .tooltip(tr("The keyboard helper and selected-material view preferences are saved for future use.")),
        RowSpec::new(
            key::VIEWPORT_SCALING,
            tr("Viewport Scaling"),
            RowKind::choice(VIEWPORT_SCALING_AUTO, vec![Entry::new(VIEWPORT_SCALING_AUTO, tr("Auto"))]),
        ),
    ];

    let compositing = if prefs.gpu_compositing { COMPOSITING_GPU } else { COMPOSITING_CPU };
    let compositors = vec![Entry::new(COMPOSITING_GPU, tr("GPU (Automatic)")), Entry::new(COMPOSITING_CPU, tr("CPU"))];
    let layer_stack = vec![
        RowSpec::new(key::COMPOSITING, tr("Layer compositing"), RowKind::choice(compositing, compositors))
            // PLAN: assumed `RowSpec::tooltip(&str)` (chrome-w2, ruling #5): production's hover texts stay hover texts
            .tooltip(tr("GPU uses the CPU on unsupported devices or layer stacks. CPU forces software composition.")),
        RowSpec::new(key::GPU_BUDGET, tr("GPU memory budget"), RowKind::Custom).tooltip(shown.gpu_budget_help).keywords("gpu memory budget auto megabytes"),
        RowSpec::new(key::START_PREVIEW, tr("Low-resolution material preview"), RowKind::Bool(prefs.material_start_preview)).tooltip(tr(
            "Show a quick preview after opening or resizing until the detailed CPU tiles or the first GPU composite are ready. Turn off to see the finished result as it arrives.",
        )),
        RowSpec::new(key::UV_SCALE, tr("Default UV scale for materials"), RowKind::float(1.0, 0.0..=10.0, 0)).enabled(false).tooltip(not_available),
        RowSpec::new(key::SIMPLIFIED_THUMBNAILS, tr("Use simplified thumbnails (improves performance)"), RowKind::Bool(true))
            .enabled(false)
            .tooltip(not_available),
    ];

    let speeds = f64::from(*CAMERA_SPEED_RANGE.start())..=f64::from(*CAMERA_SPEED_RANGE.end());
    let speed = |key: &'a str, label: &'a str, value: f32| RowSpec::new(key, label, RowKind::float(f64::from(value), speeds.clone(), 1)).step(0.1);
    let zoom_axes: Vec<_> = ZoomAxis::ALL.into_iter().map(|axis| Entry::new(axis.label(), tr(axis.label()))).collect();
    let camera = vec![
        speed(key::ROTATION_SPEED, tr("Rotation speed"), prefs.rotation_speed),
        speed(key::ZOOM_SPEED, tr("Zoom speed"), prefs.zoom_speed),
        RowSpec::new(key::ZOOM_INVERSE, tr("Inverse direction"), RowKind::Bool(prefs.zoom_inverse)),
        speed(key::WHEEL_SPEED, tr("Wheel speed"), prefs.wheel_speed),
        RowSpec::new(key::WHEEL_INVERSE, tr("Inverse direction"), RowKind::Bool(prefs.wheel_inverse)),
        RowSpec::new(key::ZOOM_AXIS, tr("Zoom axis"), RowKind::choice(prefs.zoom_axis.label(), zoom_axes))
            .tooltip(tr("Choose the drag axis for the 3D view and the Zoom buttons in both views.")),
    ];

    let (gpu_raytracing_enabled, gpu_raytracing_ticked) = gpu_raytracing_check(shown.gpu_raytracing_supported, prefs.gpu_raytracing);
    let baking = vec![
        // The browser has no local cache directory to keep them in
        RowSpec::new(key::SAVE_PREPROCESSED, tr("Save preprocessed scene files"), RowKind::Bool(prefs.save_preprocessed_scene_files))
            .visible(cfg!(not(target_arch = "wasm32")))
            .tooltip(tr("Keeps the prepared high poly meshes in the local cache directory, so loading the same files again starts sooner.")),
        RowSpec::new(key::LIVE_PREVIEW_BAKING, tr("Enable live preview baking process"), RowKind::Bool(prefs.live_preview_baking)),
        RowSpec::new(key::GPU_RAYTRACING, tr("Enable GPU raytracing"), RowKind::Bool(gpu_raytracing_ticked))
            .enabled(gpu_raytracing_enabled)
            .tooltip(tr("Bakes cast their rays on the graphics card when one is available. Off, they run on the CPU.")),
        RowSpec::new(key::GPU_RAYTRACING_NOTE, tr(GPU_RAYTRACING_UNAVAILABLE), RowKind::CustomRows).visible(!gpu_raytracing_enabled),
    ];

    #[cfg(not(target_arch = "wasm32"))]
    let local_cache = RowSpec::new(key::LOCAL_CACHE, tr("Local cache directory"), RowKind::Custom)
        .tooltip(tr("Cooked material maps and packages for MaterialCraft go to its work folder."));
    // The browser has no folders
    #[cfg(target_arch = "wasm32")]
    let local_cache = RowSpec::new(key::LOCAL_CACHE, tr("Local cache directory"), RowKind::Custom).enabled(false).tooltip(not_available);
    let preview = vec![
        local_cache,
        RowSpec::new(key::CACHE_BUDGET, tr("Local cache budget (in MB)"), RowKind::Custom).tooltip(tr(
            "Memory for maps TextureCraft can rebuild: generator fields, curvature and micro details, layers below the painted one, path tiles and thumbnails. On Auto they are kept while the system has memory to spare and the least recently used go first when it gets tight or they pass Max RAM for file work. A number caps them in MB as well.",
        )),
        RowSpec::new(key::PREVIEW_SHADER, tr("Material preview shader"), RowKind::Custom).enabled(false).tooltip(not_available),
    ];

    // The launcher fixes the Nightly data folder before the app starts
    #[cfg(not(target_arch = "wasm32"))]
    let data_folder = Some(match &shown.data_root {
        Some(root) => RowSpec::new(key::DATA_FOLDER, tr("Data folder"), RowKind::Text(root))
            .enabled(false)
            .tooltip(tr("TextureCraft Nightly keeps its data in its own profile.")),
        None => RowSpec::new(key::DATA_FOLDER, tr("Data folder"), RowKind::Custom).tooltip(tr("Applies on restart.")),
    });
    #[cfg(target_arch = "wasm32")]
    let data_folder = None;
    let cache_directory =
        RowSpec::new(key::CACHE_DIRECTORY, tr("Cache directory"), RowKind::Text(&shown.cache_directory)).enabled(false).tooltip(not_available);
    let files = std::iter::once(cache_directory).chain(data_folder).collect();

    let sparse = vec![RowSpec::new(key::HARDWARE_ACCELERATION, tr("Hardware support acceleration"), RowKind::Bool(true)).enabled(false).tooltip(not_available)];

    // The browser does no file work on threads of its own
    #[cfg(not(target_arch = "wasm32"))]
    let machine = {
        let cores = i64::from(shown.cores.max(1));
        let threads = i64::from(work_threads_shown(prefs.work_threads, shown.cores));
        vec![
            RowSpec::new(key::WORK_THREADS, tr("Max CPU threads for work"), RowKind::int(threads, 1..=cores).unit_text(&shown.cores_note))
                .tooltip(tr("Threads that paint, bake and export. Applies on restart.")),
            RowSpec::new(
                key::RESERVED_CORES,
                tr("Cores kept for the UI"),
                RowKind::int(i64::from(prefs.reserved_cores), 0..=cores).unit_text(&shown.cores_note),
            )
            .tooltip(tr("Cores that saving, export, import, baking and previews leave free so the window stays responsive.")),
            RowSpec::new(key::SAVE_RAM, tr("Max RAM for file work"), RowKind::int(i64::from(prefs.save_ram_percent), 0..=100).counting(UnitKind::Percent))
                .help(&shown.save_ram_estimate)
                .tooltip(&shown.save_ram_help),
        ]
    };
    #[cfg(target_arch = "wasm32")]
    let machine = Vec::new();
    let resources = machine
        .into_iter()
        .chain([
            RowSpec::new(
                key::PROJECT_OPEN_LIMIT,
                tr("Max project size on open"),
                RowKind::int(i64::from(prefs.project_open_limit_gib), 1..=i64::from(u32::MAX)).unit_text(tr("GiB")),
            )
            .tooltip(tr("Maximum decompressed project data. Increase this limit to open larger projects.")),
            RowSpec::new(key::UNDO_STEPS, tr("Undo history steps"), RowKind::int(i64::from(prefs.undo_history_steps), 0..=i64::from(u32::MAX)))
                .tooltip(tr("Undo steps each project keeps; the oldest are dropped beyond them. 0 keeps every step.")),
            RowSpec::new(key::RECENT_PROJECTS, tr("Recent projects limit"), RowKind::int(i64::from(prefs.recent_projects_limit), 0..=i64::from(u16::MAX)))
                .tooltip(tr("Number of recent projects to remember. 0 disables recent-project history.")),
        ])
        .collect();

    // The browser has no autosave
    #[cfg(not(target_arch = "wasm32"))]
    let autosave = Some(GroupSpec::new(
        Some(tr("AUTOSAVE")),
        vec![RowSpec::new(
            key::AUTOSAVE,
            tr("Autosave every"),
            RowKind::int(i64::from(prefs.autosave_minutes), 0..=i64::from(u32::MAX)).counting(UnitKind::Minutes),
        )],
    ));
    #[cfg(target_arch = "wasm32")]
    let autosave = None;
    [
        GroupSpec::new(Some(tr("INTERFACE OPTIONS")), interface),
        GroupSpec::new(Some(tr("LAYER STACK OPTIONS")), layer_stack),
        GroupSpec::new(Some(tr("CAMERA OPTIONS")), camera),
        GroupSpec::new(Some(tr("BAKING OPTIONS")), baking),
        GroupSpec::new(Some(tr("PREVIEW OPTIONS")), preview),
        GroupSpec::new(Some(tr("FILES")), files),
        GroupSpec::new(Some(tr("SPARSE VIRTUAL TEXTURE")), sparse),
        GroupSpec::new(Some(tr("RESOURCES")), resources),
    ]
    .into_iter()
    .chain(autosave)
    .collect()
}

/// A General page row's edit, written into the working copy.
fn set_general(prefs: &mut Prefs, shown: &GeneralShown, key: &str, value: PrefValue) {
    #[cfg(target_arch = "wasm32")]
    let _ = shown;
    match (key, value) {
        (key::LANGUAGE, PrefValue::Choice(code)) => prefs.language = code,
        (key::KEYBOARD_HELPER, PrefValue::Bool(on)) => prefs.show_keyboard_helper = on,
        (key::WORLD_AXES, PrefValue::Bool(on)) => prefs.show_world_axes = on,
        (key::ONLY_SELECTED, PrefValue::Bool(on)) => prefs.only_selected_material_when_painting = on,
        (key::COMPOSITING, PrefValue::Choice(id)) => prefs.gpu_compositing = id == COMPOSITING_GPU,
        (key::START_PREVIEW, PrefValue::Bool(on)) => prefs.material_start_preview = on,
        (key::ROTATION_SPEED, PrefValue::Float(value)) => prefs.rotation_speed = camera_speed(value),
        (key::ZOOM_SPEED, PrefValue::Float(value)) => prefs.zoom_speed = camera_speed(value),
        (key::ZOOM_INVERSE, PrefValue::Bool(on)) => prefs.zoom_inverse = on,
        (key::WHEEL_SPEED, PrefValue::Float(value)) => prefs.wheel_speed = camera_speed(value),
        (key::WHEEL_INVERSE, PrefValue::Bool(on)) => prefs.wheel_inverse = on,
        (key::ZOOM_AXIS, PrefValue::Choice(id)) => prefs.zoom_axis = ZoomAxis::ALL.into_iter().find(|axis| axis.label() == id).unwrap_or_default(),
        (key::SAVE_PREPROCESSED, PrefValue::Bool(on)) => prefs.save_preprocessed_scene_files = on,
        (key::LIVE_PREVIEW_BAKING, PrefValue::Bool(on)) => prefs.live_preview_baking = on,
        (key::GPU_RAYTRACING, PrefValue::Bool(on)) => prefs.gpu_raytracing = on,
        #[cfg(not(target_arch = "wasm32"))]
        (key::WORK_THREADS, PrefValue::Int(threads)) => prefs.work_threads = work_threads_stored(count(threads, u32::MAX), shown.cores),
        #[cfg(not(target_arch = "wasm32"))]
        (key::RESERVED_CORES, PrefValue::Int(cores)) => prefs.reserved_cores = count(cores, u32::MAX),
        #[cfg(not(target_arch = "wasm32"))]
        (key::SAVE_RAM, PrefValue::Int(percent)) => prefs.save_ram_percent = count(percent.min(100), 100),
        (key::PROJECT_OPEN_LIMIT, PrefValue::Int(gib)) => prefs.project_open_limit_gib = count(gib, u32::MAX).max(1),
        (key::UNDO_STEPS, PrefValue::Int(steps)) => prefs.undo_history_steps = count(steps, u32::MAX),
        (key::RECENT_PROJECTS, PrefValue::Int(limit)) => prefs.recent_projects_limit = count(limit, u16::MAX),
        #[cfg(not(target_arch = "wasm32"))]
        (key::AUTOSAVE, PrefValue::Int(minutes)) => prefs.autosave_minutes = count(minutes, u32::MAX),
        // Viewport Scaling offers only Auto, and the reference rows the app lacks are disabled
        _ => {}
    }
}

/// Draws the General page's custom row `key`; returns whether it changed the working copy.
fn general_row(host: &mut SettingsHost<'_>, ui: &mut Ui, key: &str) -> bool {
    match key {
        key::BACKGROUND => background_row(host, ui),
        key::GPU_BUDGET => {
            use craft::ui::choice::Checkbox;
            use craft::ui::contract::FieldLayout;
            use craft::ui::form::Field;

            let stored = host.draft.prefs.gpu_memory_budget_mb;
            // Auto is the stored 0; the box beside the field says so, as production's did
            let auto = stored == 0;
            let mut next = None;
            Row::new().show(ui, |ui, _| {
                Field::new(tr("Auto GPU memory budget")).id_salt("gpu_auto").layout(FieldLayout::After).show(ui, |ui, _| {
                    if let Some(on) = Checkbox::new(Bind::given(auto)).show(ui).events.landed().copied() {
                        next = Some(if on { 0 } else { CHOSEN_GPU_MEMORY_START_MB });
                    }
                });
                let shown = (!auto).then(|| f64::from(stored));
                let field = NumberField::new(tr("GPU memory budget"), Bind::given(shown))
                    .automatic(true)
                    .whole_only(true)
                    .range(1.0..=f64::from(u32::MAX))
                    .unit(tr("MB"))
                    .enabled(!auto)
                    .show(ui);
                if let Some(value) = field.edit.events.landed().copied() {
                    next = Some(budget_mib(value).unwrap_or(0));
                }
            });
            let changed = next.is_some_and(|next| next != stored);
            if let Some(next) = next {
                host.draft.prefs.gpu_memory_budget_mb = next;
            }
            changed
        }
        key::LOCAL_CACHE => local_cache_row(host, ui),
        key::CACHE_BUDGET => cache_budget_row(host, ui),
        key::PREVIEW_SHADER => {
            let _ = Button::new(tr("Select a preview shader")).detail(tr("(default)")).enabled(false).show(ui);
            false
        }
        #[cfg(not(target_arch = "wasm32"))]
        key::DATA_FOLDER => {
            let before = host.draft.prefs.data_folder.clone();
            let row = PathRow::new(tr("Data folder"), Bind::bound(&mut host.draft.prefs.data_folder))
                .placeholder(Label::from(host.shown.data_folder_default.clone()))
                .button(tr("Choose the data folder"))
                .browse_look(BrowseLook::Icon)
                .show(ui);
            host.ask_data_folder |= row.browse;
            host.draft.prefs.data_folder != before
        }
        key::GPU_RAYTRACING_NOTE => {
            let _ = Notice::new(Tone::Bad, tr(GPU_RAYTRACING_UNAVAILABLE)).layout(NoticeLayout::Inline).show(ui);
            false
        }
        _ => false,
    }
}

/// The Background color row: for the top then the bottom side, a colour well and an eyedropper that picks the side's
/// colour from the screen, answered on a later pass through the app's screen pick ([`show`]).
fn background_row(host: &mut SettingsHost<'_>, ui: &mut Ui) -> bool {
    let mut changed = false;
    let setup = crate::color_bar::picker_setup(host.app.picker_space, host.app.picker_model);
    Row::new().show(ui, |ui, _| {
        for (index, side) in BACKGROUND_SIDES.into_iter().enumerate() {
            let name = tr(side);
            let current = PickedColor::rgb(Srgba::from_linear_rgb(host.draft.prefs.background[index]));
            let well = ColorPopover::new(name, Bind::given(current)).picker(&setup).show(ui);
            if let Some(picked) = well.events.value() {
                let linear = picked.color.to_linear_rgb();
                changed |= linear != host.draft.prefs.background[index];
                host.draft.prefs.background[index] = linear;
            }
            if let Some(space) = well.space {
                host.app.picker_space = space;
            }
            if let Some(model) = well.model {
                host.app.picker_model = Some(model);
            }

            let label = trf("Pick the {overlay} Color from the Screen", &[("overlay", &name)]);
            let eyedropper = IconButton::new(IconId::new("eyedropper")).label(label).id_salt(("eyedropper", index)).show(ui);
            if clicked(&eyedropper) || matches!(well.screen_pick, Some(ScreenPickGesture::Clicked)) {
                host.app.screen_pick.arm(background_owner(index));
            }
        }
    });
    changed
}

/// The Local cache directory row: the folder typed over the default it shows, and "R", which goes back to the default.
fn local_cache_row(host: &mut SettingsHost<'_>, ui: &mut Ui) -> bool {
    let before = host.draft.prefs.local_cache_directory.clone();
    #[cfg(not(target_arch = "wasm32"))]
    let placeholder = Label::from(host.shown.local_cache_default.clone());
    #[cfg(target_arch = "wasm32")]
    let placeholder = Label::from("");
    Row::new().sizing(Sizing::FillWidth).show(ui, |ui, _| {
        let _ = TextField::new(tr("Local cache directory"), Bind::bound(&mut host.draft.prefs.local_cache_directory))
            .placeholder(placeholder.clone())
            .sizing(Sizing::FillWidth)
            .id_salt("folder")
            .show(ui);
        // Screen readers hear what the single letter does
        let reset = Button::new(format!("R, {}", tr("Reset to the default folder")))
            .painted("R")
            .tooltip(TooltipSpec::new(Label::from(tr("Reset to the default folder"))))
            .id_salt("reset")
            .show(ui);
        if clicked(&reset) {
            host.draft.prefs.local_cache_directory.clear();
        }
    });
    host.draft.prefs.local_cache_directory != before
}

/// The Local cache budget row: "−" and "+" over the cap, and the cap typed in MB, empty for Auto.
fn cache_budget_row(host: &mut SettingsHost<'_>, ui: &mut Ui) -> bool {
    let before = host.draft.prefs.cache_budget_mib;
    Row::new().show(ui, |ui, _| {
        let step = |icon: &'static str, glyph: &str, words: &'static str| {
            IconButton::new(IconId::new(icon)).label(format!("{glyph}, {}", tr(words))).tooltip(TooltipSpec::new(Label::from(tr(words)))).id_salt(icon)
        };
        if clicked(&step("minus", "−", "Smaller cache budget").show(ui)) {
            host.draft.prefs.cache_budget_mib = smaller_cache_budget(host.draft.prefs.cache_budget_mib);
        }
        if clicked(&step("plus", "+", "Larger cache budget").show(ui)) {
            let held_mib = texturecraft_engine::compose::cache_budget::ledger().held_bytes().div_ceil(1 << 20);
            let held_mib = u32::try_from(held_mib).unwrap_or(u32::MAX).max(1);
            host.draft.prefs.cache_budget_mib = larger_cache_budget(host.draft.prefs.cache_budget_mib, held_mib);
        }

        // A saved 0 shows as Auto: no cap
        let shown = host.draft.prefs.cache_budget_mib.filter(|&mib| mib > 0).map(f64::from);
        let field =
            NumberField::new(tr("Local cache budget (in MB)"), Bind::given(shown)).automatic(true).whole_only(true).range(1.0..=f64::from(u32::MAX)).show(ui);
        if let Some(next) = field.edit.events.landed().copied() {
            host.draft.prefs.cache_budget_mib = budget_mib(next);
        }
    });
    host.draft.prefs.cache_budget_mib != before
}

/// The logical CPUs and free RAM, read once a second while Settings is open (not every frame).
#[cfg(not(target_arch = "wasm32"))]
fn settings_resources(ctx: &egui::Context) -> (u32, u64) {
    let id = egui::Id::unique("settings_resources");
    let now = ctx.input(|input| input.time);
    ctx.request_repaint_after(std::time::Duration::from_secs(1));

    if let Some((sampled_at, cores, available_ram_bytes)) = ctx.data(|data| data.get_temp::<(f64, u32, u64)>(id))
        && (0.0..1.0).contains(&(now - sampled_at))
    {
        return (cores, available_ram_bytes);
    }

    let (cores, available_ram_bytes) = texturecraft_engine::formats::available_save_resources();
    let cores = u32::try_from(cores).unwrap_or(u32::MAX);
    ctx.data_mut(|data| data.insert_temp(id, (now, cores, available_ram_bytes)));
    (cores, available_ram_bytes)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn feedback_control_preferences_survive_confirming_an_open_draft() {
        let context = egui::Context::default();
        let session = texturecraft_engine::Session::closed().unwrap();
        let mut app = TextureCraftApp::new(&eframe::CreationContext::_new_kittest(context.clone()), session);
        let mut draft = SettingsDraft::of(&app);
        draft.keymap.insert("file.save".into(), "Ctrl+Alt+S".into());
        draft.library_name = "Studio".into();
        draft.prefs.autosave_minutes = 30;
        app.ui.windows.settings = true;
        app.ui.windows.settings_draft = Some(draft);

        let layout = serde_json::json!({"layout": "Only3D"});
        assert_eq!(crate::control::handle(&mut app, &context, "ui.set", &layout)["ok"], true);
        assert_eq!(app.ui.windows.settings_draft.as_ref().unwrap().prefs.autosave_minutes, 30);

        let prefs = serde_json::json!({"prefs": {"gpu_raytracing": false}});
        assert_eq!(crate::control::handle(&mut app, &context, "ui.set", &prefs)["ok"], true);
        let draft = app.ui.windows.settings_draft.take().unwrap();
        assert_eq!(draft.prefs.autosave_minutes, 30, "an unrelated control update keeps the pending interval");
        assert_eq!(draft.library_name, "Studio");
        apply(&mut app, draft);

        assert!(!app.ui.prefs.gpu_raytracing, "confirming Settings keeps the control update");
        assert_eq!(app.ui.prefs.autosave_minutes, 30, "confirming Settings applies the pending interval");
        assert_eq!(app.ui.keymap.get("file.save").map(String::as_str), Some("Ctrl+Alt+S"));
    }

    #[test]
    fn feedback_control_refreshes_changed_preferences_in_an_open_draft() {
        let context = egui::Context::default();
        let session = texturecraft_engine::Session::closed().unwrap();
        let mut app = TextureCraftApp::new(&eframe::CreationContext::_new_kittest(context.clone()), session);
        app.ui.prefs.language = "fr".into();
        let mut draft = SettingsDraft::of(&app);
        draft.prefs.autosave_minutes = 30;
        draft.prefs.language = "ja".into();
        draft.prefs.data_folder = "pending-data".into();
        app.ui.windows.settings = true;
        app.ui.windows.settings_draft = Some(draft);

        let invalid = serde_json::json!({"prefs": {"autosave_minutes": -1}});
        assert_eq!(crate::control::handle(&mut app, &context, "ui.set", &invalid)["ok"], false);
        assert_eq!(app.ui.prefs.autosave_minutes, Prefs::default().autosave_minutes);
        assert_eq!(app.ui.windows.settings_draft.as_ref().unwrap().prefs.autosave_minutes, 30);

        let update = serde_json::json!({"prefs": {"autosave_minutes": 45}});
        assert_eq!(crate::control::handle(&mut app, &context, "ui.set", &update)["ok"], true);
        let draft = app.ui.windows.settings_draft.take().unwrap();

        assert_eq!(draft.prefs.autosave_minutes, 45, "the external change takes precedence for the same field");
        assert_eq!(draft.prefs.language, Prefs::default().language, "an omitted field reset by the request counts as a change");
        assert_eq!(draft.prefs.data_folder, "pending-data", "an unchanged live field keeps its pending edit");
    }

    #[test]
    fn feedback_changing_the_autosave_interval_reschedules_the_deadline() {
        let context = egui::Context::default();
        let session = texturecraft_engine::sample_session(128, 32).unwrap();
        let mut app = TextureCraftApp::new(&eframe::CreationContext::_new_kittest(context), session);
        app.session.modified = true;
        app.ui.prefs.autosave_minutes = 120;
        app.last_time = 10.0;
        app.next_autosave = 120.0 * 60.0;
        let mut draft = SettingsDraft::of(&app);
        draft.prefs.autosave_minutes = 1;

        apply(&mut app, draft);

        assert_eq!(app.next_autosave, 70.0, "the new interval starts at the current frame time");
        app.last_time = 20.0;
        let draft = SettingsDraft::of(&app);
        apply(&mut app, draft);
        assert_eq!(app.next_autosave, 70.0, "an unchanged interval keeps the deadline");
    }

    #[test]
    fn max_cpu_threads_shows_every_thread_at_the_slider_end_and_keeps_it_as_every_thread() {
        let cores = 8;

        assert_eq!(work_threads_shown(0, cores), cores, "every thread is the slider's end");
        assert_eq!(work_threads_shown(64, cores), cores, "a larger machine's choice stays inside this one");
        assert_eq!(work_threads_stored(cores, cores), 0, "the end follows any machine's core count");
        assert_eq!(work_threads_stored(work_threads_shown(3, cores), cores), 3);
    }

    #[test]
    fn a_folder_answer_cannot_edit_a_reopened_settings_window() {
        let session = texturecraft_engine::Session::closed().unwrap();
        let context = egui::Context::default();
        let mut app = TextureCraftApp::new(&eframe::CreationContext::_new_kittest(context.clone()), session);
        let answer = |app: &mut TextureCraftApp, folder: &str| {
            let reply = crate::control::handle(app, &context, "ui.pick", &serde_json::json!({"folder": folder}));
            assert_eq!(reply["ok"], true, "{reply}");
            // The frame's picker pump settles the answer, then the app reads it
            app.framework_files.pump(None::<&eframe::Frame>);
            crate::file_dialogs::run_file_dialog_answers(app);
        };
        app.ui.windows.settings = true;

        // The window that asked takes the answer
        app.ui.windows.settings_draft = Some(SettingsDraft::of(&app));
        ask_folder(&mut app);
        assert!(app.framework_host.files().pending_pick().is_some(), "the folder dialog is open");
        answer(&mut app, "answered-folder");
        assert_eq!(app.ui.windows.settings_draft.as_ref().unwrap().prefs.data_folder, "answered-folder");

        // A window opened again after the ask does not
        app.ui.windows.settings_draft = Some(SettingsDraft::of(&app));
        let before = app.ui.windows.settings_draft.as_ref().unwrap().prefs.data_folder.clone();
        ask_folder(&mut app);
        app.ui.windows.settings_draft = Some(SettingsDraft::of(&app));
        answer(&mut app, "chosen-folder");

        assert!(app.framework_host.files().pending_pick().is_none(), "the answer ends the ask");
        assert_eq!(app.ui.windows.settings_draft.unwrap().prefs.data_folder, before);
    }
}
