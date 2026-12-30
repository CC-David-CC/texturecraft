//! One choice offered by a resource picker

use texturecraft_engine::Session;

use crate::i18n::tr;
use crate::tile_picture::TilePicture;

/// A resource the picker offers: its id, translated label, the dim sub-caption it sits under, and its picture
pub(crate) struct ResourcePickerItem<K> {
    pub id: K,
    pub label: String,
    pub caption: Option<&'static str>,
    pub picture: TilePicture,
}

impl<K> ResourcePickerItem<K> {
    /// A picker's Textures tiles: Import... first, then the project's images sorted by name, library alphas left out; `image` gives an image's id. A thumbnail is made only once its tile is drawn, so opening the picker does not resample every image
    pub fn textures(session: &Session, import: K, image: impl Fn(&str) -> K) -> Vec<Self> {
        let mut named: Vec<_> = session.images.iter().filter(|(name, _)| session.library_alpha(name).is_none()).collect();
        named.sort_by_key(|(name, _)| *name);

        let mut tiles = vec![Self { id: import, label: tr("Import...").to_owned(), caption: None, picture: TilePicture::Import }];
        tiles.extend(named.into_iter().map(|(name, resource)| Self {
            id: image(name),
            label: name.clone(),
            caption: None,
            picture: TilePicture::Image(name.clone(), resource.clone()),
        }));
        tiles
    }

    /// The names a search finds the item by beside its label: a generator's former labels
    pub fn search_name(&self) -> Option<String> {
        match self.picture {
            TilePicture::Generator(kind) if !kind.former_labels().is_empty() => Some(kind.former_labels().join(" ")),
            _ => None,
        }
    }
}
