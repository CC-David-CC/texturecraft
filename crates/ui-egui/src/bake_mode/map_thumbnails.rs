use std::any::Any;
use std::sync::Arc;

use craft::ui::primitives::ContentPainterCx;
use craft::ui::primitives::textures::{Revision, ThumbRender, ThumbRequest, ThumbSource, ThumbnailOptions, Thumbnails};
use egui::{ColorImage, Rect};
use texturecraft_engine::Session;
use texturecraft_engine::compose::BakedMaps;
use texturecraft_engine::core::BakedMap;

/// Side of a thumbnail's texture, in pixels (twice the row's square, for high-density screens)
const THUMBNAIL_PIXELS: u32 = 44;

/// A thumbnail's key: the mesh, the texture set and the map
type MapKey = (u64, usize, BakedMap);

/// The Mesh Map Bakers rows' thumbnails of the baked maps, drawn again when a map is baked again
pub struct MapThumbnails {
    thumbnails: Thumbnails<MapKey>,
}

impl MapThumbnails {
    /// The thumbnails of the window of `ctx`
    pub fn new(ctx: &egui::Context) -> Self {
        Self { thumbnails: Thumbnails::in_context(ctx, "bake_map_thumbnails", ThumbnailOptions::new().max_side(THUMBNAIL_PIXELS)) }
    }

    /// Drops the thumbnails of every mesh but `mesh_id`
    pub(crate) fn retain_mesh(&self, ctx: &egui::Context, mesh_id: u64) {
        self.thumbnails.retain(ctx, |key| key.0 == mesh_id);
    }

    /// Paints the thumbnail of `map` as texture set `texture_set` has it baked (a running bake's finished maps included) in `rect`;
    /// false when there is none, for the caller to paint its own
    pub(crate) fn paint(&self, cx: &ContentPainterCx<'_>, rect: Rect, session: &Session, texture_set: usize, map: BakedMap) -> bool {
        let key = (session.mesh_id, texture_set, map);
        self.thumbnails.paint_cell(cx, rect, &SessionThumbs(session), &key, None)
    }
}

/// The baked data of `map` in texture set `texture_set`: a running bake's finished maps, else the document's
fn baked(session: &Session, texture_set: usize, map: BakedMap) -> Option<&BakedMaps> {
    session.bake_preview_baked(texture_set).filter(|preview| preview.maps.contains_key(&map)).or_else(|| session.doc.baked.get(&texture_set))
}

/// Makes the pictures of the maps of a session
struct SessionThumbs<'a>(&'a Session);

impl SessionThumbs<'_> {
    /// The map's baked data
    fn data(&self, key: &MapKey) -> Option<&Arc<Vec<f32>>> {
        baked(self.0, key.1, key.2).and_then(|baked| baked.maps.get(&key.2))
    }
}

impl ThumbSource<MapKey> for SessionThumbs<'_> {
    fn revision_guard(&self, key: &MapKey, _: &ThumbRequest) -> Option<Arc<dyn Any + Send + Sync>> {
        let guard: Arc<dyn Any + Send + Sync> = Arc::new(Arc::downgrade(self.data(key)?));
        Some(guard)
    }

    fn revision(&self, key: &MapKey, _: &ThumbRequest) -> Revision {
        let (Some(data), Some(cache)) = (self.data(key), self.0.caches.get(key.1)) else {
            return Revision::of(&0_u8);
        };
        let (block, columns, scales) = cache.composite.block_scales.layout();
        let scales: Vec<u32> = scales.iter().map(|scale| scale.to_bits()).collect();
        Revision::of(&(Arc::as_ptr(data) as usize, cache.size, block, columns, scales))
    }

    fn render(&self, key: &MapKey, _: &ThumbRequest) -> ThumbRender {
        let (Some(_), Some(cache)) = (self.data(key), self.0.caches.get(key.1)) else {
            return ThumbRender::Blank;
        };
        let rgba = texturecraft_render::mesh_maps::mesh_map_rgba(
            baked(self.0, key.1, key.2),
            key.2,
            (THUMBNAIL_PIXELS, THUMBNAIL_PIXELS),
            cache.size,
            &cache.composite.block_scales,
        );
        let side = THUMBNAIL_PIXELS as usize;
        ThumbRender::Ready(ColorImage::from_rgba_unmultiplied([side, side], &rgba))
    }
}

#[cfg(test)]
mod tests {
    use craft::ui::primitives::textures::{Priority, TextureState};

    use super::*;

    /// The texture a thumbnail has now, `None` when it has no picture
    fn texture(thumbnails: &MapThumbnails, ctx: &egui::Context, session: &Session, map: BakedMap) -> Option<egui::TextureId> {
        let request = ThumbRequest::for_cell(22.0, 1.0);
        match thumbnails.thumbnails.state(ctx, &SessionThumbs(session), &(session.mesh_id, 0, map), &request, Priority::VISIBLE) {
            TextureState::Ready(texture) => Some(texture.id),
            _ => None,
        }
    }

    /// Whether `texture` was uploaded since the last call. The test stands in for the renderer: it takes the
    /// texture deltas it reads and applies none.
    fn uploaded(ctx: &egui::Context, texture: egui::TextureId) -> bool {
        let mut delta = ctx.tex_manager().write().take_delta();
        let uploaded = delta.set.get(&texture).is_some_and(|sets| !sets.is_empty());
        delta.clear();
        uploaded
    }

    // The store redraws a key's picture into the texture it has (the same id), so a new drawing shows as an upload
    #[test]
    fn a_thumbnail_is_kept_until_its_map_is_baked_again() {
        let mut session = texturecraft_engine::sample_session(256, 64).unwrap();
        let context = egui::Context::default();
        crate::framework::install_headless(&context);
        let thumbnails = MapThumbnails::new(&context);
        let map = *session.doc.baked[&0].maps.keys().next().expect("the sample has a baked map");

        let first = texture(&thumbnails, &context, &session, map).expect("a baked map has a thumbnail");
        assert!(uploaded(&context, first), "a baked map's thumbnail is drawn");
        assert_eq!(texture(&thumbnails, &context, &session, map), Some(first), "the same bake keeps its texture");
        assert!(!uploaded(&context, first), "the same bake is not drawn again");

        let baked = session.doc.baked.get_mut(&0).unwrap();
        let rebaked = baked.maps[&map].as_ref().clone();
        baked.maps.insert(map, Arc::new(rebaked));

        let second = texture(&thumbnails, &context, &session, map).expect("a rebaked map has a thumbnail");
        assert!(uploaded(&context, second), "a new bake is drawn again");

        let mut tiled =
            texturecraft_engine::Session::new_project("Tiles", texturecraft_engine::geom::primitives::udim_plane().unwrap(), "builtin:udim_plane", None, 256)
                .unwrap();
        let tiled_set = &mut tiled.doc.project.texture_sets[0];
        let tile = *tiled_set.uv_tiles.first().expect("the UDIM plane has UV tiles");
        tiled_set.tile_resolutions.insert(tile, 128);
        session.caches[0].composite.block_scales = tiled_set.block_scales();
        let third = texture(&thumbnails, &context, &session, map).expect("the map still has a thumbnail");
        assert!(uploaded(&context, third), "a UV tile resolution edit draws it again");

        session.doc.baked.get_mut(&0).unwrap().maps.remove(&map);

        assert!(texture(&thumbnails, &context, &session, map).is_none(), "a map not baked has none");
        uploaded(&context, third);
    }
}
