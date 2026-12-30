use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

use egui::{Context, Id};
use texturecraft_engine::Session;
use texturecraft_engine::geom::{Bvh, Mesh, OrbitCamera, glam::Vec2, surface_at};
use texturecraft_render::gpu_composite::MATERIAL_CACHE_PAGE;

type Pages = Arc<BTreeSet<(u32, u32)>>;

mod camera_key;
use camera_key::CameraKey;

mod camera_priority;
use camera_priority::CameraPriority;

/// The longest side of the nearest-hit grid. This samples visibility off the UI thread;
/// small islands can fall between rays and still enter the ordinary background queue.
const SAMPLES_ACROSS: u32 = 64;

/// The active set's material pages the 3D camera sees in a `viewport` of device pixels (the Scene frame size
/// `PendingSync::add` records), and whether a sample is still running.
/// Sampling runs on a rayon worker, which wakes the UI with `Context::request_repaint` because a worker has no pass
/// to ask for one through.
pub(in crate::viewport) fn camera_tiles(ctx: &Context, session: &Session, viewport: [u32; 2], shift: u32) -> (Pages, bool) {
    let ts = session.ts();
    let sets = &session.doc.project.texture_sets;
    let Some(set) = sets.get(ts) else { return (Pages::default(), false) };
    if !set.visible || session.texture_set_of_material(set.material) != Some(ts) {
        return (Pages::default(), false);
    }

    let key = CameraKey {
        camera: session.camera,
        viewport,
        mesh: session.mesh_id,
        size: set.size(),
        shift,
        material: set.material,
        visible: sets.iter().map(|set| (set.material, set.visible)).collect(),
    };
    let (ready, pending, start) = ctx.data_mut(|data| {
        let state = data.get_temp_mut_or_default::<CameraPriority>(Id::unique("gpu_material_camera_priority"));
        if let Some((finished, pages)) = state.running.as_ref().and_then(|(key, pages)| Some((key.clone(), pages.get()?.clone()))) {
            state.ready = Some((finished, pages));
            state.running = None;
        }
        if let Some((_, pages)) = state.ready.as_ref().filter(|(ready, _)| ready == &key) {
            return (pages.clone(), false, None);
        }

        // An available worker samples the current view without queuing old views
        let start = if state.running.is_none() {
            let result = Arc::default();
            state.running = Some((key.clone(), Arc::clone(&result)));
            Some(result)
        } else {
            None
        };
        (Pages::default(), true, start)
    });
    if let Some(result) = start {
        let mesh = Arc::clone(&session.mesh);
        let bvh = Arc::clone(&session.bvh);
        let ctx = ctx.clone();
        rayon::spawn(move || {
            let _ = result.set(Arc::new(sample(&key, &mesh, &bvh)));
            ctx.request_repaint();
        });
    }
    (ready, pending)
}

fn sample(key: &CameraKey, mesh: &Mesh, bvh: &Bvh) -> BTreeSet<(u32, u32)> {
    let mut pages = BTreeSet::new();
    let size = Vec2::new(key.size.0 as f32, key.size.1 as f32);
    let [width, height] = key.viewport.map(|side| side.max(1));
    let longest = width.max(height);
    let samples = |side: u32| (u64::from(side) * u64::from(SAMPLES_ACROSS)).div_ceil(u64::from(longest)) as u32;
    let (columns, rows) = (samples(width), samples(height));
    let aspect = width as f32 / height as f32;
    let material = |triangle| mesh.material_of(triangle as usize).unwrap_or(0);
    let visible = |triangle| key.visible.get(&material(triangle)).copied().unwrap_or(true);
    let last = [(key.size.0 >> key.shift).saturating_sub(1), (key.size.1 >> key.shift).saturating_sub(1)];
    let page = |source_texel: f32, axis: usize| ((source_texel as u32 >> key.shift).min(last[axis])) / MATERIAL_CACHE_PAGE;

    for y in 0..rows {
        for x in 0..columns {
            let ndc = Vec2::new(2.0 * (x as f32 + 0.5) / columns as f32 - 1.0, 1.0 - 2.0 * (y as f32 + 0.5) / rows as f32);
            let ray = key.camera.ray(ndc, aspect);
            let Some(hit) = bvh.closest_filtered(ray.origin, ray.dir, f32::MAX, &visible) else { continue };
            if material(hit.tri) != key.material {
                continue;
            }

            if let Some(surface) = surface_at(mesh, hit.tri, hit.u, hit.v)
                && surface.uv.cmpge(Vec2::ZERO).all()
                && surface.uv.cmple(Vec2::ONE).all()
            {
                // Session.mesh has already placed and scaled each UDIM inside the atlas
                let texel = surface.uv * size;
                pages.insert((page(texel.x, 0), page(texel.y, 1)));
            }
        }
    }
    pages
}

#[cfg(test)]
mod tests {
    use super::*;
    use texturecraft_engine::geom::SubMesh;
    use texturecraft_engine::geom::glam::{Vec3, Vec4};

    #[test]
    fn another_visible_piece_occludes_the_active_sets_pages() {
        let triangle = [Vec3::new(-1.0, -1.0, 0.0), Vec3::new(1.0, -1.0, 0.0), Vec3::Y];
        let mesh = Mesh {
            positions: triangle.into_iter().chain(triangle.map(|point| point + Vec3::Z)).collect(),
            normals: vec![Vec3::Z; 6],
            tangents: vec![Vec4::X; 6],
            // The back triangle maps to the right half of the set's atlas
            uvs: vec![Vec2::new(0.5, 1.0), Vec2::ONE, Vec2::new(0.75, 0.0), Vec2::ZERO, Vec2::X, Vec2::Y],
            indices: vec![0, 1, 2, 3, 4, 5],
            submeshes: vec![
                SubMesh { name: "Back".into(), material: 0, start: 0, count: 3 },
                SubMesh { name: "Front".into(), material: 1, start: 3, count: 3 },
            ],
            materials: vec!["Back".into(), "Front".into()],
            ..Default::default()
        };
        let bvh = Bvh::new(&mesh);
        let extent = MATERIAL_CACHE_PAGE * 4;
        let mut key = CameraKey {
            camera: OrbitCamera { ortho: true, pitch: 0.0, ..Default::default() },
            viewport: [600, 600],
            mesh: 0,
            size: (extent, extent),
            shift: 0,
            material: 0,
            visible: BTreeMap::from([(0, true), (1, true)]),
        };

        assert!(sample(&key, &mesh, &bvh).is_empty());

        key.visible.insert(1, false);
        let pages = sample(&key, &mesh, &bvh);

        assert!(!pages.is_empty(), "hiding the front surface reveals the active material");
        assert!(pages.iter().all(|&(column, _)| column >= 2), "visible samples map into the right atlas block");
    }
}
