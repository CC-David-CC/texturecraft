use std::ops::Range;

use texturecraft_geom::{Mesh, glam::DVec2};

use super::uv_texel_bounds;

/// One material triangle and the texel rows and columns its UVs may cover.
pub(super) struct FillTriangle {
    pub(super) index: u32,
    /// The corners' UVs times the atlas size; texel (x, y) has its center at (x + 0.5, y + 0.5)
    pub(super) texel_uvs: [DVec2; 3],
    pub(super) columns: Range<u32>,
    pub(super) rows: Range<u32>,
}

impl FillTriangle {
    pub(super) fn new(mesh: &Mesh, index: u32, width: u32, height: u32) -> Option<Self> {
        let [first, second, third] = mesh.tri(index as usize)?;
        let uvs = [*mesh.uvs.get(first)?, *mesh.uvs.get(second)?, *mesh.uvs.get(third)?];
        if uvs.iter().any(|uv| !uv.is_finite()) {
            return None;
        }

        let (left, top, right, bottom) = uv_texel_bounds(uvs, (width, height));
        if left >= right || top >= bottom {
            return None;
        }

        let size = DVec2::new(f64::from(width), f64::from(height));
        Some(Self { index, texel_uvs: uvs.map(|uv| uv.as_dvec2() * size), columns: left..right, rows: top..bottom })
    }
}
