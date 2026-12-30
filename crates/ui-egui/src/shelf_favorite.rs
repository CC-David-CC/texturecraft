//! An asset the user marked as a favorite in the Assets panel: it shows a star and comes first in its type

use serde::{Deserialize, Serialize};

use crate::shelf_entry::ShelfEntry;

/// A favorite asset by its [`ShelfEntry::identity`]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShelfFavorite {
    pub kind: String,
    pub id: String,
}

impl ShelfFavorite {
    fn is(&self, entry: &ShelfEntry) -> bool {
        let (kind, id) = entry.identity();
        self.kind == kind && self.id == id
    }
}

/// Where `entry` is in `favorites` (most recently added first), or None if it isn't one
pub(crate) fn rank(favorites: &[ShelfFavorite], entry: &ShelfEntry) -> Option<usize> {
    favorites.iter().position(|favorite| favorite.is(entry))
}

/// Adds `entry` in front of `favorites`, or removes it if it is one
pub(crate) fn toggle(favorites: &mut Vec<ShelfFavorite>, entry: &ShelfEntry) {
    if let Some(index) = rank(favorites, entry) {
        favorites.remove(index);
        return;
    }

    let (kind, id) = entry.identity();
    favorites.insert(0, ShelfFavorite { kind: kind.to_owned(), id: id.to_owned() });
}
