//! The shared built-in meshes. A project saves a built-in mesh by its id and a custom cage as a mesh with the same triangles in the same order, so the round caps keep the triangle order of saved cages.

pub use craft::mesh_ops::primitives::*;

use craft::mesh_ops::primitives as shared;

use crate::{Mesh, Result};

const CYLINDER_SEGMENTS: usize = 96;
const MATERIAL_BALL_SEGMENTS: usize = 128;

/// The material preview ball on its base
pub fn material_ball() -> Result<Mesh> {
    let mut mesh = shared::material_ball()?;
    order_cap_triangles(&mut mesh, MATERIAL_BALL_SEGMENTS);
    Ok(mesh)
}

/// A capped cylinder along Y
pub fn cylinder(radius: f32, height: f32, segments: usize) -> Mesh {
    let mut mesh = shared::cylinder(radius, height, segments);
    order_cap_triangles(&mut mesh, segments.max(3));
    mesh
}

/// The built-in mesh `id`; `None` for an id that is not built in
pub fn builtin(id: &str) -> Option<Mesh> {
    let mut mesh = shared::builtin(id)?;
    match id {
        "material_ball" | "materialball" | "ball" => order_cap_triangles(&mut mesh, MATERIAL_BALL_SEGMENTS),
        "cylinder" => order_cap_triangles(&mut mesh, CYLINDER_SEGMENTS),
        _ => {}
    }
    Some(mesh)
}

/// Sort the triangles of the two caps, the last `2 * segments` of `mesh`, by the angle from +X toward +Z. The library starts a quarter turn further and goes the other way around; the corners of each triangle already match when `segments` is a multiple of four, as in every built-in mesh
fn order_cap_triangles(mesh: &mut Mesh, segments: usize) {
    let Some(first) = mesh.indices.len().checked_sub(2 * segments * 3) else { return };

    for cap in mesh.indices.get_mut(first..).unwrap_or_default().chunks_exact_mut(segments * 3) {
        let (triangles, _) = cap.as_chunks_mut::<3>();
        triangles.reverse();
        triangles.rotate_left(segments - segments / 4);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cap_triangles_run_from_x_toward_z_like_saved_cages() {
        for (mesh, segments) in
            [(builtin("cylinder").unwrap(), 96), (cylinder(1.0, 2.0, 96), 96), (builtin("material_ball").unwrap(), 128), (material_ball().unwrap(), 128)]
        {
            let caps = mesh.triangle_count() - 2 * segments;
            for cap in 0..2 {
                for step in 0..segments {
                    let corners = mesh.tri(caps + cap * segments + step).unwrap().map(|vertex| mesh.positions[vertex]);
                    let next = (step + 1) % segments;
                    let rim = if cap == 0 { [next, step] } else { [step, next] };
                    for (corner, column) in corners[1..].iter().zip(rim) {
                        let (z, x) = (column as f32 / segments as f32 * std::f32::consts::TAU).sin_cos();
                        let direction = (*corner - corners[0]).normalize();
                        assert!((direction.x - x).abs() < 1e-3 && (direction.z - z).abs() < 1e-3, "cap {cap}, triangle {step}: {direction}");
                    }
                }
            }
            mesh.validate().unwrap();
        }
    }
}
