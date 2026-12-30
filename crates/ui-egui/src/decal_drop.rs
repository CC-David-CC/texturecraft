//! A shelf image dropped on the 3D view waits for a menu pick at the drop point: a mask, or a channel of the texture set under it

use craft::ui::contract::overlay::Anchor;
use craft::ui::contract::{Bind, Entry, Trigger};
use craft::ui::menu::Menu;
use egui::{Pos2, Response, Ui, Vec2};
use serde_json::json;
use texturecraft_engine::geom::OrbitCamera;

use crate::TextureCraftApp;
use crate::i18n::tr;

/// What the menu offers besides the texture set's channels: a new fill layer masked by the image
const MASK_CHOICE: &str = "mask";

/// An image dropped on the 3D view, placed as a decal once the menu at the drop point is picked
#[derive(Clone, Debug, PartialEq)]
pub struct DecalDrop {
    /// The image resource
    pub image: String,
    /// The texture set under the drop point
    pub texture_set: usize,
    /// The drop point in view pixels
    pub view_position: Vec2,
    /// The 3D view's size in pixels
    pub view_size: Vec2,
    /// The camera used to pick the drop point
    pub camera: OrbitCamera,
    /// The drop point on screen, where the menu opens
    pub screen_position: Pos2,
}

/// Shows the waiting drop's menu (`app.decal_drop`) over the 3D view `canvas`. A pick places the decal; Escape, a press
/// outside, or a change of camera drops it, so saved view pixels are never picked through another camera.
pub(crate) fn show(app: &mut TextureCraftApp, ui: &mut Ui, canvas: &Response) {
    let Some(drop) = app.decal_drop.clone() else { return };
    if drop.camera != app.session.camera {
        app.decal_drop = None;
        return;
    }

    let channels = app.session.doc.project.texture_set(drop.texture_set).map(|set| set.channel_list()).unwrap_or_default();
    let mut entries = vec![Entry::new(MASK_CHOICE, tr("Mask").to_owned()), Entry::separator()];
    entries.extend(channels.into_iter().map(|channel| Entry::new(channel.id(), tr(channel.label()).to_owned())));

    let mut open = true;
    let picked = Menu::new(tr("Decal channel").to_owned())
        .open(Bind::bound(&mut open))
        .opened_by(canvas, Trigger::Manual)
        .anchor(Anchor::Point(drop.screen_position))
        .pick(ui, &entries)
        .picked;

    // The menu writes `false` through its binding for every way it closes
    if picked.is_some() || !open {
        app.decal_drop = None;
    }
    let Some(channel) = picked else { return };

    app.run(
        "layer.add.decal",
        json!({
            "image": drop.image,
            "channel": channel,
            "x": drop.view_position.x,
            "y": drop.view_position.y,
            "viewport": [drop.view_size.x, drop.view_size.y],
        }),
    );
}
