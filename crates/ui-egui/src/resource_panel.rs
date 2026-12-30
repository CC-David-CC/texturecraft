//! The output size readout of a resolution

use texturecraft_engine::core::{OutputResolution, TextureSet};

/// The output size `resolution` gives in `texture_set`: one size, or the smallest and largest when its UV tiles differ
pub(crate) fn output_size_label(resolution: &OutputResolution, texture_set: &TextureSet) -> String {
    let sizes = || texture_set.uv_tiles.iter().map(|&udim| resolution.output_size(texture_set.tile_resolution(udim), texture_set.resolution));
    let whole_set = resolution.output_size(texture_set.resolution, texture_set.resolution);
    let (smallest, largest) = (sizes().min().unwrap_or(whole_set), sizes().max().unwrap_or(whole_set));
    if smallest == largest { format!("{smallest} × {smallest}") } else { format!("{smallest}–{largest} × {smallest}–{largest}") }
}

#[cfg(test)]
mod tests {
    use texturecraft_engine::core::ResolutionMode;

    use super::*;

    #[test]
    fn the_output_size_follows_each_uv_tile() {
        let mut set = TextureSet::new("Tiles", 0, 1024);
        set.uv_tiles = vec![1001, 1002];
        set.tile_resolutions.insert(1002, 256);
        let per_tile = OutputResolution::default();
        let whole_set = OutputResolution { mode: ResolutionMode::TextureSet, ..per_tile };

        assert_eq!(output_size_label(&per_tile, &set), "256–1024 × 256–1024", "tiles of different sizes show the smallest and the largest");
        assert_eq!(output_size_label(&whole_set, &set), "1024 × 1024", "the texture set's size is the same for every tile");
    }

    #[test]
    fn a_set_without_uv_tiles_shows_its_own_size() {
        let set = TextureSet::new("Plain", 0, 512);

        assert_eq!(output_size_label(&OutputResolution::default(), &set), "512 × 512");
    }
}
