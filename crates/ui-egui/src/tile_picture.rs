//! What a resource picker's tile shows

use std::sync::Arc;

use craft::behavior::IconId;
use craft::ui::contract::{MemoKey, MemoProps};
use egui::Color32;
use texturecraft_engine::compose::ImageRes;
use texturecraft_engine::core::{GeneratorKind, ProceduralKind};
use texturecraft_engine::paint::BrushAlpha;
use texturecraft_engine::paint::alphas::LibraryAlpha;

use crate::shelf_preview::ShelfPreview;
use crate::thumbs::AppThumbKey;

/// A tile's picture source. Previews are requested only when its tile is drawn.
#[derive(Clone)]
pub(crate) enum TilePicture {
    Material(&'static str),
    Filter(&'static str),
    Alpha(&'static LibraryAlpha),
    /// A built-in brush shape at a hardness, drawn as the shape tiles of the old alpha grid were
    Shape(BrushAlpha, f32),
    Image(String, Arc<ImageRes>),
    Procedural(ProceduralKind),
    /// A mask generator at its defaults on the smart masks' orb, a die in its corner when a seed changes its result
    Generator(GeneratorKind),
    Swatch(Color32),
    Glyph(IconId),
    Import,
}

impl TilePicture {
    /// The thumbnail key of a picture the thumbnail store renders; none for a shape, swatch, glyph or import tile, which paint themselves
    pub fn thumb_key(&self) -> Option<AppThumbKey> {
        let preview = match self {
            TilePicture::Material(id) => ShelfPreview::Material(id),
            TilePicture::Filter(id) => ShelfPreview::Filter(id),
            TilePicture::Alpha(alpha) => ShelfPreview::Alpha(alpha),
            TilePicture::Image(name, image) => ShelfPreview::Image(name.clone(), image.clone()),
            TilePicture::Procedural(kind) => ShelfPreview::Procedural(*kind),
            TilePicture::Generator(kind) => ShelfPreview::Generator(*kind),
            TilePicture::Shape(..) | TilePicture::Swatch(_) | TilePicture::Glyph(_) | TilePicture::Import => return None,
        };
        Some(AppThumbKey::shelf(preview))
    }
}

impl MemoProps for TilePicture {
    fn key(&self, key: &mut MemoKey) {
        match self {
            TilePicture::Shape(alpha, hardness) => {
                key.write_u32(1);
                key.feed_hash(alpha.label().to_string().as_str());
                key.write(&hardness.to_bits().to_le_bytes());
            }
            TilePicture::Swatch(color) => {
                key.write_u32(2);
                key.write(&color.to_array());
            }
            TilePicture::Glyph(icon) => {
                key.write_u32(3);
                key.feed_hash(icon.name());
            }
            TilePicture::Import => key.write_u32(4),
            rendered => {
                key.write_u32(5);
                if let Some(thumb) = rendered.thumb_key() {
                    thumb.key(key);
                }
                // An image replaced under the same name has another allocation
                if let TilePicture::Image(_, image) = rendered {
                    key.write(&(Arc::as_ptr(image) as *const () as usize).to_le_bytes());
                }
            }
        }
    }
}
