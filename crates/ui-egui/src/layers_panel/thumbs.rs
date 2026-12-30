//! Layer pictures: the layer-key `ThumbSource` over the engine's thumbnail snapshot, the store that
//! holds their textures, and the one call other panels draw a layer's picture with.

use std::sync::{Arc, Mutex, PoisonError};

use craft::layers::ui::thumbs::{LayerThumb, LayerThumbKind};
use craft::ui::primitives::ContentPainterCx;
use craft::ui::primitives::textures::{
    CachedTexture, LoadFailure, LoadedPicture, Priority, Revision, TextureLedger, ThumbRender, ThumbRequest, ThumbSource, ThumbnailOptions, Thumbnails,
};
use egui::{ColorImage, Context, Rect};
use texturecraft_engine::compose::ThumbTarget;
use texturecraft_engine::compose::cache_budget::LedgerShare;
use texturecraft_engine::thumbs::ThumbSnapshot;

use super::tree::{LayerKey, effect_rows};
use crate::TextureCraftApp;

/// The pictures of layer rows, read from the app's thumbnail snapshot: a layer's content in the
/// channel the Layers panel shows, its mask, or one of its effect stages.
pub(crate) struct LayerPictures<'a> {
    app: &'a TextureCraftApp,
}

impl<'a> LayerPictures<'a> {
    /// The pictures of `app`'s session, in its Layers panel channel.
    pub(crate) fn new(app: &'a TextureCraftApp) -> Self {
        LayerPictures { app }
    }

    /// The engine target `key` names; `None` for a sub-row the layer no longer has.
    fn target(&self, key: &LayerThumb<LayerKey>) -> Option<ThumbTarget> {
        let layer = key.layer.0;
        let channel = self.app.ui.layer_channel;
        match key.kind {
            LayerThumbKind::Pixels | LayerThumbKind::FrameContent => Some(ThumbTarget::Content { layer, channel }),
            LayerThumbKind::Mask | LayerThumbKind::VectorMask | LayerThumbKind::SmartFilterMask => Some(ThumbTarget::Mask { layer }),
            LayerThumbKind::SubRow { group, index, .. } => {
                let effect = effect_rows(&self.app.session.doc.project, layer, group).nth(index)?;
                Some(ThumbTarget::Stage { effect: effect.id, channel })
            }
            _ => None,
        }
    }
}

impl ThumbSource<LayerThumb<LayerKey>> for LayerPictures<'_> {
    /// The snapshot generation the target's picture last changed at, with the target itself (its
    /// layer or effect and the shown channel): a paint stroke on another layer keeps the picture.
    fn revision(&self, key: &LayerThumb<LayerKey>, _request: &ThumbRequest) -> Revision {
        let snapshots = &self.app.layers_view.snapshots;
        match self.target(key) {
            Some(target) => Revision::of(&(snapshots.revision(target), Some(target))),
            None => Revision::of(&(snapshots.current().map(|(_, generation)| generation), None::<ThumbTarget>)),
        }
    }

    /// A job that renders the target from the snapshot current when it runs; no picture without a
    /// project or for a target the document lacks. A job whose snapshot a refresh replaces while it
    /// renders renders again from the replacement: a replacement that left this picture's revision
    /// alone never asks for it again. A GPU error is reported once per device and leaves the picture empty.
    fn render(&self, key: &LayerThumb<LayerKey>, _request: &ThumbRequest) -> ThumbRender {
        let snapshots = &self.app.layers_view.snapshots;
        let (Some(target), Some(_)) = (self.target(key), snapshots.current()) else { return ThumbRender::Blank };
        let latest = snapshots.latest();
        ThumbRender::Later(Box::new(move |cancel: &craft::host::queue::Cancel| {
            let mut failed: Option<Arc<ThumbSnapshot>> = None;
            loop {
                if cancel.is_cancelled() {
                    return Ok(LoadedPicture::Blank);
                }
                let Some(snapshot) = latest.get() else { return Ok(LoadedPicture::Blank) };
                // The snapshots were dropped or the replacement is the one that stopped: nothing newer to read
                if failed.as_ref().is_some_and(|old| Arc::ptr_eq(old, &snapshot)) {
                    return Err(LoadFailure::Message("the thumbnail was cancelled".into()));
                }
                match snapshot.render(target) {
                    Ok(Some(image)) => {
                        return Ok(LoadedPicture::Image(ColorImage::from_rgba_unmultiplied([image.width as usize, image.height as usize], &image.rgba)));
                    }
                    Ok(None) => return Ok(LoadedPicture::Blank),
                    // A replaced snapshot stops on purpose: read its replacement
                    Err(_) if snapshot.is_cancelled() => failed = Some(snapshot),
                    Err(error) => {
                        crate::preview_device::report_error("a layer thumbnail", &error);
                        return Err(LoadFailure::Message(error));
                    }
                }
            }
        }))
    }
}

/// The app's cache ledger as the thumbnail store's: the store reports the bytes its textures
/// hold, and drops what the frame did not show when the ledger evicts.
// `TextureLedger::held` takes `&self` and `LedgerShare::set_bytes` takes `&mut self`, so the share sits behind a `Mutex`.
pub(crate) struct LedgerTextures(Mutex<LedgerShare>);

impl LedgerTextures {
    /// The store's account in `ledger`.
    pub(crate) fn new(ledger: LedgerShare) -> Self {
        LedgerTextures(Mutex::new(ledger))
    }
}

impl TextureLedger for LedgerTextures {
    fn held(&self, bytes: usize) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).set_bytes(bytes);
    }

    fn evict_requested(&self) -> bool {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).evicted()
    }
}

/// The store of layer pictures in `ctx`, counting its textures in `ledger` (the app's cache ledger).
// PLAN: contract ly.A3 prints `thumbnails(ledger)`, but `Thumbnails::in_context` needs the context; hub-lib passes `ctx` too.
pub(crate) fn thumbnails(ctx: &Context, ledger: LedgerShare) -> Thumbnails<LayerThumb<LayerKey>> {
    Thumbnails::in_context(ctx, "texturecraft.layer-pictures", ThumbnailOptions::new().ledger(Arc::new(LedgerTextures::new(ledger))))
}

/// Bring the layer pictures' snapshot up to date for this frame, and hold new renders while the
/// user paints, drags or has just given input (`user_active`, the app's activity clock). Called
/// once per frame before any panel shows, so a picture asked for from a hidden Layers panel reads
/// this frame's snapshot. A second pass of the frame finds the snapshot current and changes nothing.
// PLAN: decisions.md prints `begin_frame(app, ctx)`; the activity clock's answer is hub-lib's (lib.rs:1456), so hub-lib passes it as `user_active`.
pub(crate) fn begin_frame(app: &mut TextureCraftApp, ctx: &Context, user_active: bool) {
    let now = ctx.input(|input| input.time);
    app.layers_view.snapshots.refresh(&app.session, now, app.thumbs.preview_device().current());
    app.layer_thumbs.hold(user_active || app.session.stroke_active());
}

/// Paints the picture of `key` fitted into `rect`, asked at the rect's own size; false while
/// nothing has arrived, and the caller paints its own tile.
pub(crate) fn paint(app: &TextureCraftApp, cx: &ContentPainterCx<'_>, rect: Rect, key: &LayerThumb<LayerKey>) -> bool {
    app.layer_thumbs.paint_cell(cx, rect, &LayerPictures::new(app), key, None)
}

/// The picture of `key` at `side` points, rendering or queuing it when its revision has none yet;
/// `None` while nothing has arrived. Every layer picture, in the panel and outside it, shows the
/// channel the Layers panel shows.
pub(crate) fn picture(app: &TextureCraftApp, ctx: &Context, key: LayerThumb<LayerKey>, side: f32) -> Option<CachedTexture> {
    let request = ThumbRequest::for_cell(side, ctx.pixels_per_point());
    app.layer_thumbs.state(ctx, &LayerPictures::new(app), &key, &request, Priority::VISIBLE).shown()
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft::host::queue::Cancel;
    use craft::layers::ui::thumbs::ThumbContents;
    use serde_json::json;
    use texturecraft_engine::core::{Channel, LayerId};

    /// A picture asked for just before the snapshot is replaced still arrives: the replacement
    /// (a stroke on another layer) leaves the picture's revision as it was, so the panel never asks
    /// for it again, and the request already made has to deliver it.
    #[test]
    fn a_late_request_survives_replacing_its_snapshot() {
        let mut harness = crate::frame_gizmo::tests::ball_app(false);
        let lower = harness.state().session.selected_layer().unwrap();
        let upper = LayerId(harness.state_mut().run("layer.add.paint", json!({})).unwrap()["layer"].as_u64().unwrap());
        let app = harness.state_mut();
        app.layers_view.snapshots.refresh(&app.session, 1_000.0, None);
        let key = LayerThumb::pixels(LayerKey(lower), ThumbContents::EntireDocument);
        let request = ThumbRequest::for_cell(32.0, 1.0);
        let revision = LayerPictures::new(app).revision(&key, &request);
        let ThumbRender::Later(job) = LayerPictures::new(app).render(&key, &request) else { panic!("a layer picture renders as a job") };

        // The job waits in the queue while the upper layer is painted and the snapshot replaced
        app.session.doc.pixels.layer_mut(upper, Channel::BaseColor, (128, 128)).set(0, 0, &[1, 0, 0, u16::MAX]);
        app.session.revision += 1;
        app.layers_view.snapshots.refresh(&app.session, 2_000.0, None);

        assert_eq!(LayerPictures::new(app).revision(&key, &request).get(), revision.get(), "a stroke on the upper layer keeps the lower picture");
        assert!(job(&Cancel::new()).is_ok(), "the request made before the replacement delivers the lower layer's picture");
    }
}
