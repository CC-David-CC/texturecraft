use std::collections::BTreeSet;
use std::hash::{DefaultHasher, Hasher};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use super::{create, file_name};

const SNAPSHOT_MAGIC: &[u8] = b"TCPC\x02";
const UNINDEXED_SNAPSHOT_MAGIC: &[u8] = b"TCPC\x01";

pub(crate) struct DiskPipelineCache {
    pub(crate) cache: wgpu::PipelineCache,
    path: PathBuf,
    /// Pipeline keys compiled into the aggregate, loaded with the same snapshot
    aggregate_keys: Mutex<BTreeSet<u64>>,
    /// Pipelines compiled since the file was last written
    unsaved: AtomicBool,
    save_lock: Mutex<()>,
    /// Only the holder may replace the aggregate snapshot
    writer: Option<std::fs::File>,
    /// Size of the aggregate file as last loaded or written
    persisted_bytes: AtomicU64,
}

impl DiskPipelineCache {
    /// The cache for `device` from its file in `folder`, when the device keeps pipeline caches. A
    /// missing file, or one the device rejects (damaged, from another adapter or driver), starts
    /// an empty cache: pipelines then compile as without one.
    pub(crate) fn open(device: &wgpu::Device, folder: &Path, app_version: &str) -> Option<Self> {
        if !device.features().contains(wgpu::Features::PIPELINE_CACHE) {
            return None;
        }

        let path = folder.join(file_name(&device.adapter_info(), app_version)?);
        let writer = std::fs::create_dir_all(folder).ok().and_then(|()| Self::lock_file(&path).ok()).filter(|file| file.try_lock().is_ok());
        let file = std::fs::read(&path).ok();
        let mut aggregate_keys = BTreeSet::new();
        let mut loaded_bytes = 0;
        let cache = file
            .as_deref()
            .and_then(|file| {
                let (keys, data) = Self::snapshot(file)?;
                let cache = Self::load(device, &path, data)?;
                aggregate_keys.extend(keys.as_chunks::<8>().0.iter().copied().map(u64::from_le_bytes));
                loaded_bytes = file.len() as u64;
                Some(cache)
            })
            .unwrap_or_else(|| create(device, None));

        Some(Self {
            cache,
            path,
            aggregate_keys: Mutex::new(aggregate_keys),
            unsaved: AtomicBool::new(false),
            save_lock: Mutex::new(()),
            writer,
            persisted_bytes: AtomicU64::new(loaded_bytes),
        })
    }

    fn lock_file(path: &Path) -> io::Result<std::fs::File> {
        std::fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(path.with_extension("lock"))
    }

    fn load(device: &wgpu::Device, path: &Path, data: &[u8]) -> Option<wgpu::PipelineCache> {
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let cache = create(device, Some(data));
        match pollster::block_on(scope.pop()) {
            None => Some(cache),
            Some(error) => {
                log::info!("the pipeline cache {} does not fit this GPU and starts empty: {error}", path.display());
                None
            }
        }
    }

    fn part_path(&self, key: u64) -> PathBuf {
        self.path.with_extension("parts").join(format!("{key:016x}.bin"))
    }

    fn load_part(device: &wgpu::Device, path: &Path) -> Option<wgpu::PipelineCache> {
        let file = std::fs::read(path).ok()?;
        let (_, data) = Self::snapshot(&file)?;
        Self::load(device, path, data)
    }

    /// The aggregate serves known variants without filesystem access. Overlapping sessions
    /// persist new variants independently, so each supplemental file contains one pipeline.
    pub(crate) fn build<T>(&self, device: &wgpu::Device, key: u64, record: impl FnOnce(), build: impl FnOnce(&wgpu::PipelineCache) -> T) -> T {
        if self.aggregate_keys.lock().unwrap_or_else(PoisonError::into_inner).contains(&key) {
            return build(&self.cache);
        }

        let path = self.part_path(key);
        if let Some(cache) = Self::load_part(device, &path) {
            return build(&cache);
        }

        if self.writer.is_some() {
            let pipeline = build(&self.cache);
            record();
            return pipeline;
        }

        // A peer saving this variant must never block the viewport
        let lock = path.parent().and_then(|parts| std::fs::create_dir_all(parts).ok()).and_then(|()| Self::lock_file(&path).ok());
        let Some(_lock) = lock.filter(|file| file.try_lock().is_ok()) else { return build(&self.cache) };
        if let Some(cache) = Self::load_part(device, &path) {
            return build(&cache);
        }

        let cache = create(device, None);
        let empty = cache.get_data();
        let pipeline = build(&cache);
        if let Some(data) = cache.get_data()
            && empty.as_ref() != Some(&data)
            && let Err(error) = Self::write_snapshot(&path, &BTreeSet::new(), &data)
        {
            log::warn!("the GPU pass cache could not be saved: {error}");
        }
        pipeline
    }

    pub(super) fn record_key(&self, key: u64) {
        if self.aggregate_keys.lock().unwrap_or_else(PoisonError::into_inner).insert(key) {
            self.mark_changed();
        }
    }

    /// The last file size read or successfully written, including the snapshot header.
    pub(crate) fn persisted_bytes(&self) -> Option<u64> {
        let size = self.persisted_bytes.load(Ordering::Relaxed);
        (size != 0).then_some(size)
    }

    /// A pipeline compiled with the cache: the next save writes the file
    pub(crate) fn mark_changed(&self) {
        self.unsaved.store(true, Ordering::Release);
    }

    /// Whether this process writes the file and pipelines compiled since the last write
    pub(crate) fn unsaved(&self) -> bool {
        self.writer.is_some() && self.unsaved.load(Ordering::Acquire)
    }

    /// Write what the driver holds now, when pipelines compiled since the last write. The file is
    /// replaced in one step. Returns whether the persisted file size changed.
    pub(crate) fn save(&self) -> io::Result<bool> {
        // Keep publication ordered with snapshots when workers and shutdown save concurrently
        let _saving = self.save_lock.lock().unwrap_or_else(PoisonError::into_inner);
        if self.writer.is_none() || !self.unsaved.swap(false, Ordering::AcqRel) {
            return Ok(false);
        }

        // Capture the keys before the driver data so each advertised pipeline has already compiled
        let keys = self.aggregate_keys.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let Some(data) = self.cache.get_data() else {
            self.mark_changed();
            return Ok(false);
        };

        let bytes = match Self::write_snapshot(&self.path, &keys, &data) {
            Ok(bytes) => bytes,
            Err(error) => {
                self.mark_changed();
                return Err(error);
            }
        };

        Ok(self.persisted_bytes.swap(bytes, Ordering::Relaxed) != bytes)
    }

    fn snapshot_checksum(key_bytes_len: &[u8; 8], keys: &[u8], payload: &[u8]) -> [u8; 8] {
        let mut checksum = DefaultHasher::new();
        checksum.write(key_bytes_len);
        checksum.write(keys);
        checksum.write(payload);
        checksum.finish().to_le_bytes()
    }

    fn snapshot(file: &[u8]) -> Option<(&[u8], &[u8])> {
        if let Some(body) = file.strip_prefix(UNINDEXED_SNAPSHOT_MAGIC) {
            let (checksum, payload) = body.split_first_chunk::<8>()?;
            let mut actual = DefaultHasher::new();
            actual.write(payload);
            return (*checksum == actual.finish().to_le_bytes()).then_some((&[], payload));
        }

        let (checksum, body) = file.strip_prefix(SNAPSHOT_MAGIC)?.split_first_chunk::<8>()?;
        let (key_bytes_len, body) = body.split_first_chunk::<8>()?;
        let len = usize::try_from(u64::from_le_bytes(*key_bytes_len)).ok()?;
        let (keys, payload) = body.split_at_checked(len)?;

        (len.is_multiple_of(8) && *checksum == Self::snapshot_checksum(key_bytes_len, keys, payload)).then_some((keys, payload))
    }

    #[cfg(test)]
    pub(crate) fn snapshot_matches(path: &Path, expected: &[u8]) -> bool {
        std::fs::read(path).is_ok_and(|file| Self::snapshot(&file).is_some_and(|(_, payload)| payload == expected))
    }

    /// Writes the file and returns its size
    fn write_snapshot(path: &Path, keys: &BTreeSet<u64>, snapshot: &[u8]) -> io::Result<u64> {
        let folder = path.parent().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "pipeline cache path has no directory"))?;
        std::fs::create_dir_all(folder)?;

        let keys: Vec<u8> = keys.iter().flat_map(|key| key.to_le_bytes()).collect();
        let key_bytes_len = (keys.len() as u64).to_le_bytes();
        let mut temporary = tempfile::NamedTempFile::new_in(folder)?;
        temporary.write_all(SNAPSHOT_MAGIC)?;
        temporary.write_all(&Self::snapshot_checksum(&key_bytes_len, &keys, snapshot))?;
        temporary.write_all(&key_bytes_len)?;
        temporary.write_all(&keys)?;
        temporary.write_all(snapshot)?;
        temporary.persist(path)?;

        Ok((SNAPSHOT_MAGIC.len() + 2 * size_of::<u64>() + keys.len() + snapshot.len()) as u64)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{DiskPipelineCache, file_name};

    #[test]
    fn a_snapshot_with_a_changed_payload_is_rejected_before_creation() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("snapshot");
        let payload = b"test header and payload";
        let keys = BTreeSet::from([11]);
        DiskPipelineCache::write_snapshot(&path, &keys, payload).unwrap();

        let mut snapshot = std::fs::read(&path).unwrap();
        assert_eq!(DiskPipelineCache::snapshot(&snapshot), Some((11_u64.to_le_bytes().as_slice(), payload.as_slice())));

        // A damaged index cannot claim that the driver snapshot contains another variant
        let key_start = super::SNAPSHOT_MAGIC.len() + 16;
        snapshot[key_start] ^= 1;
        assert_eq!(DiskPipelineCache::snapshot(&snapshot), None);
        snapshot[key_start] ^= 1;

        // Change only the final payload byte so the headers and file length still match
        *snapshot.last_mut().unwrap() ^= 1;

        assert_eq!(DiskPipelineCache::snapshot(&snapshot), None, "damaged payload must not reach wgpu");
        assert_eq!(DiskPipelineCache::snapshot(payload), None, "legacy snapshots lack an integrity prefix");
        assert_eq!(DiskPipelineCache::snapshot(super::SNAPSHOT_MAGIC), None, "truncated integrity prefix");
    }

    #[test]
    fn an_earlier_snapshot_of_the_same_size_is_not_ready() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("snapshot");
        let expected = b"prepare";
        DiskPipelineCache::write_snapshot(&path, &BTreeSet::new(), b"compose").unwrap();

        assert!(!DiskPipelineCache::snapshot_matches(&path, expected), "an earlier round must not satisfy the wait");

        DiskPipelineCache::write_snapshot(&path, &BTreeSet::new(), expected).unwrap();

        assert!(DiskPipelineCache::snapshot_matches(&path, expected));
    }

    fn info(vendor: u32, device: u32, driver: &str, version: &str) -> wgpu::AdapterInfo {
        wgpu::AdapterInfo {
            vendor,
            device,
            driver: driver.into(),
            driver_info: version.into(),
            ..wgpu::AdapterInfo::new(wgpu::DeviceType::DiscreteGpu, wgpu::Backend::Vulkan)
        }
    }

    /// Each adapter, driver version and app version gets a file of its own; backends without a
    /// pipeline cache in wgpu get none.
    #[test]
    fn the_cache_file_differs_per_adapter_driver_and_app_version() {
        let base = file_name(&info(0x10de, 0x2684, "NVIDIA", "580.95.05"), "0.5.0");
        assert!(base.is_some());
        for other in [
            file_name(&info(0x10de, 0x2704, "NVIDIA", "580.95.05"), "0.5.0"),
            file_name(&info(0x10de, 0x2684, "NVIDIA", "590.10"), "0.5.0"),
            file_name(&info(0x10de, 0x2684, "NVIDIA", "580.95.05"), "0.5.1"),
        ] {
            assert!(other.is_some() && other != base, "{other:?} must differ from {base:?}");
        }

        let parenthesized = file_name(&info(1, 2, "Mesa", "1.0 (OEM)"), "test");
        let bracketed = file_name(&info(1, 2, "Mesa", "1.0 [OEM]"), "test");
        assert_ne!(parenthesized, bracketed, "driver descriptions must keep their distinct cache identities");

        let metal = wgpu::AdapterInfo { backend: wgpu::Backend::Metal, ..info(0x10de, 0x2684, "NVIDIA", "580.95.05") };
        assert_eq!(file_name(&metal, "0.5.0"), None);
    }

    #[test]
    fn a_long_driver_description_produces_a_usable_cache_filename() {
        let folder = tempfile::tempdir().unwrap();
        let adapter = info(1, 2, "Mesa", &"version ".repeat(30));
        let name = file_name(&adapter, "test").unwrap();

        std::fs::File::create_new(folder.path().join(name)).unwrap();
    }

    /// A device with a pipeline cache, or None (the adapter keeps none: the tests then skip)
    fn device() -> Option<crate::headless::Headless> {
        let gpu = crate::headless::Headless::for_required_tests()?;
        gpu.device.features().contains(wgpu::Features::PIPELINE_CACHE).then_some(gpu)
    }

    #[test]
    fn a_second_render_device_compiles_without_borrowing_the_first_devices_cache() {
        use crate::cached_pipelines::CachedPipelines;

        let Some(first) = device() else { return };
        let folder = tempfile::tempdir().unwrap();
        let owner = first.renderer.pipeline_compiles();
        assert!(owner.open_cache(&first.device, folder.path(), "viewport"));

        let adapter = crate::headless::adapter().unwrap();
        let descriptor = wgpu::DeviceDescriptor { required_features: wgpu::Features::PIPELINE_CACHE, ..Default::default() };
        let (second, _queue) = pollster::block_on(adapter.request_device(&descriptor)).unwrap();
        let module = second.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl("@compute @workgroup_size(1) fn main() {}".into()),
        });

        crate::gpu_trace::compile_checked(&second, "independent shader", || {
            second.cached_compute_pipeline(wgpu::ComputePipelineDescriptor {
                label: None,
                layout: None,
                module: &module,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                cache: None,
            })
        })
        .unwrap();

        assert!(!owner.accepts_device(&second));
    }

    #[test]
    fn generator_and_neighbourhood_pipelines_have_disjoint_cache_keys() {
        use crate::gpu_composite::CompositeProgram;
        use std::sync::Arc;
        use texturecraft_core::{Channel, Effect, EffectKind, Fill, Generator, GeneratorKind, Layer, LayerKind, Mask, MaskBackground, Project, TextureSet};
        use texturecraft_geom::{UvGBuffer, primitives};

        let Some(_gpu) = device() else { return };
        // Devices from the same adapter get distinct wgpu IDs within one instance
        let adapter = crate::headless::adapter().unwrap();
        let descriptor =
            wgpu::DeviceDescriptor { required_features: wgpu::Features::PIPELINE_CACHE, required_limits: crate::device_limits(&adapter), ..Default::default() };
        let (neighbourhood_device, _) = pollster::block_on(adapter.request_device(&descriptor)).unwrap();
        let (generator_device, generator_queue) = pollster::block_on(adapter.request_device(&descriptor)).unwrap();
        let mut renderer = crate::Renderer::new(&generator_device, &generator_queue, wgpu::TextureFormat::Rgba8Unorm);
        let folder = tempfile::tempdir().unwrap();
        let neighbourhood_cache = crate::PipelineCompiles::default();
        let generator_cache = renderer.pipeline_compiles();
        assert!(neighbourhood_cache.open_cache(&neighbourhood_device, folder.path(), "neighbourhood"));
        assert!(generator_cache.open_cache(&generator_device, folder.path(), "generator"));
        const SIDE: u32 = 64;
        let mut project = Project::new("Distance generator", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, SIDE));
        let mut layer = Layer::new(project.alloc_id(), "Fill", LayerKind::Fill(Fill::default()), &[Channel::BaseColor]);
        let mut mask = Mask::new(MaskBackground::Black);
        mask.effects.push(Effect::new(project.alloc_id(), EffectKind::Generator(Generator::new(GeneratorKind::UvBorderDistance))));
        layer.mask = Some(mask);
        let owner = layer.id;
        project.insert_layer(0, layer, None, false).unwrap();
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let grid = Arc::new(UvGBuffer::new(&mesh, 0, SIDE, SIDE).unwrap());
        let mut program = CompositeProgram::try_compile_mask_preview(&project, &Default::default(), 0, owner, None, None).unwrap();
        program.set_surface_inputs(&mesh, &grid, None).unwrap();
        renderer.set_texture_sets(&generator_device, &generator_queue, &[((SIDE, SIDE), 0)], 1);

        crate::gpu_trace::compile_checked(&neighbourhood_device, "neighbourhood cache keys", || {
            crate::gpu_neighbourhood::NeighbourhoodGpu::new(&neighbourhood_device, None)
        })
        .unwrap();
        renderer.composite_on_gpu(&generator_device, &generator_queue, 0, &program).unwrap();

        let keys = |compiles: &crate::PipelineCompiles| {
            compiles.save();
            let disk = compiles.device_pipelines().disk.get().unwrap();
            let snapshot = std::fs::read(&disk.path).unwrap();
            let (keys, _) = DiskPipelineCache::snapshot(&snapshot).unwrap();
            keys.as_chunks::<8>().0.iter().copied().map(u64::from_le_bytes).collect::<BTreeSet<_>>()
        };
        let neighbourhood_keys = keys(&neighbourhood_cache);
        let generator_keys = keys(&generator_cache);

        assert!(!neighbourhood_keys.is_empty() && !generator_keys.is_empty(), "both factories must publish cache keys");
        let shared = neighbourhood_keys.intersection(&generator_keys).count();
        assert_eq!(shared, 0, "the two shader families must have separate supplemental entries");
    }

    fn compile(device: &wgpu::Device, cache: &wgpu::PipelineCache, multiplier: f64) {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("tc_test_module"),
            source: wgpu::ShaderSource::Wgsl(
                "override multiplier: u32 = 1u;
                 @group(0) @binding(0) var<storage, read_write> v: array<u32>;
                 @compute @workgroup_size(8) fn main(@builtin(global_invocation_id) i: vec3<u32>) { v[i.x] = v[i.x] * multiplier + 1u; }"
                    .into(),
            ),
        });
        let _pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("tc_test_pipeline"),
            layout: None,
            module: &module,
            entry_point: Some("main"),
            compilation_options: wgpu::PipelineCompilationOptions { constants: &[("multiplier", multiplier)], ..Default::default() },
            cache: Some(cache),
        });
    }

    #[test]
    fn a_failed_pipeline_is_indexed_only_after_a_valid_retry() {
        use crate::cached_pipelines::CachedPipelines;

        let Some(gpu) = device() else { return };
        let folder = tempfile::tempdir().unwrap();
        let compiles = crate::PipelineCompiles::default();
        assert!(compiles.open_cache(&gpu.device, folder.path(), "retry"));
        let disk = compiles.device_pipelines().disk.get().unwrap();
        let compile = |source| {
            crate::gpu_trace::compile_checked(&gpu.device, "retry", || {
                let module = gpu
                    .device
                    .create_shader_module(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(source)) });

                gpu.device.cached_compute_pipeline(wgpu::ComputePipelineDescriptor {
                    label: Some("retry"),
                    layout: None,
                    module: &module,
                    entry_point: Some("main"),
                    compilation_options: Default::default(),
                    cache: None,
                })
            })
        };

        assert!(compile("@compute @workgroup_size(1) fn missing() {}").is_err());
        compiles.save();
        assert!(disk.aggregate_keys.lock().unwrap().is_empty(), "a failed build advertised a cold pipeline");

        compile("@compute @workgroup_size(1) fn main() {}").unwrap();
        compiles.save();
        let snapshot = std::fs::read(&disk.path).unwrap();
        assert_eq!(DiskPipelineCache::snapshot(&snapshot).unwrap().0.len(), size_of::<u64>());
    }

    /// Two live sessions compile different specializations before either can see the other's
    /// snapshot. A fresh device must be able to open both as the initial cache for their variants.
    #[test]
    fn concurrent_variants_are_available_on_a_fresh_device() {
        const PRIMARY_VARIANT: u64 = 3;
        const PEER_VARIANT: u64 = 17;

        let Some(gpu) = device() else { return };
        let folder = tempfile::tempdir().unwrap();
        let primary = DiskPipelineCache::open(&gpu.device, folder.path(), "test").unwrap();
        let peer_gpu = crate::headless::Headless::for_tests_with_limits(crate::device_limits).unwrap();
        let peer = DiskPipelineCache::open(&peer_gpu.device, folder.path(), "test").unwrap();
        assert!(peer.writer.is_none(), "the sessions overlap");

        primary.build(&gpu.device, PRIMARY_VARIANT, || primary.record_key(PRIMARY_VARIANT), |cache| compile(&gpu.device, cache, 3.0));
        let primary_data = primary.cache.get_data().unwrap();
        let (empty_data, peer_data) = peer.build(
            &peer_gpu.device,
            PEER_VARIANT,
            || peer.record_key(PEER_VARIANT),
            |cache| {
                let empty_data = cache.get_data().unwrap();
                compile(&peer_gpu.device, cache, 17.0);
                (empty_data, cache.get_data().unwrap())
            },
        );
        primary.save().unwrap();
        assert!(DiskPipelineCache::snapshot_matches(&primary.path, &primary_data));

        drop(peer);
        drop(peer_gpu);

        let fresh = crate::headless::Headless::for_tests_with_limits(crate::device_limits).unwrap();
        let reopened = DiskPipelineCache::open(&fresh.device, folder.path(), "test").unwrap();
        assert!(reopened.writer.is_none(), "the fresh device reads the committed files while their writer is live");
        reopened.build(
            &fresh.device,
            PRIMARY_VARIANT,
            || reopened.record_key(PRIMARY_VARIANT),
            |cache| {
                assert!(std::ptr::eq(cache, &reopened.cache), "the first variant still uses the aggregate");
                if primary_data != empty_data {
                    assert_ne!(cache.get_data().unwrap(), empty_data, "the fresh aggregate still has compiled data");
                }
            },
        );
        if peer_data != empty_data {
            reopened.build(
                &fresh.device,
                PEER_VARIANT,
                || reopened.record_key(PEER_VARIANT),
                |cache| {
                    assert!(!std::ptr::eq(cache, &reopened.cache), "the peer's variant uses its own snapshot");
                    assert_ne!(cache.get_data().unwrap(), empty_data, "the fresh device loaded the peer's compiled data");
                },
            );
        }
    }

    /// A damaged file opens as an empty cache that pipelines compile with, and the next save
    /// replaces it
    #[test]
    fn a_damaged_cache_file_compiles_as_without_one() {
        let Some(gpu) = device() else { return };
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join(file_name(&gpu.device.adapter_info(), "test").unwrap());
        std::fs::write(&path, b"not a pipeline cache").unwrap();

        let scope = gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let cache = DiskPipelineCache::open(&gpu.device, folder.path(), "test").unwrap();
        cache.build(&gpu.device, 3, || cache.record_key(3), |driver| compile(&gpu.device, driver, 3.0));
        let error = pollster::block_on(scope.pop());
        assert!(error.is_none(), "{error:?}");

        cache.save().unwrap();
        assert_ne!(std::fs::read(&path).unwrap(), b"not a pipeline cache", "the save replaced the damaged file");
    }

    #[test]
    fn a_failed_cache_write_cleans_up_and_can_retry() {
        let Some(gpu) = device() else { return };

        let folder = tempfile::tempdir().unwrap();
        let cache = DiskPipelineCache::open(&gpu.device, folder.path(), "test").unwrap();
        std::fs::create_dir(&cache.path).unwrap();
        cache.build(&gpu.device, 3, || cache.record_key(3), |driver| compile(&gpu.device, driver, 3.0));

        for _ in 0..3 {
            assert!(cache.save().is_err(), "a file cannot replace the directory");
            assert_eq!(folder.path().read_dir().unwrap().count(), 2, "only the cache directory and its writer lock remain");
        }

        std::fs::remove_dir(&cache.path).unwrap();
        cache.save().unwrap();
        assert!(cache.path.is_file(), "the dirty cache is retried without compiling again");
    }

    /// The status bar's shader cache size follows what a save wrote, and a restart reads it back
    #[test]
    fn the_persisted_size_follows_a_save_and_survives_a_reopen() {
        let Some(gpu) = device() else { return };
        let folder = tempfile::tempdir().unwrap();
        let cache = DiskPipelineCache::open(&gpu.device, folder.path(), "test").unwrap();
        assert_eq!(cache.persisted_bytes(), None, "no file yet");

        cache.build(&gpu.device, 3, || cache.record_key(3), |driver| compile(&gpu.device, driver, 3.0));
        assert!(cache.save().unwrap(), "creating the file changes its reported size");
        assert!(!cache.save().unwrap(), "saving without new pipelines does not change the report");
        assert_eq!(cache.persisted_bytes(), Some(std::fs::metadata(&cache.path).unwrap().len()), "the size includes the snapshot header and keys");

        let reopened = DiskPipelineCache::open(&gpu.device, folder.path(), "test").unwrap();
        assert_eq!(reopened.persisted_bytes(), cache.persisted_bytes());
    }
}
