//! # texturecraft-paint
//!
//! The brush engine. A [`Stroke`] turns pointer samples into world-space [`Stamp`]s (picking,
//! lazy mouse, spacing along the surface, jitter, symmetry); [`raster::rasterize`] accumulates
//! them into a texture-space stroke alpha over the UV G-buffer, hiding surfaces the camera can't
//! see ([`EyeDepth`]); [`commit`] blends the finished stroke into layer pixels. Clone and smudge
//! strokes carry channel values ([`pickup`]) instead of painting the tool's material.
//! [`path`] samples the Path tool's curves and lasso coverage. [`alphas`] is the built-in
//! library of procedural brush alphas and [`presets`] the built-in
//! brush presets; [`text`] draws text for text alphas and decals.
#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

mod alpha_control;
mod alpha_option;
pub mod alpha_params;
pub mod alphas;
pub mod brush;
pub mod commit;
pub mod path;
pub mod pickup;
pub mod presets;
pub mod raster;
mod stamp_blending;
pub mod stamp_source;
pub mod stroke;
pub mod text;
pub mod visibility;

pub use alpha_params::AlphaParams;
pub use brush::{Alignment, BrushAlpha, BrushSettings, FULL_TURN_DEGREES, MAX_RADIAL_COPIES, Shape, StampBlending, Symmetry, image_alpha};
pub use commit::{CommitSource, Staging, TexelFn, commit_coverage, commit_layer, commit_mask};
pub use path::{Lasso, spline, spline_segments, spline_segments_3d_stream, spline_segments_stream, spline_segments_with_corners, spline_with_corners};
pub use pickup::{CloneSource, PICKUP_SOURCE_REFUSED, Pickup, PickupMode, SmudgeLane, SmudgeSource};
pub use raster::{
    RasterCtx, StrokeCanvas, UvStamp, fill_coverage, fill_coverage_surfaces, fill_triangle_surfaces, fill_triangles, non_owner_covers, rasterize, rasterize_uv,
    rasterize_uv_smudge,
};
pub use stamp_source::StampSource;
pub use stroke::{PickCtx, Stamp, Stroke, SurfaceHit, nearest_surface_filtered, pick, pick_filtered};
pub use visibility::{DepthRaster, EyeDepth, screen_point};
