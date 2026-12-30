//! How the shelf shows its assets: small, medium or large tiles, or a list (the menu at the type row's end)

use craft::behavior::IconId;
use craft::ui::buttons::IconButton;
use craft::ui::contract::{Entry, PopupKind, Props as _, Show as _, Trigger};
use craft::ui::menu::Menu;
use craft::ui::patterns::presets::PresetView;
use egui::Ui;
use serde::{Deserialize, Serialize};

use crate::TextureCraftApp;
use crate::i18n::{n_, tr};

/// The grid's zoom for each tile size, as rungs of `TileZoom::LADDER`: the rungs whose tile pictures come nearest 44, 60 and 82 points
/// beside the default card picture of 60 points
const SMALL_ZOOM: f64 = 0.8;
const MEDIUM_ZOOM: f64 = 1.0;
const LARGE_ZOOM: f64 = 1.25;

/// The shelf's tile size, or the list
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShelfView {
    Small,
    /// A 68 x 78 grid step, as in the reference
    #[default]
    Medium,
    Large,
    List,
}

/// The views in the menu's order: catalog icon (nine cells for the smallest tiles, four, one, then rows) and English name
const VIEWS: [(ShelfView, &str, &str); 4] = [
    (ShelfView::Small, "grid", n_("Small")),
    (ShelfView::Medium, "grid_small", n_("Medium")),
    (ShelfView::Large, "square", n_("Large")),
    (ShelfView::List, "list", n_("List")),
];

/// The preset browser's view and zoom for `view`
pub(crate) fn state(view: ShelfView) -> (PresetView, f64) {
    match view {
        ShelfView::Small => (PresetView::Grid, SMALL_ZOOM),
        ShelfView::Medium => (PresetView::Grid, MEDIUM_ZOOM),
        ShelfView::Large => (PresetView::Grid, LARGE_ZOOM),
        ShelfView::List => (PresetView::List, MEDIUM_ZOOM),
    }
}

/// The view menu button: its icon is the current view's, and its menu checks the current view
pub(crate) fn menu(app: &mut TextureCraftApp, ui: &mut Ui) {
    let current = app.ui.shelf_view;
    let icon = VIEWS.iter().find(|(view, _, _)| *view == current).map_or("grid_small", |(_, icon, _)| icon);
    let button = IconButton::new(IconId::new(icon)).label(tr("Thumbnail size")).tooltip(tr("Thumbnail size")).popup(PopupKind::Menu).show(ui);
    let entries: Vec<Entry<ShelfView>> = VIEWS.iter().map(|(view, _, label)| Entry::new(*view, tr(label)).checked(*view == current)).collect();
    let pick = Menu::new(tr("Thumbnail size")).values().opened_by(&button.response, Trigger::Press).pick(ui, &entries);
    if let Some(view) = pick.picked {
        app.ui.shelf_view = view;
    }
}
