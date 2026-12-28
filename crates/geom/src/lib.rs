//! # texturecraft-geom
//!
//! Geometry for TextureCraft. The shared craft-mesh-ops library provides the [`Mesh`] type with
//! normals and MikkTSpace tangents, built-in [`primitives`] (material ball, sphere, cube, …), the
//! UV-space [`UvGBuffer`] that maps texels to surface points, and the [`OrbitCamera`]. This crate
//! adds the [`Bvh`] for ray casts and box queries, the automatic UV [`unwrap`], and UV seams.
#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod bvh;
pub mod triangle_partition;
pub mod unwrap;
mod uv_seam;
mod uv_seam_side;

pub use bvh::{Bvh, Hit};
pub use craft::mesh_ops::{
    BaseColor, GBufferLimits, GeomError, MAX_NUMBERED_TRIANGLES, Mesh, NO_TRI, OrbitCamera, Ray, Result, SubMesh, Surface, UvGBuffer, UvMapOptions, camera,
    gbuffer, mesh, primitives, surface_at,
};
pub use glam;
pub use triangle_partition::TrianglePartition;
pub use uv_seam::UvSeam;
pub use uv_seam_side::UvSeamSide;
