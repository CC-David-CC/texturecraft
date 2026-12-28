//! # texturecraft-geom
//!
//! Geometry for TextureCraft. The shared craft-mesh-ops library provides the [`Mesh`] type with
//! normals and MikkTSpace tangents, built-in [`primitives`] (material ball, sphere, cube, …), the
//! UV-space [`UvGBuffer`] that maps texels to surface points, and the [`OrbitCamera`]. This crate
//! adds the [`Bvh`] for ray casts and box queries, the automatic UV [`unwrap`], and UV seams.
#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod bvh;
pub mod primitives;
pub mod triangle_partition;
pub mod unwrap;
mod uv_seam;
mod uv_seam_side;

pub use bvh::{Bvh, Hit};
pub use craft::mesh_ops::{
    BaseColor, GBufferLimits, GeomError, MAX_NUMBERED_TRIANGLES, Mesh, NO_TRI, OrbitCamera, Ray, Result, SubMesh, Surface, UvGBuffer, UvMapOptions, camera,
    gbuffer, mesh, surface_at,
};
pub use glam;
pub use triangle_partition::TrianglePartition;
pub use uv_seam::UvSeam;
pub use uv_seam_side::UvSeamSide;

/// The texel under `uv` in a `width` by `height` texture. A surface point on the far edge, such as the seam of a sphere, belongs to the last texel; a point off the texture takes the nearest one
pub fn texel_at(uv: glam::Vec2, (width, height): (u32, u32)) -> (u32, u32) {
    let texel = |position: f32, extent: u32| ((position * extent as f32) as u32).min(extent.saturating_sub(1));
    (texel(uv.x, width), texel(uv.y, height))
}

/// Builds a UV G-buffer without the default resource limits, preserving invalid-size errors.
pub fn build_uv_gbuffer(mesh: &Mesh, material: usize, width: u32, height: u32) -> Result<UvGBuffer> {
    UvGBuffer::with_limits(mesh, material, width, height, GBufferLimits::UNLIMITED).map_err(|error| match error {
        // The shared G-buffer wraps try_reserve errors in Invalid
        GeomError::Invalid(message) if message.starts_with("G-buffer ") && message.ends_with("the memory allocator returned an error") => {
            GeomError::OutOfMemory("UV G-buffer")
        }
        other => other,
    })
}

#[cfg(test)]
mod tests {
    use super::{glam::Vec2, texel_at};

    #[test]
    fn a_point_on_the_far_edge_belongs_to_the_last_texel() {
        assert_eq!(texel_at(Vec2::ZERO, (4, 2)), (0, 0));
        assert_eq!(texel_at(Vec2::new(0.25, 0.5), (4, 2)), (1, 1));
        assert_eq!(texel_at(Vec2::ONE, (4, 2)), (3, 1));
        assert_eq!(texel_at(Vec2::new(-0.1, 1.5), (4, 2)), (0, 1));
    }
}
