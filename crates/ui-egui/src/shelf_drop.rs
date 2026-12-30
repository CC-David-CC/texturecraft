//! What the shelf's assets do when dropped: which places take which asset, the 3D view's set under a drag, and what a drop starts

use egui::{LayerId as UiLayer, Pos2, Rect, Ui};
use serde_json::{Value, json};
use texturecraft_engine::core::LayerId;
use texturecraft_engine::geom::glam::Vec2;

use craft::behavior::DropOperation;
use craft::layers::ui::panel::LayerPosition;
use craft::ui::runtime::drag::{self, DropMark, DropTarget, DropZone};

use crate::TextureCraftApp;
use crate::decal_drop::DecalDrop;
use crate::shelf::{Asset, ShelfDrag};
use crate::state::Mode;

/// Where a shelf asset can be dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AssetZone {
    /// The brush's alpha slot: alphas.
    Brush,
    /// Every image slot: textures, in any mode.
    ImageSlot,
    /// The 2D view: alphas and materials.
    View2d,
    /// The 3D view: alphas, materials (on the texture set they drop on) and textures (decals on that set).
    View3d,
}

/// A shelf asset released over a view: what it is, the texture set under the release point (3D view, for what goes onto a set) and the point.
pub(crate) struct ShelfDrop {
    pub(crate) asset: Asset,
    pub(crate) set: Option<usize>,
    pub(crate) at: Pos2,
}

/// Whether `zone` takes `asset`.
pub(crate) fn takes(zone: AssetZone, asset: &Asset) -> bool {
    if zone == AssetZone::ImageSlot {
        return matches!(asset, Asset::Texture(_));
    }

    match asset {
        Asset::Alpha(_) => true,
        Asset::Material(_) | Asset::Library(_) => zone != AssetZone::Brush,
        Asset::Texture(_) => zone == AssetZone::View3d,
        Asset::SmartMask(_) | Asset::SavedMask(_) | Asset::Filter(_) => false,
    }
}

/// The accept rule of an image slot or brush slot as a `DropAction` test.
pub(crate) fn slot_takes(zone: AssetZone) -> impl Fn(&ShelfDrag) -> bool {
    move |drag| takes(zone, &drag.asset)
}

/// The texture set of the surface at `point` in the 3D view whose rect is `rect`.
fn set_at(app: &TextureCraftApp, rect: Rect, point: Pos2) -> Option<usize> {
    let local = point - rect.min;
    app.session.texture_set_at(Vec2::new(local.x, local.y), app.session.viewport)
}

/// A view as the framework's drop target of shelf drags.
struct ViewTarget<'a> {
    app: &'a TextureCraftApp,
    rect: Rect,
    zone: AssetZone,
}

impl DropTarget<ShelfDrag> for ViewTarget<'_> {
    type Drop = ShelfDrop;

    fn accept(&self, payload: &ShelfDrag, at: Pos2, _: DropOperation) -> Option<ShelfDrop> {
        if self.app.ui.mode != Mode::Painting || !takes(self.zone, &payload.asset) {
            return None;
        }

        // The background of the 3D view takes nothing
        let set = if self.zone == AssetZone::View3d && payload.asset.goes_onto_set() { Some(set_at(self.app, self.rect, at)?) } else { None };
        Some(ShelfDrop { asset: payload.asset.clone(), set, at })
    }

    fn mark(&self, _: &ShelfDrop) -> DropMark {
        DropMark::Into(self.rect)
    }
}

/// The shelf drop released over the view `rect` on `layer`, once, on the release.
pub(crate) fn view_target(app: &TextureCraftApp, ui: &mut Ui, layer: UiLayer, rect: Rect, zone: AssetZone) -> Option<ShelfDrop> {
    let target = ViewTarget { app, rect, zone };
    drag::zone_target::<ShelfDrag, _>(ui, ui.scope_id(), DropZone::new(layer, rect), &target)
}

/// What a drop on `view` does: a texture on a set opens the decal drop, a material goes to the set under the point, the rest applies as a click.
pub(crate) fn drop(app: &mut TextureCraftApp, drop: ShelfDrop, view: AssetZone) {
    match (&drop.asset, drop.set) {
        (Asset::Texture(name), Some(texture_set)) if view == AssetZone::View3d => {
            let rect = app.viewport_rect;
            app.decal_drop = Some(DecalDrop {
                image: name.clone(),
                texture_set,
                view_position: drop.at - rect.min,
                view_size: rect.size(),
                camera: app.session.camera,
                screen_position: drop.at,
            });
        }
        (asset, Some(set)) => onto_set(app, set, asset),
        (asset, None) => crate::shelf::apply_dropped(app, asset),
    }
}

/// Selects texture set `set`, then applies `asset` on it as a drop does.
pub(crate) fn onto_set(app: &mut TextureCraftApp, set: usize, asset: &Asset) {
    if app.run("textureSet.select", json!({"ts": set})).is_some() {
        crate::shelf::apply_dropped(app, asset);
    }
}

/// The texture set under a shelf drag over the 3D view `rect`, for the view to outline.
pub(crate) fn set_under_drag(app: &TextureCraftApp, ui: &Ui, rect: Rect) -> Option<usize> {
    if app.ui.mode != Mode::Painting {
        return None;
    }

    // The session's pointer, which stays right when the drag began in another window
    let (payload, pointer) = drag::dragging::<ShelfDrag>(ui.ctx())?;
    if !payload.asset.goes_onto_set() || !rect.contains(pointer) {
        return None;
    }

    set_at(app, rect, pointer)
}

/// The commands a shelf asset dropped `position` of the row of `layer` runs, in order: a material goes inside a folder
/// dropped on its middle, above the row on its top edge, else directly below the row; a smart mask replaces the row's
/// mask; a filter selects the layer and adds itself to its content. Nothing for an alpha or a texture.
pub(crate) fn onto_layer(asset: &Asset, layer: LayerId, position: LayerPosition) -> Vec<(&'static str, Value)> {
    let place = |mut params: Value| {
        match position {
            LayerPosition::Before => params["above"] = json!(layer.0),
            LayerPosition::Into => {
                params["above"] = json!(layer.0);
                params["inside"] = json!(true);
            }
            // `After`, and any place the panel adds later: directly below the row
            _ => params["below"] = json!(layer.0),
        }
        params
    };

    match asset {
        Asset::Material(material) => vec![("material.apply", place(json!({"material": material})))],
        Asset::Library(path) => vec![("material.load", place(json!({"path": path})))],
        Asset::SmartMask(name) => vec![("mask.smart.apply", json!({"name": name, "layer": layer.0}))],
        Asset::SavedMask(path) => vec![("mask.smart.apply", json!({"path": path, "layer": layer.0}))],
        Asset::Filter(filter) => {
            vec![("layer.select", json!({"layer": layer.0})), ("effect.add.filter", json!({"layer": layer.0, "filter": filter, "target": "content"}))]
        }
        Asset::Alpha(_) | Asset::Texture(_) => Vec::new(),
    }
}
