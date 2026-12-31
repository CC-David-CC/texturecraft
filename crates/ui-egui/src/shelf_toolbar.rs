//! The shelf's footer: the side pane toggles at the start; import, new panel, reset query and refresh at the end

use craft::behavior::cursor::IconId;
use craft::ui::contract::PopupKind;
use craft::ui::sections::{FooterAction, FooterBar};
use egui::Ui;

use crate::TextureCraftApp;
use crate::i18n::tr;
use crate::shelf_query::ShelfQuery;

// PLAN: assumed `FooterOutput::responses: Vec<Response>` in action order and `PopupKind` exported from `craft::ui::contract`. The Refresh flag is kept in egui's memory under the footer ui's id because this function receives no `cx`.

/// The footer actions, in order: Saved searches and Filter by path sit at the start, the rest at the end
const REFRESH: usize = 5;

/// The footer bar of an Assets panel
pub(crate) fn footer(app: &mut TextureCraftApp, ui: &mut Ui, query: &mut ShelfQuery) {
    let ctx = ui.ctx().clone();
    let open_id = ui.make_persistent_id("shelf_refresh_open");
    let mut open = ui.data(|data| data.get_temp::<bool>(open_id)).unwrap_or(false);
    let panes = &app.ui.shelf_panes;
    let actions = [
        FooterAction::new(IconId::new("bookmark"), tr("Saved searches")).pressed(panes.saved_searches),
        FooterAction::new(IconId::new("network"), tr("Filter by path")).pressed(panes.filter_by_path),
        FooterAction::new(IconId::new("plus"), tr("Import resources...")),
        FooterAction::new(IconId::new("folder"), tr("New Assets panel")),
        FooterAction::new(IconId::new("x_circle"), tr("Reset query")),
        FooterAction::new(IconId::new("refresh"), tr("Refresh")).popup(PopupKind::Dialog).expanded(open),
    ];
    let out = FooterBar::actions(actions).at_start(2).show_footer(ui);
    let responses = &out.responses;

    if responses[0].clicked() {
        app.ui.shelf_panes.saved_searches = !app.ui.shelf_panes.saved_searches;
    }
    if responses[1].clicked() {
        app.ui.shelf_panes.filter_by_path = !app.ui.shelf_panes.filter_by_path;
    }
    if responses[2].clicked() {
        crate::menus::invoke(app, &ctx, "resource.import");
    }
    if responses[3].clicked() {
        app.ui.dock.focus(crate::docking::Panel::AssetsSecond);
    }
    if responses[4].clicked() {
        *query = ShelfQuery::default();
    }
    if responses[REFRESH].clicked() {
        open = !open;
    }
    crate::shelf_updates::popover(app, ui, &responses[REFRESH], &mut open);
    ui.data_mut(|data| data.insert_temp(open_id, open));
}
