#[cfg(not(target_arch = "wasm32"))]
use std::collections::BTreeSet;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::Arc;

#[cfg(not(target_arch = "wasm32"))]
use texturecraft_engine::geom::glam::Vec2;

/// Hints change the order of pending GPU material pages, without changing cache validity. One is built per pass by
/// `PendingSync::finish`, after both views took their input.
#[derive(Default)]
pub(crate) struct MaterialPriority {
    /// The texture point under the pointer in either view.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) hover_uv: Option<Vec2>,
    /// The pages the 3D camera sees, from the last finished sample.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) camera_tiles: Arc<BTreeSet<(u32, u32)>>,
    /// A sample of the current camera is still running, so the viewport keeps waking.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) camera_pending: bool,
}

#[cfg(not(target_arch = "wasm32"))]
mod camera;
#[cfg(not(target_arch = "wasm32"))]
pub(super) use camera::camera_tiles;
