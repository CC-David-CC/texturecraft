//! Padding of the viewport composite. Uniform UV coverage has no pixels to copy.

use std::collections::BTreeSet;
use std::ops::Deref;
use std::sync::{Arc, OnceLock};

use texturecraft_compose::{Composite, PaddingMaps, SeamPaddingInput, pad_tiles};
use texturecraft_core::{TextureSet, UvPaddingMode};
use texturecraft_geom::{Mesh, NO_TRI, UvGBuffer};
use texturecraft_texel::DilationMap;

use crate::display_seam_geometry::DisplaySeamGeometry;
use crate::session::DISPLAY_PADDING;

/// The viewport's padding map. Reading the dense map explicitly also works for uniform UVs.
pub struct DisplayPadding {
    dense: Arc<OnceLock<PaddingMaps>>,
    size: (u32, u32),
    mixed: Option<Arc<UvGBuffer>>,
    block: (u32, u32),
    seam_geometry: Option<Arc<DisplaySeamGeometry>>,
    #[cfg(not(target_arch = "wasm32"))]
    worker_started: bool,
    /// Set when the worker panicked: the set stops waiting and pads nothing rather than retry the panic
    #[cfg(not(target_arch = "wasm32"))]
    worker_failed: Arc<OnceLock<String>>,
    /// All texels covered or all uncovered. Mixed coverage needs the ordinary dilation map.
    uniform: Option<bool>,
}

impl DisplayPadding {
    pub(crate) fn new(mesh: &Arc<Mesh>, set: &TextureSet, gbuf: &Arc<UvGBuffer>, has_coverage: bool, block: (u32, u32)) -> Self {
        let size = (gbuf.width, gbuf.height);
        let uniform = if !has_coverage {
            Some(false)
        } else if !gbuf.tri.contains(&NO_TRI) {
            Some(true)
        } else {
            None
        };
        let mixed = uniform.is_none().then(|| Arc::clone(gbuf));
        let seam_geometry =
            if mixed.is_some() && set.uv_padding == UvPaddingMode::Space3d { DisplaySeamGeometry::new(mesh, set.material).map(Arc::new) } else { None };

        Self {
            dense: Arc::default(),
            size,
            mixed,
            block,
            seam_geometry,
            #[cfg(not(target_arch = "wasm32"))]
            worker_started: false,
            #[cfg(not(target_arch = "wasm32"))]
            worker_failed: Arc::default(),
            uniform,
        }
    }

    pub(crate) fn apply_to_tiles(&self, output: &mut Composite, tiles: &[(u32, u32)]) -> BTreeSet<(u32, u32)> {
        if self.uniform.is_some() { BTreeSet::new() } else { pad_tiles(output, self.maps(), tiles) }
    }

    /// The same nearest covered source as the dense map, without constructing it for one pick.
    pub(crate) fn source_for_sample(&self, across_seams: bool, x: u32, y: u32) -> Option<(u32, u32)> {
        if let Some(dense) = self.dense.get() {
            return dense.source(across_seams, x, y);
        }

        let gbuf = self.mixed.as_ref()?;
        if across_seams && self.seam_geometry.is_some() {
            return self.maps().source(true, x, y);
        }

        let bounds = |pos: u32, size: u32, block: u32| {
            let block = if block == 0 { u32::MAX } else { block };
            let start = pos / block * block;
            let last = start.saturating_add(block - 1).min(size - 1);
            pos.saturating_sub(DISPLAY_PADDING).max(start)..=pos.saturating_add(DISPLAY_PADDING).min(last)
        };
        let columns = bounds(x, self.size.0, self.block.0);
        bounds(y, self.size.1, self.block.1)
            .flat_map(|sy| columns.clone().map(move |sx| (sx, sy)))
            .filter(|&(sx, sy)| gbuf.tri[(sy * gbuf.width + sx) as usize] != NO_TRI)
            .min_by_key(|&(sx, sy)| (sx.abs_diff(x).max(sy.abs_diff(y)), sy, sx))
    }

    /// Whether the set pads across UV seams: its atlas has uncovered texels and its padding is 3D.
    pub fn needs_seam_padding(&self) -> bool {
        self.seam_geometry.is_some()
    }

    /// The padding texels that continue across a seam, with their sources (`PaddingMaps::crossed`),
    /// once the dense map exists; None before then, without waiting for it, or without seam padding
    pub fn seam_crossings(&self) -> Option<Arc<Vec<(u32, u32)>>> {
        self.seam_geometry.as_ref()?;
        self.dense.get().map(|maps| Arc::clone(&maps.crossed))
    }

    /// Whether every texel has a surface sample and the display needs no padding.
    pub fn fully_covered(&self) -> bool {
        self.uniform == Some(true)
    }

    /// Share the UV coverage so GPU display can calculate padding without the CPU map.
    pub fn mixed_coverage(&self) -> Option<Arc<UvGBuffer>> {
        self.mixed.clone()
    }

    /// Whether applying CPU viewport padding can proceed without waiting for the dense map.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn is_ready(&self) -> bool {
        self.mixed.is_none() || self.dense.get().is_some() || self.worker_failed.get().is_some()
    }

    /// Whether the dense map is being built on a worker
    #[cfg(not(target_arch = "wasm32"))]
    pub fn is_building(&self) -> bool {
        self.worker_started && !self.is_ready()
    }

    /// Whether any padding map is being built on a worker, also one of a padding that was replaced
    /// meanwhile and keeps its memory until the worker ends: one map builds at a time
    #[cfg(not(target_arch = "wasm32"))]
    pub fn any_building() -> bool {
        crate::worker_admission::WorkerAdmission::any_running()
    }

    /// Why the worker failed, for the session log, when it did
    #[cfg(not(target_arch = "wasm32"))]
    pub fn worker_error(&self) -> Option<&str> {
        self.worker_failed.get().map(String::as_str)
    }

    /// Start the dense CPU fallback on a worker so the viewport can keep drawing.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn prepare_on_worker(&mut self) {
        self.spawn_dense(mixed_sources);
    }

    /// Run `build` on a rayon worker under `catch_unwind` (a panic would abort the process): a panic
    /// is printed, kept for `worker_error` and marks the job failed, so the set stops waiting and `maps` pads nothing.
    #[cfg(not(target_arch = "wasm32"))]
    fn spawn_dense(&mut self, build: fn(&UvGBuffer, (u32, u32), Option<&DisplaySeamGeometry>) -> PaddingMaps) {
        if self.worker_started || self.is_ready() {
            return;
        }

        let Some(gbuf) = self.mixed.as_ref() else { return };
        let (gbuf, dense, block) = (Arc::downgrade(gbuf), Arc::downgrade(&self.dense), self.block);
        let seam_geometry = self.seam_geometry.as_ref().map(Arc::downgrade);
        let failed = Arc::clone(&self.worker_failed);
        self.worker_started = true;
        let admission = crate::worker_admission::WorkerAdmission::admit();
        rayon::spawn(move || {
            let _admission = admission;
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let (Some(dense), Some(gbuf)) = (dense.upgrade(), gbuf.upgrade()) else { return };
                let seam_geometry = seam_geometry.and_then(|geometry| geometry.upgrade());
                dense.get_or_init(|| build(&gbuf, block, seam_geometry.as_deref()));
            }));
            if let Err(payload) = outcome {
                let reason = payload.downcast_ref::<&str>().map(|reason| reason.to_string()).or_else(|| payload.downcast_ref::<String>().cloned());
                let message =
                    format!("the viewport padding map failed to build, so the display goes unpadded: {}", reason.unwrap_or_else(|| "unknown panic".into()));
                eprintln!("{message}");
                let _ = failed.set(message);
            }
        });
    }

    pub(crate) fn bytes(&self) -> usize {
        self.dense.get().map_or(0, PaddingMaps::bytes)
    }

    pub(crate) fn maps(&self) -> &PaddingMaps {
        self.dense.get_or_init(|| {
            #[cfg(not(target_arch = "wasm32"))]
            if self.worker_failed.get().is_some() {
                let (width, height) = self.size;
                return PaddingMaps::from_flat(DilationMap { width, height, src: vec![texturecraft_texel::dilate::NONE; width as usize * height as usize] });
            }

            if let Some(gbuf) = &self.mixed {
                return mixed_sources(gbuf, self.block, self.seam_geometry.as_deref());
            }

            let (width, height) = self.size;
            let texel_count = width as usize * height as usize;
            let src = if self.uniform == Some(true) { (0..texel_count as u32).collect() } else { vec![texturecraft_texel::dilate::NONE; texel_count] };
            PaddingMaps::from_flat(DilationMap { width, height, src })
        })
    }
}

impl Deref for DisplayPadding {
    type Target = DilationMap;

    fn deref(&self) -> &Self::Target {
        &self.maps().flat
    }
}

fn mixed_sources(gbuf: &UvGBuffer, block: (u32, u32), seam_geometry: Option<&DisplaySeamGeometry>) -> PaddingMaps {
    let seams = seam_geometry.map(|geometry| SeamPaddingInput::with_material_seams(&geometry.mesh, geometry.material, &gbuf.tri, &geometry.seams));
    let mode = if seams.is_some() { UvPaddingMode::Space3d } else { UvPaddingMode::Space2d };
    PaddingMaps::new(mode, &gbuf.coverage_mask(), (gbuf.width, gbuf.height), Some(DISPLAY_PADDING), block, seams.as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// A padding map whose coverage is mixed, so the dense map is built on a worker
    fn mixed_padding() -> DisplayPadding {
        let mesh = Arc::new(texturecraft_geom::primitives::sphere(1.0, 8, 4));
        let set = TextureSet::new("t", 0, 64);
        let mut gbuf = UvGBuffer::new(&mesh, 0, 64, 64).unwrap();

        // Uncover the first texel so the coverage is mixed whatever the sphere's UVs cover
        gbuf.tri[0] = NO_TRI;
        let gbuf = Arc::new(gbuf);
        assert!(gbuf.tri.contains(&NO_TRI) && gbuf.tri.iter().any(|&tri| tri != NO_TRI), "the sphere's atlas has covered and uncovered texels");
        DisplayPadding::new(&mesh, &set, &gbuf, true, (64, 64))
    }

    /// A map builder that panics, as hostile coverage data might make the real one do
    fn panicking_build(_: &UvGBuffer, _: (u32, u32), _: Option<&DisplaySeamGeometry>) -> PaddingMaps {
        panic!("injected failure")
    }

    /// A padding replaced while its map builds (another UV padding mode, a resized set) leaves
    /// the worker running: it still counts, so no second map starts beside it
    #[test]
    fn a_replaced_padding_keeps_its_worker_counted() {
        let worker = rayon::ThreadPoolBuilder::new().num_threads(1).build().unwrap();

        // The worker runs nothing until the closure returns
        worker.install(|| {
            let mut padding = mixed_padding();
            padding.prepare_on_worker();
            drop(padding);

            assert!(DisplayPadding::any_building());
        });
    }

    /// A panic on the worker must not abort the process or leave the set waiting forever: the
    /// set becomes ready, `worker_error` says why, and the map pads nothing
    #[test]
    fn a_panicking_worker_makes_the_set_ready_with_no_padding() {
        let mut padding = mixed_padding();
        assert!(!padding.is_ready());

        padding.spawn_dense(panicking_build);
        let deadline = Instant::now() + Duration::from_secs(30);
        while !padding.is_ready() {
            assert!(Instant::now() < deadline, "the set stayed waiting after the worker panicked");
            std::thread::sleep(Duration::from_millis(5));
        }

        assert!(padding.worker_error().is_some_and(|reason| reason.contains("injected failure")));
        let uncovered = padding.mixed_coverage().and_then(|gbuf| (0..gbuf.tri.len()).find(|&index| gbuf.tri[index] == NO_TRI)).unwrap_or(0) as u32;
        assert_eq!(padding.maps().source(false, uncovered % 64, uncovered / 64), None, "no padding after the failure");
    }
}
