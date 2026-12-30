//! The shelf's side panes left of the grid, toggled from the footer: saved searches and the folder tree

use craft::behavior::cursor::IconId;
use craft::behavior::dock::SplitSize;
use craft::behavior::flow::Axis;
use craft::behavior::{Selection, SelectionChange, keyed};
use craft::ui::buttons::IconButton;
use craft::ui::contract::CollectionEvent;
use craft::ui::contract::{Bind, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _, SizeLimits};
use craft::ui::docking::SplitArea;
use craft::ui::docking::SplitFramesCx as _;
use craft::ui::docking::tree::FrameRules;
use craft::ui::layout_components::Stack;
use craft::ui::list::{List, ListRow};
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::sections::{HeaderStrength, Section};
use egui::{Ui, vec2};
use serde::{Deserialize, Serialize};

use crate::TextureCraftApp;
use crate::i18n::{n_, tr};
use crate::project_form::NOT_AVAILABLE;
use crate::saved_search::SavedSearch;
use crate::shelf::TABS;
use crate::shelf_query::ShelfQuery;

// PLAN: assumed module paths `craft::ui::{buttons, list, menu, sections, docking}` and that `CollectionResponse` reports the row whose context menu is open as `menu: Option<K>`; assumed `SizeLimits` and `Selection`/`SelectMode`/`CollectionEvent` are exported from `craft::ui::contract`.

/// The least width of the panes' column
const COLUMN_MIN_WIDTH_POINTS: f32 = 110.0;
/// The grid keeps at least this much width when the divider is dragged right
const GRID_MIN_WIDTH_POINTS: f32 = 80.0;
/// The least height of one pane of the column
const PANE_MIN_HEIGHT_POINTS: f32 = 40.0;
/// The built-in saved search after "All" that shows only the favorite assets
const FAVORITES: &str = n_("Favorites");
/// The reference's other built-in saved searches, shown greyed until they work
const UNAVAILABLE_SEARCHES: [&str; 2] = [n_("3D Assets"), n_("Flattened layers")];
/// The reference's font libraries after the asset libraries, shown greyed until they work
const FONT_LIBRARIES: [&str; 2] = [n_("System fonts"), n_("User fonts")];

/// Which side panes are open
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShelfPanes {
    pub saved_searches: bool,
    pub filter_by_path: bool,
    /// Filter by path lists only the folders with assets matching the search and tab
    pub hide_non_applicable: bool,
}

/// The two bodies of the panes-and-grid split
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Side {
    Column,
    Grid,
}

/// The two bodies of the column's split
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Pane {
    Saved,
    Path,
}

/// The panes beside the grid. `folders` are the folder paths the tree lists (the caller passes the applicable ones while non-applicable folders are hidden).
/// `grid` runs in every run of its pane's body (the measuring run and the real one), as the pane column does
pub(crate) fn show(
    app: &mut TextureCraftApp,
    ui: &mut Ui,
    query: &mut ShelfQuery,
    folders: &[Vec<String>],
    mut grid: impl FnMut(&mut TextureCraftApp, &mut Ui, &mut ShelfQuery),
) {
    let (saved, path) = (app.ui.shelf_panes.saved_searches, app.ui.shelf_panes.filter_by_path);
    if !saved && !path {
        grid(app, ui, query);
        return;
    }

    let limits = |side: &Side| match side {
        Side::Column => SizeLimits::at_least(vec2(COLUMN_MIN_WIDTH_POINTS, 0.0)),
        Side::Grid => SizeLimits::at_least(vec2(GRID_MIN_WIDTH_POINTS, 0.0)),
    };
    let rules = FrameRules::new(&limits);
    let size = SplitSize::Ratio(app.ui.shelf_panes_share);
    // The rules read nothing that changes: their revision is fixed.
    let area = SplitArea::pair(tr("Assets panes"), Axis::X, (Side::Column, Side::Grid), size, rules, 0)
        .divider_label(tr("Resize Assets filter panes and grid"))
        .show(ui, |ui, body| {
            for (side, rect) in body.group_frames::<Side>() {
                // Each pane fills its frame, so the grid's browser, which fills its room, has the frame's height
                Stack::new().fill().show_at(ui, rect, |ui, _| match side {
                    Side::Column => column(app, ui, query, folders),
                    Side::Grid => grid(app, ui, query),
                });
            }
        });
    for event in area.output.pair_size() {
        if let Some(SplitSize::Ratio(share)) = event.value() {
            app.ui.shelf_panes_share = *share;
        }
    }
}

/// The open panes: one alone, or both with a divider between them
fn column(app: &mut TextureCraftApp, ui: &mut Ui, query: &mut ShelfQuery, folders: &[Vec<String>]) {
    let (saved, path) = (app.ui.shelf_panes.saved_searches, app.ui.shelf_panes.filter_by_path);
    if !(saved && path) {
        if saved {
            saved_searches(app, ui, query);
        } else {
            filter_by_path(app, ui, query, folders);
        }
        return;
    }

    let limits = |_: &Pane| SizeLimits::at_least(vec2(0.0, PANE_MIN_HEIGHT_POINTS));
    let rules = FrameRules::new(&limits);
    let size = SplitSize::Ratio(app.ui.shelf_panes_split);
    let area = SplitArea::pair(tr("Assets filter panes"), Axis::Y, (Pane::Saved, Pane::Path), size, rules, 0)
        .divider_label(tr("Resize Assets filter panes"))
        .show(ui, |ui, body| {
            for (pane, rect) in body.group_frames::<Pane>() {
                Stack::new().fill().show_at(ui, rect, |ui, _| match pane {
                    Pane::Saved => saved_searches(app, ui, query),
                    Pane::Path => filter_by_path(app, ui, query, folders),
                });
            }
        });
    for event in area.output.pair_size() {
        if let Some(SplitSize::Ratio(share)) = event.value() {
            app.ui.shelf_panes_split = *share;
        }
    }
}

/// A row of the Filter by path list
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum PathKey {
    All,
    Folder(Vec<String>),
    Font(usize),
}

/// The folders below `prefix`, each with its depth, parents before their folders
fn tree(paths: &[Vec<String>], prefix: &[String], rows: &mut Vec<(Vec<String>, usize)>) {
    for child in crate::shelf_folders::children(paths, prefix) {
        let path: Vec<String> = prefix.iter().cloned().chain([child]).collect();
        rows.push((path.clone(), prefix.len()));
        tree(paths, &path, rows);
    }
}

/// "All libraries", then each library's folders as a tree; a pick shows that folder
fn filter_by_path(app: &mut TextureCraftApp, ui: &mut Ui, query: &mut ShelfQuery, folders: &[Vec<String>]) {
    let hiding = app.ui.shelf_panes.hide_non_applicable;
    let mut toggle = false;
    let mut picked: Option<Vec<String>> = None;
    // PLAN: the rows are one indented list; the framework tree's open state is not kept per folder here.
    Section::fixed(tr("Filter by path"))
        .strength(HeaderStrength::Overline)
        .controls(|ui, _| {
            toggle = IconButton::new(IconId::new("eye_off")).label(tr("Hide non-applicable folders")).selected(hiding).show(ui).clicked();
        })
        .show(ui, |ui, _| {
            let mut folder_rows = Vec::new();
            tree(folders, &[], &mut folder_rows);
            let mut order = vec![PathKey::All];
            order.extend(folder_rows.iter().map(|(path, _)| PathKey::Folder(path.clone())));
            if !hiding {
                order.extend((0..FONT_LIBRARIES.len()).map(PathKey::Font));
            }
            let current = if query.path.is_empty() { PathKey::All } else { PathKey::Folder(query.path.clone()) };
            let selection = Selection::new(vec![current.clone()], Some(current.clone()), Some(current));
            let depth_of = |path: &Vec<String>| folder_rows.iter().find(|(shown, _)| shown == path).map_or(0, |(_, depth)| *depth);
            let out = List::new(tr("Library folders")).select(SelectMode::Single).allow_empty(true).selection(Bind::given(selection)).show_items(
                ui,
                &keyed(&order, PathKey::clone),
                &mut |key, item| {
                    let row = match key {
                        PathKey::All => ListRow::new(tr("All libraries")),
                        PathKey::Folder(path) => {
                            let depth = depth_of(path);
                            ListRow::new(crate::shelf_folders::name(depth, &path[path.len() - 1]).to_owned()).depth(depth)
                        }
                        PathKey::Font(index) => ListRow::new(tr(FONT_LIBRARIES[*index])).enabled(false).description(tr(NOT_AVAILABLE)),
                    };
                    row.cells(item.cells()).state(item.row.clone())
                },
            );
            // A click on another row changes the selection; a click on the selected one picks it again
            for event in out.events {
                let key = match event {
                    CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } => keys.last().cloned(),
                    CollectionEvent::Picked { key, .. } | CollectionEvent::Activate(key) => Some(key),
                    _ => None,
                };
                if let Some(key) = key {
                    match key {
                        PathKey::All => picked = Some(Vec::new()),
                        PathKey::Folder(path) => picked = Some(path),
                        PathKey::Font(_) => {}
                    }
                }
            }
        });

    if toggle {
        app.ui.shelf_panes.hide_non_applicable = !hiding;
    }
    if let Some(path) = picked {
        query.path = path;
    }
}

/// A row of the Saved searches list
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum SearchKey {
    All,
    Favorites,
    Unavailable(usize),
    Saved(usize),
}

/// "All", Favorites, the searches that aren't available, then the saved queries; the header's button saves the current one, a context menu deletes one
fn saved_searches(app: &mut TextureCraftApp, ui: &mut Ui, query: &mut ShelfQuery) {
    let mut save = false;
    let mut picked: Option<SearchKey> = None;
    let mut deleted: Option<usize> = None;
    let names: Vec<String> = app.ui.shelf_saved_searches.iter().map(|saved| saved.name.clone()).collect();
    let current = {
        let saved = &app.ui.shelf_saved_searches;
        let every = !query.favorites_only && query.filter.is_empty() && query.path.is_empty() && query.tab == crate::shelf_tabs::NO_TYPE;
        if every {
            Some(SearchKey::All)
        } else if let Some(index) = saved.iter().position(|saved| matches_query(saved, query)) {
            Some(SearchKey::Saved(index))
        } else if query.favorites_only {
            Some(SearchKey::Favorites)
        } else {
            None
        }
    };

    Section::fixed(tr("Saved searches"))
        .strength(HeaderStrength::Overline)
        .controls(|ui, _| {
            save = IconButton::new(IconId::new("save")).label(tr("Save the current search")).show(ui).clicked();
        })
        .show(ui, |ui, _| {
            let mut order = vec![SearchKey::All, SearchKey::Favorites];
            order.extend((0..UNAVAILABLE_SEARCHES.len()).map(SearchKey::Unavailable));
            order.extend((0..names.len()).map(SearchKey::Saved));
            let selection = Selection::new(current.into_iter().collect(), current, current);
            let out = List::new(tr("Saved searches")).select(SelectMode::Single).allow_empty(true).selection(Bind::given(selection)).show_items(
                ui,
                &keyed(&order, |key: &SearchKey| *key),
                &mut |key, item| {
                    let row = match key {
                        SearchKey::All => ListRow::new(tr("All")),
                        SearchKey::Favorites => ListRow::new(tr(FAVORITES)),
                        SearchKey::Unavailable(index) => ListRow::new(tr(UNAVAILABLE_SEARCHES[*index])).enabled(false).description(tr(NOT_AVAILABLE)),
                        SearchKey::Saved(index) => ListRow::new(names[*index].clone()),
                    };
                    row.cells(item.cells()).state(item.row.clone())
                },
            );
            // A click on another row changes the selection; a click on the selected one picks it again
            for event in out.events {
                match event {
                    CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } => picked = keys.last().copied().or(picked),
                    CollectionEvent::Picked { key, .. } | CollectionEvent::Activate(key) => picked = Some(key),
                    _ => {}
                }
            }
            if let Some(SearchKey::Saved(index)) = out.menu.map(|request| request.key) {
                let shown = Menu::context(tr("Saved search"), &out.response).show(ui, |ui, _| MenuItem::new(tr("Delete")).show(ui).ran);
                if shown.inner == Some(true) {
                    deleted = Some(index);
                }
            }
        });

    if save {
        let saved = current_query(query);
        if !app.ui.shelf_saved_searches.contains(&saved) {
            app.ui.shelf_saved_searches.push(saved);
        }
    }
    match picked {
        Some(SearchKey::All) => *query = ShelfQuery::default(),
        Some(SearchKey::Favorites) => *query = ShelfQuery { favorites_only: true, ..ShelfQuery::default() },
        Some(SearchKey::Saved(index)) => {
            if let Some(saved) = app.ui.shelf_saved_searches.get(index) {
                *query = ShelfQuery { filter: saved.filter.clone(), tab: saved.tab, path: saved.path.clone(), favorites_only: saved.favorites_only };
            }
        }
        Some(SearchKey::Unavailable(_)) | None => {}
    }
    if let Some(index) = deleted
        && index < app.ui.shelf_saved_searches.len()
    {
        app.ui.shelf_saved_searches.remove(index);
    }
}

/// Whether `saved` is the whole of `query`
fn matches_query(saved: &SavedSearch, query: &ShelfQuery) -> bool {
    saved.favorites_only == query.favorites_only && saved.filter == query.filter && saved.tab == query.tab && saved.path == query.path
}

/// The shelf's query, named after its search text, else its folder, else Favorites, else its tab
fn current_query(query: &ShelfQuery) -> SavedSearch {
    let name = if !query.filter.is_empty() {
        query.filter.as_str()
    } else if let Some(folder) = query.path.last() {
        crate::shelf_folders::name(query.path.len() - 1, folder)
    } else if query.favorites_only {
        tr(FAVORITES)
    } else {
        TABS.get(query.tab).map_or_else(|| tr("All"), |(_, _, label)| tr(label))
    };

    SavedSearch { name: name.to_owned(), filter: query.filter.clone(), tab: query.tab, path: query.path.clone(), favorites_only: query.favorites_only }
}
