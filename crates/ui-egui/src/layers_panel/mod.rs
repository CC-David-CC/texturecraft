//! The Layers panel: the layer toolbar over the framework `LayersPanel`, which shows the active
//! texture set's layers with TextureCraft's options, pictures, row menus and blend cells. What the
//! user does comes back as events, applied after the panel in the same pass through engine
//! commands.

mod blend;
mod events;
pub(crate) mod menus;
pub(crate) mod thumbs;
mod tree;

use std::cell::RefCell;

use craft::layers::ui::blend_pair::BlendPairOutput;
use craft::layers::ui::panel::{EyeAlt, Groups, LayersFooter, LayersPanel, RenameOn, TrailingFit};
use craft::layers::ui::rows::LayerPropertyEdit;
use craft::layers::ui::tree::{LayerRowKey, SubRowGroup};
use craft::ui::contract::{ShowContainer as _, Tracked};
use craft::ui::layout_components::Stack;
use craft::ui::runtime::env::with_env;
use egui::Ui;
use texturecraft_engine::thumbs::ThumbSnapshots;
use texturecraft_engine::{Session, StackTarget};

use crate::TextureCraftApp;
use crate::shelf::ShelfDrag;

pub(crate) use tree::{LayerKey, LayersModel, TAG_LABELS};

/// The Layers panel's view state between passes.
#[derive(Default)]
pub(crate) struct LayersView {
    /// The model the panel reads, written only when the session's copy differs, so its revision
    /// moves only with a real change.
    model: Tracked<LayersModel>,
    /// A layer whose row scrolls into view (its folders open), passed until the panel takes it.
    reveal: Option<LayerKey>,
    /// A row whose name editor opens (the effect row menu's Rename effect), passed until the panel takes it.
    pub(crate) rename: Option<LayerRowKey<LayerKey>>,
    /// The effect `rename` stood for when it was set, so the editor opens on that effect even if
    /// the stack changed before the panel took the request.
    rename_target: Option<(LayerKey, SubRowGroup, u64)>,
    /// The selected layer the panel last revealed.
    shown_selection: Option<LayerKey>,
    /// The project and the open effect stack the panel last showed: a stack that closes or changes
    /// in the same project ends an open effect rename with its typed name.
    shown_stack: Option<(u64, Option<(u64, bool)>)>,
    /// The panel's `commit_rename` request, passed until the panel takes it.
    commit_rename: bool,
    /// The snapshot the layer pictures render from, refreshed once per frame by `thumbs::begin_frame`.
    snapshots: ThumbSnapshots,
    /// Whether the panel's last pass had the pointer over it with no widget holding the keyboard, so a Select All that
    /// pass fired selects every layer; `menus::run_fired` takes it once per frame.
    pub(crate) takes_select_all: bool,
}

impl LayersView {
    /// Resolves a new sub-row rename request to its effect, and forgets the target once there is no request.
    fn sync_rename(&mut self) {
        match &self.rename {
            None => self.rename_target = None,
            Some(row) if self.rename_target.is_none() => self.rename_target = self.model.effect_target(row),
            Some(_) => {}
        }
    }

    /// The row the name editor opens on: a layer's, or the effect's row as the stack is now.
    fn rename_row(&self) -> Option<LayerRowKey<LayerKey>> {
        match (&self.rename, self.rename_target) {
            (Some(row @ LayerRowKey::Layer(_)), _) => Some(row.clone()),
            (Some(_), Some((layer, group, effect))) => self.model.effect_row(&layer, group, effect),
            _ => None,
        }
    }
}

/// The Layers panel body: the toolbar over the layer rows, greyed and empty with no project.
pub(crate) fn show(app: &mut TextureCraftApp, ui: &mut Ui) {
    // Ctrl+A (Cmd+A) is hover-scoped: over the panel it selects every layer, over other panels it is left alone, and a
    // focused text or number field keeps it
    app.layers_view.takes_select_all = app.session.project_open && ui.rect_contains_pointer(ui.max_rect()) && !crate::framework::widget_has_keyboard(ui.ctx());

    if !app.session.project_open {
        // The empty state has no layers: the toolbar stays, greyed
        with_env(ui, |set| set.enabled = Some(false), |ui| crate::layer_toolbar::show(app, ui));
        return;
    }

    // A new or reopened project starts with its effect stacks closed, though its layer ids may match the last one's.
    // Replacing the project also replaces the panel's view, so a view that has shown no stack yet starts closed too.
    if app.layers_view.shown_stack.is_none_or(|(project, _)| project != app.session.project_id) {
        app.ui.layer_stack = None;
    }
    app.ui.layer_stack = tree::follow_selection(&app.session, app.ui.layer_stack);
    // Closing or switching the effect stack hides the row being renamed: the typed name is kept, as
    // a click elsewhere keeps it (L-152a). A new or reopened project drops it with its rows.
    let shown = (app.session.project_id, app.ui.layer_stack);
    if app.layers_view.shown_stack.is_some_and(|(project, stack)| project == shown.0 && stack != shown.1) {
        app.layers_view.commit_rename = true;
    }
    app.layers_view.shown_stack = Some(shown);
    let model = LayersModel::of(&app.session, app.ui.layer_stack, app.ui.layer_channel);
    if *app.layers_view.model != model {
        *app.layers_view.model = model;
    }

    app.layers_view.sync_rename();
    let ctx = ui.ctx().clone();

    // A newly selected layer scrolls into view once; a second pass of the frame finds it shown
    let selected = app.session.selected_layer().map(LayerKey);
    if selected != app.layers_view.shown_selection {
        app.layers_view.shown_selection = selected;
        app.layers_view.reveal = selected;
    }

    // The toolbar edits the app and the rows read it: each region borrows it in turn
    let app = RefCell::new(app);
    let mut shown = Stack::new()
        .fill()
        .header(|ui, _| {
            if let Ok(mut app) = app.try_borrow_mut() {
                crate::layer_toolbar::show(&mut app, ui);
            }
        })
        .show(ui, |ui, _| {
            let Ok(app) = app.try_borrow() else { return None };
            let app: &TextureCraftApp = &app;
            let view = &app.layers_view;
            let model: &LayersModel = &view.model;
            let pictures = thumbs::LayerPictures::new(app);
            let edits: RefCell<Vec<(LayerRowKey<LayerKey>, LayerPropertyEdit)>> = RefCell::new(Vec::new());
            let modes = blend::modes();
            let mut panel = LayersPanel::new(&view.model)
                .blend_rows(false)
                .filter_bar(false)
                .deletable(false)
                .footer(LayersFooter::Off)
                .eye_alt(EyeAlt::Host)
                // A double click anywhere on a row's name renames it; TextureCraft rows have no activation there
                .rename_on(RenameOn::Column)
                .label_colors(&TAG_LABELS)
                .trailing_fit(TrailingFit::DropsFirst)
                .document(app.session.project_id)
                .thumbnails(&app.layer_thumbs, &pictures)
                .takes_drop::<ShelfDrag>(move |drag, layer, position| events::accepts_shelf(model, drag, layer, position))
                .row_menu(move |target| menus::rows(app, target))
                .trailing(blend::cell(app, &modes), |row, out: BlendPairOutput| {
                    edits.borrow_mut().extend(out.events.into_iter().map(|edit| (row.clone(), edit)));
                });
            if let Some(layer) = view.reveal {
                panel = panel.reveal(layer, Groups::Open);
            }
            if view.commit_rename {
                panel = panel.commit_rename();
            }
            if let Some(row) = view.rename_row() {
                panel = panel.start_rename(row);
            }
            let out = panel.show(ui);
            Some((out, edits.into_inner()))
        });

    // Only the pass's real run reports, so a measuring run applies nothing
    let Some((out, edits)) = shown.settle(|_, inner| inner.take()).flatten() else { return };
    let app = app.into_inner();
    if out.requests_taken {
        app.layers_view.reveal = None;
        app.layers_view.rename = None;
        app.layers_view.rename_target = None;
        app.layers_view.commit_rename = false;
    }
    // The blend pairs' edits were collected while the rows borrowed the app
    blend::apply(app, &ctx, edits);
    events::apply(app, &ctx, out.events, out.menu_anchor);
}

/// Whether the selection targets the layer content (the content or one of its effects) rather
/// than the mask.
pub(crate) fn targets_content(app: &TextureCraftApp) -> bool {
    content_target(&app.session)
}

/// [`targets_content`] of a session.
fn content_target(session: &Session) -> bool {
    let p = &session.doc.project;
    match session.target {
        StackTarget::Content => true,
        StackTarget::Mask => false,
        StackTarget::Effect(e) => p.effect(e).and_then(|(owner, _)| p.layers.get(&owner)).is_some_and(|l| l.content_effects.iter().any(|x| x.id == e)),
    }
}
