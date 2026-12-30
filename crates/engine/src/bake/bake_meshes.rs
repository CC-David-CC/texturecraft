use super::{BakeMesh, MergedHigh};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use texturecraft_geom::{MAX_NUMBERED_TRIANGLES, Mesh};

/// The last generation given to a merged high poly; process-wide so undo can never make a number repeat.
static NEXT_HIGH_GENERATION: AtomicU64 = AtomicU64::new(0);

/// The high-definition meshes and the cage; undo and redo restore them with the document
#[derive(Clone, Debug, Default)]
pub struct BakeMeshes {
    pub(crate) project_id: u64,
    pub(crate) low_base_color: OnceLock<std::result::Result<super::MaterialColors, String>>,
    pub high: Vec<BakeMesh>,
    pub cage: Option<BakeMesh>,
    /// Every high poly appended into one mesh (rebuilt when the list changes).
    pub(crate) merged: Option<MergedHigh>,
}

impl BakeMeshes {
    /// The high-poly list and its owning project at the time a worker starts loading a file
    pub fn high_poly_inputs(&self) -> Self {
        Self { project_id: self.project_id, high: self.high.clone(), ..Self::default() }
    }

    /// Every high poly appended into one mesh, as bakes see it
    pub fn merged_high(&self) -> Option<&MergedHigh> {
        self.merged.as_ref()
    }

    /// The generation of the merged high poly, 0 without one; it changes whenever the merged mesh is rebuilt.
    pub fn high_generation(&self) -> u64 {
        self.merged.as_ref().map_or(0, |high| high.generation)
    }

    /// Merge the high polys again; an error (and no merged mesh) when together they hold more vertices or indices than one mesh can address
    pub(crate) fn rebuild(&mut self) -> Result<(), String> {
        self.merged = None;
        if self.high.is_empty() {
            return Ok(());
        }

        // A single imported high poly already has the geometry and indexing the baker needs
        let mesh = match self.high.as_slice() {
            [source] if can_share_geometry(&source.mesh) => source.mesh.clone(),
            sources => Arc::new(join(sources.iter().map(|source| &*source.mesh))?),
        };

        let (mut base_color, mut file_ids) = (Vec::new(), Vec::new());
        for (file_index, source) in self.high.iter().enumerate() {
            file_ids.extend(std::iter::repeat_n(file_index as u32, source.mesh.submeshes.len()));
            base_color.extend(source.base_color.iter().cloned().chain(std::iter::repeat(None)).take(source.mesh.materials.len()));
        }

        #[cfg(not(target_arch = "wasm32"))]
        let bvh = super::prepared_cache::bvh_for(&self.high, &mesh);
        #[cfg(target_arch = "wasm32")]
        let bvh = texturecraft_geom::Bvh::new(&mesh);
        let generation = NEXT_HIGH_GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
        self.merged = Some(MergedHigh { generation, file_ids: Arc::new(file_ids), mesh, bvh: Arc::new(bvh), base_color: Arc::new(base_color) });
        Ok(())
    }
}

/// Every mesh of `sources` in one, up to what `u32` indices can address
fn join<'a>(sources: impl IntoIterator<Item = &'a Mesh>) -> Result<Mesh, String> {
    let mut joined = Mesh::default();
    joined.append_all_with_limit(sources, MAX_NUMBERED_TRIANGLES).map_err(|e| format!("the high poly meshes together do not fit: {e}"))?;
    Ok(joined)
}

/// Appending to an empty mesh normally preserves every array. The general path also handles partial attributes.
fn can_share_geometry(mesh: &Mesh) -> bool {
    u32::try_from(mesh.positions.len()).is_ok()
        && u32::try_from(mesh.indices.len()).is_ok()
        && (mesh.colors.is_empty() || mesh.colors.len() == mesh.positions.len())
        && (mesh.diagonals.is_empty() || mesh.diagonals.len() == mesh.triangle_count())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn high_polys_join_past_the_shared_default_triangle_limit() {
        let mut half = texturecraft_geom::primitives::plane(1.0, 1);
        let triangles = texturecraft_geom::mesh::MAX_TRIANGLES / 2 + 1;
        half.indices = [0, 1, 2].repeat(triangles);

        assert_eq!(join([&half, &half]).unwrap().triangle_count(), 2 * triangles);
    }
}
