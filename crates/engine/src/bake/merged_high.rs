use std::sync::Arc;
use texturecraft_geom::{Bvh, Mesh};

/// Every high poly appended into one mesh, its BVH and per-material base colors.
#[derive(Clone, Debug)]
pub struct MergedHigh {
    /// A process-wide number of the `BakeMeshes::rebuild` that made this mesh; it travels with the content through
    /// undo, so equal numbers mean the same merged mesh.
    pub generation: u64,
    pub file_ids: Arc<Vec<u32>>,
    pub mesh: Arc<Mesh>,
    pub bvh: Arc<Bvh>,
    pub base_color: super::MaterialColors,
}
