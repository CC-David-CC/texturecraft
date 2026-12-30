#![recursion_limit = "256"]

//! # texturecraft-render
//!
//! The wgpu viewport renderer: metal/roughness or specular/glossiness PBR with image-based
//! lighting (procedural environments or imported HDR images, prefiltered on the CPU in [`ibl`]),
//! height-to-normal, optional parallax occlusion, 4× MSAA plus idle temporal accumulation, channel / mesh-map / UV
//! checker debug views, the 2D UV view, a linear HDR scene with a post pass (exposure, Linear /
//! ACES tone mapping, bloom, sharpen, vignette, grain), key-light shadow maps, a 3D wireframe
//! overlay, and a [`headless`] device for renders
//! without a window. No UI toolkit dependency; the egui shell drives it through
//! [`Renderer::prepare`] and [`Renderer::blit`]. Fragment passes only, so it runs on WebGPU and
//! WebGL2 too. Rendering mode's path tracer runs on the CPU ([`trace`]) or, where compute shaders
//! exist (not WebGL2), on the GPU ([`gpu_trace`]).
// `unsafe` only in `pipeline_cache` (AGENTS.md): wgpu's pipeline cache constructor is unsafe
#![deny(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod bake_overlay;
pub mod bake_visualization;
pub mod buffer_init;
mod cached_pipelines;
pub mod cage_geometry;
mod cage_gpu;
mod compile_queue;
pub mod displace;
#[cfg(not(target_arch = "wasm32"))]
mod gpu_alpha;
pub mod gpu_aux_view;
#[cfg(not(target_arch = "wasm32"))]
pub mod gpu_bake;
#[cfg(not(target_arch = "wasm32"))]
pub mod gpu_brush;
pub mod gpu_composite;
mod gpu_curvature;
#[cfg(not(target_arch = "wasm32"))]
pub mod gpu_eye_depth;
pub mod gpu_flatten;
mod gpu_image_source;
pub mod gpu_memory;
mod gpu_neighbourhood;
#[cfg(not(target_arch = "wasm32"))]
pub mod gpu_orm_export;
#[cfg(not(target_arch = "wasm32"))]
pub mod gpu_preview;
pub mod gpu_quick_mask;
#[cfg(not(target_arch = "wasm32"))]
pub mod gpu_resize;
pub mod gpu_stencil;
mod gpu_tile_pattern;
pub mod gpu_trace;
#[cfg(not(target_arch = "wasm32"))]
pub mod headless;
mod high_poly_gpu;
pub mod ibl;
pub mod material_underlay;
pub mod mesh_maps;
mod mips_dirty;
mod missing_seam_gpu;
pub mod neutral_material;
pub mod overlay_quad;
mod paint_window;
#[cfg(not(target_arch = "wasm32"))]
pub mod pipeline_cache;
mod pipeline_compile_progress;
pub mod pipeline_compiles;
pub mod readback;
pub mod renderer;
pub mod set_highlight;
mod subdivide;
pub mod trace;

pub use bake_overlay::BakeOverlay;
pub use bake_visualization::BakeVisualization;
pub use buffer_init::BufferInit;
pub use cage_geometry::CageGeometry;
pub use neutral_material::NeutralMaterial;
pub use overlay_quad::OverlayQuad;
pub use pipeline_compile_progress::PipelineCompileProgress;
pub use pipeline_compiles::PipelineCompiles;
pub use renderer::{
    COLOR_FORMAT, DEFAULT_BACKGROUND, Frame, MSAA, Renderer, Shade, UV_VIEW_MAX_ZOOM, UV_VIEW_MIN_ZOOM, ViewKind, aux_extent, set_shift, uv_view_scale,
};
pub use set_highlight::SetHighlight;
pub use wgpu;

/// Request the adapter's full limits so the compositor can size bands and working buffers for the device.
pub fn device_limits(adapter: &wgpu::Adapter) -> wgpu::Limits {
    adapter.limits()
}
