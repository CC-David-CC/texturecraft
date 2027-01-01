//! Composite pipelines compiling on worker threads: how far the current round is, for the
//! viewport's notice, and the app's pipeline cache on disk they read from and add to.

mod device_pipelines;
pub(crate) use device_pipelines::DevicePipelines;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::Weak;
use std::sync::{Arc, Mutex, PoisonError};

use crate::PipelineCompileProgress;
#[cfg(not(target_arch = "wasm32"))]
use crate::pipeline_cache::DiskPipelineCache;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) type CacheSizeChanged = dyn Fn() + Send + Sync;

/// Shared by the renderer, its compositor's workers and the UI (`Renderer::pipeline_compiles`).
#[derive(Default)]
pub struct PipelineCompiles {
    /// Pipelines finished and started in the current round. A round lasts while any started one
    /// has not finished, so its total stays put as more start; the next start after it begins anew.
    round: Mutex<PipelineCompileProgress>,
    device: Arc<DevicePipelines>,
}

impl PipelineCompiles {
    pub(crate) fn accepts_device(&self, device: &wgpu::Device) -> bool {
        self.device.owner.get_or_init(|| device.clone()) == device
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn for_previews(&self) -> Self {
        Self { device: self.device.clone(), round: Mutex::default() }
    }

    pub(crate) fn device_pipelines(&self) -> &DevicePipelines {
        &self.device
    }

    /// A pipeline starts compiling
    pub fn start(&self) {
        let mut round = self.round.lock().unwrap_or_else(PoisonError::into_inner);
        if round.done == round.total {
            *round = PipelineCompileProgress { round_id: round.round_id.wrapping_add(1), ..Default::default() };
        }

        round.total += 1;
    }

    /// A pipeline finished compiling (or failed to); true when that ends the round
    pub fn finish(&self) -> bool {
        let mut round = self.round.lock().unwrap_or_else(PoisonError::into_inner);
        round.done = (round.done + 1).min(round.total);
        round.done == round.total
    }

    /// While pipelines compile: how many of the round are done, and how many it has
    pub fn progress(&self) -> Option<PipelineCompileProgress> {
        let round = *self.round.lock().unwrap_or_else(PoisonError::into_inner);
        (round.done < round.total).then_some(round)
    }

    /// Read and keep the composite pipelines in a file in `folder` for this device, its driver
    /// and `app_version` (Vulkan; elsewhere nothing changes). False when the device keeps no
    /// pipeline cache or one is already open.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn open_cache(&self, device: &wgpu::Device, folder: &std::path::Path, app_version: &str) -> bool {
        if self.device.disk.get().is_some() {
            return false;
        }

        if !self.accepts_device(device) {
            return false;
        }

        let Some(cache) = DiskPipelineCache::open(device, folder, app_version) else { return false };
        crate::cached_pipelines::register(&self.device, cache)
    }

    /// Called by the viewport owner at native shutdown, before saving the final cache.
    /// Preview renderers share this device's workers and must leave them running.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn shutdown_workers(&self) {
        self.device.queue.shutdown();
    }

    /// Write the cache file now when pipelines compiled since it was last written (at exit; the
    /// compile queue saves in the background). A failed write is logged: the next start compiles
    /// as without it.
    pub fn save(&self) {
        #[cfg(not(target_arch = "wasm32"))]
        self.device.save_disk();
    }

    /// Register the wakeup for background changes to cache usage. Only the first registration is used.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn on_cache_size_changed(&self, notify: impl Fn() + Send + Sync + 'static) {
        let _ = self.device.cache_size_changed.set(Arc::new(notify));
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn cache_size_observer(&self) -> Option<Weak<CacheSizeChanged>> {
        self.device.cache_size_changed.get().map(Arc::downgrade)
    }

    /// Last known size of this adapter's pipeline cache file, without reading the file or driver.
    pub fn persisted_cache_bytes(&self) -> Option<u64> {
        #[cfg(not(target_arch = "wasm32"))]
        return self.device.disk.get().and_then(DiskPipelineCache::persisted_bytes);

        #[cfg(target_arch = "wasm32")]
        None
    }

    /// Write the cache file in the background once no compile is queued
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn schedule_save(&self) {
        self.device.schedule_save();
    }

    /// The cache new pipelines compile with
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn cache(&self) -> Option<&wgpu::PipelineCache> {
        self.device.disk.get().map(|disk| &disk.cache)
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn cache(&self) -> Option<&wgpu::PipelineCache> {
        None
    }

    /// A pipeline compiled with the cache: a background save writes it soon
    pub(crate) fn compiled(&self) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(disk) = self.device.disk.get() {
            disk.mark_changed();
            self.device.schedule_save();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::PipelineCompiles;

    /// The count runs over one round: pipelines starting while others compile join it, and the
    /// first start after it ends begins a new one
    #[test]
    fn the_progress_counts_one_round_and_restarts_after_it() {
        let compiles = PipelineCompiles::default();
        assert_eq!(compiles.progress(), None);
        compiles.start();
        compiles.start();
        assert!(!compiles.finish());
        compiles.start();
        let first = compiles.progress().unwrap();
        assert_eq!((first.done, first.total), (1, 3), "a start during the round joins it");

        assert!(!compiles.finish());
        assert!(compiles.finish(), "the last one ends the round");
        assert_eq!(compiles.progress(), None);

        compiles.start();
        let next = compiles.progress().unwrap();
        assert_eq!((next.done, next.total), (0, 1), "the next start begins a new round");
        assert_ne!(next.round_id, first.round_id);
    }
}
