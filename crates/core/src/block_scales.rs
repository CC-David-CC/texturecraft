/// Per-block UV tile scale for working-to-bake coordinates, filter radii, and height slopes
/// Empty when every tile fills its block; see [`crate::TextureSet::tile_scale`]
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BlockScales {
    pub(crate) block: u32,
    pub(crate) cols: u32,
    pub(crate) scales: Vec<f32>,
}

impl BlockScales {
    /// Map a point in the full 2D tile grid to its packed texture location. Allow drags outside the view.
    pub fn atlas_uv(&self, uv: [f32; 2]) -> [f32; 2] {
        self.atlas_uv_with_scale(uv).0
    }

    /// Map a view point and return the tile scale that also converts distances within that tile.
    pub fn atlas_uv_with_scale(&self, uv: [f32; 2]) -> ([f32; 2], f32) {
        self.map_point(uv, uv, false)
    }

    /// Expand a packed point into the 2D grid. Use the triangle center as the reference for vertices
    /// on tile boundaries, or the point itself for a brush or handle.
    pub fn view_uv(&self, uv: [f32; 2], reference: [f32; 2]) -> [f32; 2] {
        self.map_point(uv, reference, true).0
    }

    fn map_point(&self, uv: [f32; 2], reference: [f32; 2], expand: bool) -> ([f32; 2], f32) {
        if self.scales.is_empty() {
            return (uv, 1.0);
        }

        let columns = self.cols as usize;
        let rows = self.scales.len() / columns;
        let column = ((reference[0] * columns as f32) as usize).min(columns - 1);
        let row = ((reference[1] * rows as f32) as usize).min(rows - 1);
        let scale = self.scales[row * columns + column];
        let origin = [column as f32 / columns as f32, row as f32 / rows as f32];
        let factor = if expand { scale.recip() } else { scale };

        (std::array::from_fn(|axis| origin[axis] + (uv[axis] - origin[axis]) * factor), factor)
    }

    /// Split a view-space dab at tile edges. Each part gives a packed center (possibly
    /// outside its tile), the tile scale and half-open packed UV bounds.
    pub fn dab_parts(&self, uv: [f32; 2], reach: f32) -> impl Iterator<Item = ([f32; 2], f32, [f32; 4])> + '_ {
        let columns = self.cols.max(1);
        let rows = self.scales.len() as u32 / columns;
        let (grid_width, grid_height) = (columns as f32, rows.max(1) as f32);
        let (x, y) = (uv[0] * grid_width, uv[1] * grid_height);
        let reach_blocks = reach * grid_width;
        let left = ((x - reach_blocks).floor() as u32).min(columns);
        let right = ((x + reach_blocks).ceil() as u32).min(columns);
        let top = ((y - reach_blocks).floor() as u32).min(rows);
        let bottom = ((y + reach_blocks).ceil() as u32).min(rows);

        (top..bottom).flat_map(move |row| {
            (left..right).map(move |column| {
                let scale = self.scales[(row * columns + column) as usize];
                let (u, v) = (column as f32, row as f32);
                let center = [(u + (x - u) * scale) / grid_width, (v + (y - v) * scale) / grid_height];
                (center, scale, [u / grid_width, v / grid_height, (u + scale) / grid_width, (v + scale) / grid_height])
            })
        })
    }

    /// Preserve the UV layout when the working atlas is sampled at a lower resolution.
    pub fn at_reduced_resolution(mut self, divisor: u32) -> Self {
        self.block = (self.block / divisor.max(1)).max(1);
        self
    }

    /// Working atlas UV → uniform bake atlas UV, excluding unused portions of tile blocks
    pub fn bake_uv(&self, uv: [f32; 2], working_size: (u32, u32)) -> Option<[f32; 2]> {
        if working_size.0 == 0 || working_size.1 == 0 || uv.iter().any(|value| !value.is_finite() || !(0.0..1.0).contains(value)) {
            return None;
        }

        if self.scales.is_empty() {
            return Some(uv);
        }

        let block = self.block.max(1) as f32;
        let position = [uv[0] * working_size.0 as f32 / block, uv[1] * working_size.1 as f32 / block];
        let origin = position.map(f32::floor);
        let scale = self.at((origin[0] * block) as u32, (origin[1] * block) as u32);
        let local = [(position[0] - origin[0]) / scale, (position[1] - origin[1]) / scale];
        if local.iter().any(|value| !value.is_finite() || !(0.0..1.0).contains(value)) {
            return None;
        }

        Some([(origin[0] + local[0]) * block / working_size.0.max(1) as f32, (origin[1] + local[1]) * block / working_size.1.max(1) as f32])
    }

    /// Uniform bake atlas UV → working atlas UV, the inverse of [`BlockScales::bake_uv`]
    pub fn working_uv(&self, uv: [f32; 2], working_size: (u32, u32)) -> Option<[f32; 2]> {
        if working_size.0 == 0 || working_size.1 == 0 || uv.iter().any(|value| !value.is_finite() || !(0.0..1.0).contains(value)) {
            return None;
        }

        if self.scales.is_empty() {
            return Some(uv);
        }

        let block = self.block.max(1) as f32;
        let position = [uv[0] * working_size.0 as f32 / block, uv[1] * working_size.1 as f32 / block];
        let origin = position.map(f32::floor);
        let scale = self.at((origin[0] * block) as u32, (origin[1] * block) as u32);
        let local = [(position[0] - origin[0]) * scale, (position[1] - origin[1]) * scale];
        Some([(origin[0] + local[0]) * block / working_size.0 as f32, (origin[1] + local[1]) * block / working_size.1 as f32])
    }

    /// The block side in texels, the blocks across and each block's scale in row order (no
    /// scales when every tile fills its block), for samplers outside this crate
    pub fn layout(&self) -> (u32, u32, &[f32]) {
        (self.block, self.cols, &self.scales)
    }

    /// The scale at atlas texel (x, y)
    pub fn at(&self, x: u32, y: u32) -> f32 {
        let (bx, by) = (x / self.block.max(1), y / self.block.max(1));
        if bx >= self.cols {
            return 1.0;
        }

        let index = (by as usize).checked_mul(self.cols as usize).and_then(|index| index.checked_add(bx as usize));
        index.and_then(|index| self.scales.get(index)).copied().unwrap_or(1.0)
    }
}
