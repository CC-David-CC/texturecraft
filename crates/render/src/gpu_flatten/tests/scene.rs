use std::sync::Arc;

use texturecraft_compose::eval::Inputs;
use texturecraft_compose::{BakedMaps, ImageStore, PixelStore};
use texturecraft_core::Project;
use texturecraft_geom::{Mesh, SubMesh, UvGBuffer, primitives};
use texturecraft_texel::TILE;

use super::{FlattenInputs, SIZE};

/// The plane, its G-buffer and every tile of the set
pub(super) struct Scene {
    mesh: Arc<Mesh>,
    gbuf: Arc<UvGBuffer>,
    baked: BakedMaps,
    images: ImageStore,
    pub(super) tiles: Vec<(u32, u32)>,
}

impl Scene {
    pub(super) fn new() -> Scene {
        Scene::of(primitives::plane(1.0, 1))
    }

    /// The plane in two parts, a triangle each: "Plane" and "Other part"
    pub(super) fn in_two_parts() -> Scene {
        let mut mesh = primitives::plane(1.0, 1);
        let first = mesh.submeshes[0].clone();
        mesh.submeshes[0].count = 3;
        mesh.submeshes.push(SubMesh { name: "Other part".into(), start: 3, count: 3, ..first });
        Scene::of(mesh)
    }

    fn of(mesh: Mesh) -> Scene {
        let mesh = Arc::new(mesh);
        let gbuf = Arc::new(UvGBuffer::new(&mesh, 0, SIZE, SIZE).unwrap());
        let tiles = (0..SIZE / TILE).flat_map(|ty| (0..SIZE / TILE).map(move |tx| (tx, ty))).collect();
        Scene { mesh, gbuf, baked: BakedMaps::default(), images: ImageStore::default(), tiles }
    }

    pub(super) fn cpu<'a>(&'a self, project: &'a Project, pixels: &'a PixelStore) -> Inputs<'a> {
        Inputs {
            project,
            ts: 0,
            mesh: &self.mesh,
            gbuf: &self.gbuf,
            pixels,
            baked: &self.baked,
            block_scales: project.texture_sets[0].block_scales(),
            preview: None,
            images: &self.images,
            bounds: self.mesh.bounds(),
        }
    }

    pub(super) fn gpu<'a>(&'a self, project: &'a Project, pixels: &'a PixelStore) -> FlattenInputs<'a> {
        FlattenInputs { project, pixels, images: &self.images, mesh: &self.mesh, gbuf: &self.gbuf, baked: &self.baked, ts: 0, tiles: &self.tiles }
    }
}
