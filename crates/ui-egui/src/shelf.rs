//! The Assets panel: built-in, saved and project assets in one grid by type, library and search, dragged onto the layer stack, the views or the brush

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use craft::host::queue::Priority;
use craft::i18n::matcher::Matcher;
use craft::ui::contract::{Bind, LeastWidth, ListDrag, MemoKey, MemoProps, SelectMode, Show as _, ShowContainer as _};
use craft::ui::display::{PictureSize, Text};
use craft::ui::layout::RowAlign;
use craft::ui::layout_components::{Row, Stack};
use craft::ui::patterns::presets::{PresetBrowser, PresetEvent, PresetFns, PresetListStyle, PresetRow, PresetRowMenu, PresetSource, PresetState};
use craft::ui::runtime::env::Env;
use craft::ui::sections::Panel;
use craft::ui::text::TextField;
use craft::ui::tile_grid::{CaptionPlace, TileZoom};
use egui::Ui;
use egui_phosphor::regular as ic;
use serde_json::json;

use crate::TextureCraftApp;
use crate::i18n::{tr, trf};
use crate::shelf_entry::{ShelfEntry, ShelfKey};
use crate::shelf_query::ShelfQuery;
use crate::state::UiState;
use crate::thumbs::{AppThumbKey, Thumbs};

/// The side of the picture a dragged tile shows by the pointer, in points: the medium tile's picture, which the grid already rendered
const DRAG_PICTURE_SIDE: f32 = 60.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tab {
    Materials,
    Smart,
    Masks,
    Filters,
    Brushes,
    Alphas,
    /// Procedural patterns and the project's images
    Textures,
    Environments,
}

/// The shelf tabs: icon and (English, translated where shown) name
pub(crate) const TABS: [(Tab, &str, &str); 8] = [
    (Tab::Materials, ic::SPHERE, "Materials"),
    (Tab::Smart, ic::STACK, "Smart materials"),
    (Tab::Masks, ic::CIRCLE_HALF, "Smart masks"),
    (Tab::Filters, ic::FUNNEL, "Filters"),
    (Tab::Brushes, ic::PAINT_BRUSH_BROAD, "Brushes"),
    (Tab::Alphas, ic::SHAPES, "Alphas"),
    (Tab::Textures, ic::IMAGE, "Textures"),
    (Tab::Environments, ic::SUN_HORIZON, "Environments"),
];

/// A shelf asset: built in (by id), a saved smart material (file path) or an image resource.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asset {
    Material(&'static str),
    SmartMask(&'static str),
    /// A smart mask file the user saved
    SavedMask(String),
    Filter(&'static str),
    Alpha(&'static str),
    Library(String),
    Texture(String),
}

impl Asset {
    /// Assets that add layers (built-in and saved smart materials).
    pub fn is_material(&self) -> bool {
        matches!(self, Asset::Material(_) | Asset::Library(_))
    }

    /// Assets a 3D view drop puts on the texture set under the pointer
    pub fn goes_onto_set(&self) -> bool {
        self.is_material() || matches!(self, Asset::Texture(_))
    }
}

/// The drag-and-drop payload of a shelf tile.
#[derive(Clone)]
pub struct ShelfDrag {
    pub asset: Asset,
    pub label: String,
}

/// Apply `asset` the way a shelf click does: a simple material becomes the brush's material (no
/// layer), a smart material does nothing (its tile is highlighted), a smart mask on the selected layer, a filter on the selection (its mask when the mask is selected), an alpha
/// on the brush, a texture as an image fill.
pub fn apply(app: &mut TextureCraftApp, asset: &Asset) {
    let (cmd, params) = match asset {
        Asset::Material(id) if texturecraft_engine::materials::brush_values(id).is_some() => ("tool.material", json!({"material": id})),

        // A smart material (several layers) is no brush material: a click only highlights its tile, dragging adds the layers
        Asset::Material(_) => return,
        Asset::Library(path) => ("material.load", json!({"path": path})),
        Asset::SmartMask(id) => ("mask.smart.apply", json!({"name": id})),
        Asset::SavedMask(path) => ("mask.smart.apply", json!({"path": path})),
        Asset::Filter(id) => {
            let content = crate::layers_panel::targets_content(app);
            if app.run("effect.add.filter", json!({"filter": id, "target": if content { "content" } else { "mask" }})).is_some()
                && content
                && let Some(name) = unpainted_paint_layer(app)
            {
                // Otherwise the filter seems to do nothing: it has nothing to change yet
                app.toast(trf("\"{layer}\" has no paint yet: the filter changes what you paint on it.", &[("layer", &name)]), false);
            }
            return;
        }
        Asset::Alpha(id) => ("tool.brush", json!({"alpha": {"library": id}})),
        Asset::Texture(name) => ("layer.add.image", json!({"name": name})),
    };

    app.run(cmd, params);
}

/// Apply `asset` the way a drop on a view does: a material becomes a new fill layer (a smart
/// material a folder) at the top of the stack; everything else as a click
pub(crate) fn apply_dropped(app: &mut TextureCraftApp, asset: &Asset) {
    match asset {
        Asset::Material(id) => {
            app.run("material.apply", json!({"material": id, "top": true}));
        }
        Asset::Library(path) => {
            app.run("material.load", json!({"path": path, "top": true}));
        }
        _ => apply(app, asset),
    }
}

/// The selected layer's name when it is a paint layer with nothing painted (in itself or in its
/// content paint effects).
fn unpainted_paint_layer(app: &TextureCraftApp) -> Option<String> {
    use texturecraft_engine::core::{EffectKind, LayerKind};
    let s = &app.session;
    let layer = s.selected_layer().and_then(|id| s.doc.project.content_layer(id))?;
    if !matches!(layer.kind, LayerKind::Paint) {
        return None;
    }

    let ids: Vec<_> = std::iter::once(layer.id).chain(layer.content_effects.iter().filter(|e| matches!(e.kind, EffectKind::Paint)).map(|e| e.id)).collect();
    let painted = s.doc.pixels.layers.iter().any(|((id, _), img)| ids.contains(id) && img.allocated_count() > 0);
    (!painted).then(|| layer.name.clone())
}

/// Which dock tab an Assets panel is: each keeps its own query
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ShelfPanel {
    /// The first panel, whose query is the flat `UiState` shelf keys
    First,
    /// The panel the folder button opens, with `UiState::shelf_second`
    Second,
}

impl ShelfPanel {
    /// The id scope that keeps the two panels' widgets apart
    fn scope(self) -> &'static str {
        match self {
            ShelfPanel::First => "assets",
            ShelfPanel::Second => "assets_second",
        }
    }

    /// This panel's query as `ui` holds it
    pub(crate) fn query(self, ui: &UiState) -> ShelfQuery {
        match self {
            ShelfPanel::First => {
                ShelfQuery { filter: ui.shelf_filter.clone(), tab: ui.shelf_tab, path: ui.shelf_path.clone(), favorites_only: ui.shelf_favorites_only }
            }
            ShelfPanel::Second => ui.shelf_second.clone(),
        }
    }

    /// Writes `query` back to where this panel keeps it
    pub(crate) fn store(self, ui: &mut UiState, query: ShelfQuery) {
        match self {
            ShelfPanel::First => {
                ui.shelf_filter = query.filter;
                ui.shelf_tab = query.tab;
                ui.shelf_path = query.path;
                ui.shelf_favorites_only = query.favorites_only;
            }
            ShelfPanel::Second => ui.shelf_second = query,
        }
    }
}

/// The matcher the preset browser uses for `filter`; none for an empty filter
pub(crate) fn text_matcher(folder: &craft::i18n::Folder, filter: &str) -> Option<Matcher> {
    let matcher = Matcher::new(folder, filter);
    (!matcher.is_empty()).then_some(matcher)
}

/// Whether any of `texts` matches; every text does without a matcher
pub(crate) fn matches(matcher: Option<&Matcher>, texts: &[&str]) -> bool {
    matcher.is_none_or(|matcher| texts.iter().any(|text| matcher.score(text).is_some()))
}

/// The Assets panel body (a dock tab) of `panel`
pub(crate) fn body(app: &mut TextureCraftApp, ui: &mut Ui, panel: ShelfPanel) {
    let mut query = panel.query(&app.ui);
    ui.push_id(panel.scope(), |ui| show(app, ui, &mut query));
    panel.store(&mut app.ui, query);
}

/// What the grid shows and the sections under it
struct GridInput<'a> {
    /// The entries of the picked type and folder in display order, with their favourite rank
    entries: &'a [(ShelfEntry, Option<usize>)],
    matcher: Option<&'a Matcher>,
    /// The filter text, which the sections' version follows
    filter: String,
    /// Whether the saved smart materials and the saved smart masks show under the grid
    saved: [bool; 2],
    show_user_brushes: bool,
}

/// The panel: breadcrumb, search, type row, the side panes with the grid, and the footer
fn show(app: &mut TextureCraftApp, ui: &mut Ui, query: &mut ShelfQuery) {
    crate::shelf_library::scan_library(app);
    let matcher = text_matcher(&Env::of(ui).folder(), &query.filter);
    let all_entries = ShelfEntry::all(app);
    let paths = crate::shelf_folders::with_every_library(crate::shelf_folders::paths(&all_entries));

    // A folder that is gone (its last image removed) shows everything again
    if !paths.iter().any(|path| path.starts_with(&query.path)) {
        query.path.clear();
    }

    let folder = query.path.clone();
    let favorites_only = query.favorites_only;
    let mut matching: Vec<(ShelfEntry, Option<usize>)> = {
        // A duplicated preference keeps the first rank it had on disk
        let mut ranks = HashMap::with_capacity(app.ui.shelf_favorites.len());
        for (rank, favorite) in app.ui.shelf_favorites.iter().enumerate() {
            ranks.entry((favorite.kind.as_str(), favorite.id.as_str())).or_insert(rank);
        }

        all_entries
            .into_iter()
            .filter(|entry| {
                let (label, search_name) = entry.search_texts();
                matches(matcher.as_ref(), &[&label, &search_name])
            })
            .filter_map(|entry| {
                let rank = if ranks.is_empty() { None } else { ranks.get(&entry.identity()).copied() };
                (!favorites_only || rank.is_some()).then_some((entry, rank))
            })
            .collect()
    };

    // Hiding non-applicable folders, Filter by path lists only the folders of the assets the search, the type and the
    // favorites keep, in any folder
    let hiding = app.ui.shelf_panes.filter_by_path && app.ui.shelf_panes.hide_non_applicable;
    let mut applicable = if hiding {
        crate::shelf_folders::paths(matching.iter().map(|(entry, _)| entry).filter(|entry| crate::shelf_tabs::shows(query.tab, entry.tab())))
    } else {
        Vec::new()
    };

    // All libraries includes every result without constructing an asset path
    if !folder.is_empty() {
        matching.retain(|(entry, _)| entry.in_folder(&folder));
    }

    let mut counts: Vec<usize> = TABS.iter().map(|(tab, _, _)| matching.iter().filter(|(entry, _)| entry.tab() == *tab).count()).collect();

    // Saved smart materials and masks count toward their tabs even without tiles; they can't be favorites yet
    let in_user_library = !favorites_only && folder.len() <= 1 && folder.first().is_none_or(|library| library == crate::shelf_entry::USER);
    for (tab, masks) in [(Tab::Smart, false), (Tab::Masks, true)] {
        let saved = crate::shelf_library::saved_matching(app, matcher.as_ref(), masks);
        if in_user_library && let Some(count) = TABS.iter().position(|(shown, _, _)| *shown == tab).and_then(|position| counts.get_mut(position)) {
            *count += saved;
        }
        if hiding && !favorites_only && saved > 0 && crate::shelf_tabs::shows(query.tab, tab) {
            applicable.push(vec![crate::shelf_entry::USER.to_string()]);
        }
    }
    let pane_folders: &[Vec<String>] = if hiding { &applicable } else { &paths };

    // PLAN: assumed `shelf_tabs::shows(tab: usize, kind: Tab) -> bool` stays (as.A6 lists it as replaced; the rule "no type picked shows every type" lives there)
    let tab = query.tab;
    let show_user_brushes = !favorites_only
        && crate::shelf_tabs::shows(tab, Tab::Brushes)
        && folder.len() <= 2
        && folder.iter().zip([crate::shelf_entry::USER, "Brushes"]).all(|(selected, part)| selected == part);
    let saved = [Tab::Smart, Tab::Masks].map(|kind| in_user_library && crate::shelf_tabs::shows(tab, kind));
    let mut entries: Vec<_> = matching.into_iter().filter(|(entry, _)| crate::shelf_tabs::shows(tab, entry.tab())).collect();

    // Favorites first, the most recently added first, then by name
    entries.sort_by_cached_key(|(entry, rank)| (rank.unwrap_or(usize::MAX), entry.label().to_lowercase()));

    let input = GridInput { entries: &entries, matcher: matcher.as_ref(), filter: query.filter.clone(), saved, show_user_brushes };

    // The footer and the body both edit the app and the query, one after the other
    let state = RefCell::new((app, query));
    // PLAN: assumed `Panel::collection_body()` reaches Panel (the grid owns the scroll, so the panel's own body scroll must be off)
    Panel::new(tr("Assets"))
        .collection_body()
        .footer(|ui, _| {
            let mut guard = state.borrow_mut();
            let (app, query) = &mut *guard;
            crate::shelf_toolbar::footer(app, ui, query);
        })
        .show(ui, |ui, _| {
            let mut guard = state.borrow_mut();
            let (app, query) = &mut *guard;
            crate::shelf_folders::breadcrumb(ui, &paths, &mut query.path);
            let _ = TextField::search(tr("Search"), Bind::bound(&mut query.filter)).show(ui);
            // The type row at the start, the thumbnail size menu at its end
            Row::new().fill_width().align(RowAlign::SpaceBetween).show(ui, |ui, _| {
                crate::shelf_tabs::row(ui, &mut query.tab, &counts);
                crate::shelf_view::menu(app, ui);
            });
            crate::shelf_panes::show(app, ui, query, pane_folders, |app, ui, _| grid(app, ui, &input));
        });
}

/// The picture key of `entry`: the file the user picked for it, else its own
fn picture(app: &TextureCraftApp, entry: &ShelfEntry) -> Option<AppThumbKey> {
    match crate::shelf_custom_preview::file_for(&app.ui.shelf_custom_previews, entry) {
        Some(file) => Some(AppThumbKey::custom(file)),
        None => entry.picture(&app.session),
    }
}

/// The inputs of the grid's presets: the rows and their pictures
struct ShelfRows {
    rows: Vec<PresetRow<ShelfKey>>,
    pictures: Arc<BTreeMap<ShelfKey, AppThumbKey>>,
    /// The app's picture stores; a picture that finishes loading repaints through them, not through the rows' key
    thumbs: Thumbs,
    /// A digest of what the sections under the tiles show
    sections: u64,
}

impl MemoProps for ShelfRows {
    fn key(&self, key: &mut MemoKey) {
        MemoProps::key(&self.rows, key);
        MemoProps::key(&*self.pictures, key);
        key.write(&self.sections.to_le_bytes());
    }
}

/// The tip of a tile: the big preview over the name
fn tip(ui: &mut Ui, app: &TextureCraftApp, entries: &[(ShelfEntry, Option<usize>)], key: &ShelfKey) {
    let Some((entry, _)) = entries.iter().find(|(entry, _)| entry.key() == *key) else { return };
    Stack::new().width(LeastWidth::Popover).show(ui, |ui, _| {
        if let Some(preview) = entry.preview(&app.session) {
            // The name below it says what the picture is
            app.thumbs.picture("", AppThumbKey::hover(preview)).extent(PictureSize::Fill).show(ui);
        }
        Row::new().fill_width().align(RowAlign::Center).show(ui, |ui, _| {
            Text::new(entry.label().to_owned()).show(ui);
        });
    });
}

/// The user brushes, saved smart materials and saved smart masks under the tiles, inside the grid's scroll
fn sections(app: &mut TextureCraftApp, ui: &mut Ui, input: &GridInput<'_>) {
    if input.show_user_brushes {
        crate::shelf_library::my_brushes(app, ui, input.matcher);
    }
    for (shown, masks) in input.saved.into_iter().zip([false, true]) {
        if shown {
            crate::shelf_library::saved(app, ui, input.matcher, masks);
        }
    }
}

/// A digest of every fact the sections read that is not a tile row
fn sections_version(app: &TextureCraftApp, input: &GridInput<'_>) -> u64 {
    let mut hasher = DefaultHasher::new();
    (input.show_user_brushes, input.saved, &input.filter).hash(&mut hasher);
    if input.show_user_brushes {
        for preset in &app.session.brush_presets.list {
            preset.name.hash(&mut hasher);
        }
    }
    if input.saved.contains(&true) {
        app.library.hash(&mut hasher);
    }
    hasher.finish()
}

/// The tiles of the entries in the preset browser, then the sections under them; a click applies the asset, a right-click opens its menu
fn grid(app: &mut TextureCraftApp, ui: &mut Ui, input: &GridInput<'_>) {
    let entries = input.entries;
    let rows: Vec<_> = entries.iter().map(|(entry, rank)| entry.row(*rank)).collect();
    let pictures: Arc<BTreeMap<ShelfKey, AppThumbKey>> = Arc::new(entries.iter().filter_map(|(entry, _)| Some((entry.key(), picture(app, entry)?))).collect());
    let current: Vec<ShelfKey> = entries.iter().filter(|(entry, _)| entry.in_use(app)).map(|(entry, _)| entry.key()).collect();
    let (view, zoom) = crate::shelf_view::state(app.ui.shelf_view);
    let ctx = ui.ctx().clone();

    // PLAN: assumed `Thumbs: Clone` (its stores are `Arc` handles, as.A9); the drag picture and the tile painter are `'static`/`fn` and cannot borrow the app
    let thumbs = app.thumbs.clone();
    let drag_thumbs = thumbs.clone();
    let drag_pictures = pictures.clone();
    let drag_ctx = ctx.clone();
    let inputs = ShelfRows { rows, pictures, thumbs, sections: sections_version(app, input) };
    let version = MemoKey::of(&inputs) as u64;

    let target = RefCell::new(None::<ShelfKey>);
    let ran = RefCell::new(Vec::new());
    let events = {
        // The row menu, the tip and the sections each read or edit the app, one at a time
        let cell = RefCell::new(&mut *app);
        let source = PresetSource::new(
            inputs,
            PresetFns::new(|inputs: &ShelfRows, _| inputs.rows.clone()).can_rename(|_, _| false).can_delete(|_, _| false).can_move(|_, _| false).thumb(
                |inputs, cx, rect, info| {
                    if let Some(key) = inputs.pictures.get(info.key) {
                        inputs.thumbs.paint(cx, rect, key);
                    }
                },
            ),
        );
        let mut state = PresetState::new();
        state.view = view;
        state.zoom = zoom;
        PresetBrowser::new(tr("Asset library"), Bind::given(state), &source)
            .toolbar(false)
            .search(false)
            .select(SelectMode::Single)
            .selection(Bind::kept())
            .thumb_range(TileZoom::Ladder)
            .list_style(PresetListStyle::Zoom)
            .caption_place(CaptionPlace::Below)
            .current(current)
            .drags(true)
            .drag_payload(|drag: &ListDrag<ShelfKey>| {
                let entry = drag.grabbed.dragged()?;
                Some(ShelfDrag { asset: entry.asset()?, label: entry.label().to_owned() })
            })
            .drag_picture(move |drag: &ListDrag<ShelfKey>| {
                let key = drag_pictures.get(&drag.grabbed)?;
                drag_thumbs.texture(&drag_ctx, key, DRAG_PICTURE_SIDE, Priority::VISIBLE)
            })
            .tip(|ui, key| {
                let guard = cell.borrow();
                tip(ui, &guard, entries, key);
            })
            .host_version(version)
            .row_menu(PresetRowMenu::Host)
            .row_body(|ui, key| {
                target.replace(Some(key.clone()));
                let guard = cell.borrow();
                crate::shelf_menu::body(&guard, ui, key, &ran);
            })
            .after(|ui| {
                let mut guard = cell.borrow_mut();
                sections(&mut guard, ui, input);
            })
            .empty(tr("No assets match"))
            .show(ui)
            .events
    };

    let actions = ran.into_inner();
    if let (Some(key), false) = (target.into_inner(), actions.is_empty()) {
        crate::shelf_menu::apply(app, &ui.ctx().clone(), &key, actions);
    }
    for event in events {
        if let PresetEvent::Select { key, .. } = event
            && let Some((entry, _)) = entries.iter().find(|(entry, _)| entry.key() == key)
        {
            entry.activate(app);
        }
    }
}
