//! The layers under the pointer while the assigned selection key is held over the 3D view: a label names the top one live, and a click lists every layer there to pick from

use craft::behavior::{Selection, SelectionChange, keyed};
use craft::layers::ui::thumbs::{LayerThumb, ThumbContents};
use craft::ui::contract::overlay::{Dismiss, Outside};
use craft::ui::contract::{Bind, CollectionEvent, LeadOnOpen, LeadSource, SelectMode, ShowCollection as _, ShowContainer as _};
use craft::ui::list::{List, ListRow, ThumbSize};
use craft::ui::popover::Popover;
use egui::{Color32, Pos2, Ui};
use serde_json::json;
use texturecraft_engine::core::{Channel, LayerId};
use texturecraft_engine::geom::OrbitCamera;
use texturecraft_engine::geom::glam::Vec2;

use crate::TextureCraftApp;
use crate::i18n::{tr, trf};
use crate::state::Mode;

/// The list of layers laying something down where the selection click landed
#[derive(Debug, PartialEq)]
pub struct LayerPickList {
    /// Where the click landed on screen, and in viewport pixels for `layer.pickAt`
    at: Pos2,
    point: Vec2,
    /// The viewport size and camera `point` was taken in: a change to either closes the list
    viewport_and_camera: (Vec2, OrbitCamera),
    /// The layers there, top first, each with the channels it changes there
    rows: Vec<(LayerId, Vec<Channel>)>,
    /// The document revision the rows were read at: any change, or another project, closes the list
    revision: u64,
    /// Whether the popover is open; its close rules (Escape, a press outside, focus leaving) write `false`
    open: bool,
}

/// The layer pick key's click at `at` (`point` in viewport pixels): one layer there is selected straight away, several open the list
pub(crate) fn click(app: &mut TextureCraftApp, at: Pos2, point: Vec2) {
    let viewport = app.session.viewport;
    match app.session.layers_under(point, viewport) {
        Ok((_, rows)) if rows.len() > 1 => {
            app.layer_pick_list =
                Some(LayerPickList { at, point, viewport_and_camera: (viewport, app.session.camera), rows, revision: app.session.revision, open: true });
        }
        _ => {
            app.run("layer.pickAt", json!({"x": point.x, "y": point.y, "viewport": [viewport.x, viewport.y]}));
        }
    }
}

/// What the label at the pointer says over viewport pixel `point`: the top layer there and how many more, None off the mesh.
/// Computed in each pass the label is wanted, so it never outlives the document or view it was read from.
pub(crate) fn hover_label(app: &TextureCraftApp, point: Vec2) -> Option<String> {
    let session = &app.session;
    let (ts, texel) = session.texel_under(point, session.viewport)?;
    let layers = session.layers_at_texel(ts, texel);
    let name = |id: &LayerId| session.doc.project.layers.get(id).map(|layer| layer.name.clone()).unwrap_or_default();
    Some(match layers.as_slice() {
        [] => tr("No layer here").to_owned(),
        [(top, _)] => name(top),
        [(top, _), more @ ..] => trf("{name}  +{n} more", &[("name", &name(top)), ("n", &more.len())]),
    })
}

/// Shows the open list at the click; a row picks its layer, Escape, a press outside, focus leaving, a document change or a view change closes it.
pub(crate) fn show(app: &mut TextureCraftApp, ui: &mut Ui) {
    let Some(list) = app.layer_pick_list.as_ref() else { return };
    let stale =
        app.ui.mode != Mode::Painting || list.revision != app.session.revision || list.viewport_and_camera != (app.session.viewport, app.session.camera);
    if stale {
        app.layer_pick_list = None;
        return;
    }

    let Some(mut list) = app.layer_pick_list.take() else { return };
    let selected = app.session.selected_layer().filter(|layer| list.rows.iter().any(|(row, _)| row == layer));
    let LayerPickList { at, point, open, rows, .. } = &mut list;
    let shown: &TextureCraftApp = app;
    let rows: &[(LayerId, Vec<Channel>)] = rows;
    let dismiss = Dismiss::new().outside(Outside::Absorb).focus_left(true);
    let picked = Popover::new(tr("Layers here").to_owned(), Bind::bound(open))
        .at_point(*at)
        .dismiss(dismiss)
        .show(ui, |ui, _| pick_rows(shown, ui, rows, selected))
        .inner
        .flatten();

    if let Some(layer) = picked {
        let viewport = app.session.viewport;
        app.run("layer.pickAt", json!({"x": point.x, "y": point.y, "viewport": [viewport.x, viewport.y], "layer": layer.0}));
    } else if list.open {
        app.layer_pick_list = Some(list);
    }
}

/// The list's rows: one per layer with its thumbnail, name and channels line. Returns the layer a pick chose in this pass.
fn pick_rows(app: &TextureCraftApp, ui: &mut Ui, rows: &[(LayerId, Vec<Channel>)], selected: Option<LayerId>) -> Option<LayerId> {
    let selection = selected.map_or_else(Selection::default, Selection::single);
    // The arrows only move the lead, which starts on the top row: a pick is a click, or Enter or Space on the focused row
    let out = List::<LayerId>::new(tr("Layers under the pointer").to_owned())
        .select(SelectMode::Single)
        .lead_on_open(LeadOnOpen::First)
        .arrows_select(false)
        .primary_picks(true)
        .natural_height(true)
        .selection(Bind::given(selection))
        .show_items(ui, &keyed(rows, |(layer, _)| *layer), &mut |key, icx| {
            let layer = *key;
            let channels = rows.iter().find(|(row, _)| *row == layer).map_or(&[][..], |(_, channels)| channels.as_slice());
            ListRow::new(layer_name(app, layer)).state(icx.row.clone()).detail(channels_line(channels)).thumb(ThumbSize::Medium, move |cx, rect| {
                let key = LayerThumb::pixels(crate::layers_panel::LayerKey(layer), ThumbContents::EntireDocument);
                if let Some(texture) = crate::layers_panel::thumbs::picture(app, cx.painter.ctx(), key, rect.width()) {
                    cx.painter.image(texture.id, rect, texture.uv(), Color32::WHITE);
                }
            })
        });

    // A click on the row that is already selected reports `Picked` with no selection change, so it picks too
    out.events.iter().find_map(|event| match event {
        CollectionEvent::Selection { change: SelectionChange::Set(keys), by: LeadSource::Pointer, .. } => keys.last().copied(),
        CollectionEvent::Selection { change: SelectionChange::Toggle(key), by: LeadSource::Pointer, .. } => Some(*key),
        CollectionEvent::Picked { key, .. } | CollectionEvent::Activate(key) => Some(*key),
        _ => None,
    })
}

fn layer_name(app: &TextureCraftApp, layer: LayerId) -> String {
    app.session.doc.project.layers.get(&layer).map(|layer| layer.name.clone()).unwrap_or_default()
}

/// The channels a layer changes at the spot, by their names
fn channels_line(channels: &[Channel]) -> String {
    channels.iter().map(|channel| tr(channel.label())).collect::<Vec<_>>().join(", ")
}
