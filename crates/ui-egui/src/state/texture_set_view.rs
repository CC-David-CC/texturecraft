//! The Texture Sets list's view state: what the list shows and what is under way in it, for one project and mesh

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use texturecraft_engine::core::TextureSet;

use crate::bake_mode::BakeSetSelection;
use crate::texture_set_list::DescriptionMode;

/// The Texture Sets list's view state for one owner, a project id and its mesh id: a state kept for one document
/// must not name sets of another, whose indices mean other sets.
///
/// Every field but `descriptions` resets when the owner changes; the descriptions choice is the list's own look
/// and stays.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TextureSetView {
    /// The project id and mesh id the state belongs to
    owner: (u64, u64),
    /// Which rows show their description line
    pub(crate) descriptions: DescriptionMode,
    /// The sets whose UV tiles are folded away
    pub(crate) folded: BTreeSet<usize>,
    /// The picked UV tile, as its set and UDIM
    pub(crate) tile: Option<(usize, u32)>,
    /// The set whose description is being edited in place
    pub(crate) editing: Option<usize>,
    /// The description field takes the key focus in the next pass it shows: set by the menu's Edit description
    /// (L-146 #63, a request at the pick), cleared once a pass has read it.
    #[serde(skip)]
    pub(crate) focus_editor: bool,
    /// Bake Mode's Shift range of sets, read through [`BakeSetSelection::range`]
    #[serde(skip)]
    pub(crate) bake_selection: Option<BakeSetSelection>,
}

impl TextureSetView {
    /// The state for `owner`: the same state while the owner stays, a fresh one (keeping `descriptions`) once it changes
    pub(crate) fn for_owner(&mut self, owner: (u64, u64)) -> &mut Self {
        if self.owner != owner {
            *self = TextureSetView { owner, descriptions: self.descriptions, ..TextureSetView::default() };
        }
        self
    }

    /// The picked UV tile of set `ts` of `owner`, while `set` (set `ts`) still has that tile
    pub(crate) fn tile_of(&self, owner: (u64, u64), ts: usize, set: &TextureSet) -> Option<u32> {
        self.tile.filter(|(picked, udim)| self.owner == owner && *picked == ts && set.uv_tiles.contains(udim)).map(|(_, udim)| udim)
    }
}
