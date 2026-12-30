//! What a fill slot's source picker offers, and the one tile a tiled source shows

use std::collections::BTreeMap;

use texturecraft_engine::core::{LayerId, ProceduralKind};

/// A source the slot's picker offers
#[derive(Clone, Debug, PartialEq, Eq, Hash, craft::ui::contract::MemoProps)]
pub(crate) enum SourceChoice {
    Uniform,
    Procedural(#[memo_props(hash = "a fieldless engine enum: its hash is its fixed-width discriminant")] ProceduralKind),
    Image(String),
    Alpha(&'static str),
    Import,
    Anchor(#[memo_props(hash = "a layer id is one u64, hashed at its fixed width")] LayerId),
}

/// The tile a UV-tiled source is named and pictured by: the first loaded tile in UV order, else the first assigned name
pub(crate) fn representative_tile(tiles: &BTreeMap<u32, String>, loaded: impl Fn(&str) -> bool) -> Option<&String> {
    tiles.values().find(|name| loaded(name)).or_else(|| tiles.values().next())
}

#[cfg(test)]
mod tests {
    use super::representative_tile;

    #[test]
    fn a_udim_set_is_named_and_shown_by_the_same_tile() {
        let tiles = [(1001, "unloaded.png".to_owned()), (1002, "loaded.png".to_owned())].into();

        assert_eq!(representative_tile(&tiles, |name| name == "loaded.png").map(String::as_str), Some("loaded.png"));
        assert_eq!(representative_tile(&tiles, |_| false).map(String::as_str), Some("unloaded.png"));
    }
}
