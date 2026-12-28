mod composite_pipelines;
mod device_variants;
mod pipeline_features;
mod pipeline_slot;
mod pipeline_variants;

pub(super) use composite_pipelines::{CompositePipelines, shared};
pub(crate) use device_variants::DeviceVariants;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::collections::HashMap;

    use super::super::packages::ShaderFlags;
    use super::pipeline_features::PipelineFeatures;
    use crate::gpu_composite::{GpuCompositor, oracle};
    use crate::gpu_neighbourhood::NeighbourhoodGpu;

    /// Package stubs, each full package, the UV-only projection package and all packages together,
    /// with and without neighbourhood fields. Also covers mask preview, thumbnail and generator variants.
    fn variants() -> Vec<PipelineFeatures> {
        let mut packages = vec![ShaderFlags::default(), ShaderFlags::ALL];
        packages.extend(ShaderFlags::EACH);
        let mut variants: Vec<PipelineFeatures> = packages
            .into_iter()
            .flat_map(|packages| {
                [false, true].map(|spatial| PipelineFeatures { spatial, mask_effects: true, content_effects: true, packages, ..PipelineFeatures::default() })
            })
            .collect();
        variants.push(PipelineFeatures { mask_preview: true, spatial: true, mask_effects: true, packages: ShaderFlags::ALL, ..PipelineFeatures::default() });
        variants.push(PipelineFeatures { thumb: 1, mask_effects: true, content_effects: true, ..PipelineFeatures::default() });
        variants.extend([false, true].map(|spatial| PipelineFeatures {
            authored_images: true,
            content_effects: true,
            spatial,
            packages: ShaderFlags::UV_IMAGES_ONLY,
            ..PipelineFeatures::default()
        }));

        // Generators without authored images: Grayscale Conversion's image read is a stub
        variants.push(PipelineFeatures { generators: true, mask_effects: true, ..PipelineFeatures::default() });
        variants.push(PipelineFeatures {
            material_underlay: false,
            patterns: true,
            extended_patterns: true,
            tile_generator: true,
            authored_images: true,
            built_in_image_fills: true,
            mask_preview: false,
            thumb: 0,
            extended_blend_modes: true,
            generators: true,
            generator_controls: true,
            curvature: true,
            sampled_generator_inputs: true,
            spatial: true,
            mask_effects: true,
            content_effects: true,
            height_mask: true,
            anchors: true,
            material_anchors: true,
            color_selection: true,
            p3b_fields: true,
            generator_p2: true,
            capture: true,
            packages: ShaderFlags::ALL,
        });
        variants
    }

    #[test]
    fn the_spatial_shader_holds_every_folder_level_a_project_can_have() {
        let levels = format!("const FOLDER_LEVELS: u32 = {}u;", texturecraft_core::project::MAX_DEPTH + 1);

        assert!(include_str!("../shaders/composite_spatial.wgsl").contains(&levels));
    }

    fn entry_points(features: PipelineFeatures) -> Vec<&'static str> {
        if features.spatial { vec!["compose", "prepare_filter"] } else { vec!["compose"] }
    }

    #[allow(clippy::panic)] // A test helper: a shader that does not translate fails the test
    /// Parse and validate `source`, then write GLSL (GLES 3.1 and desktop 4.3, the GL backends'
    /// path) for every entry point with the override constants of both group variants.
    fn naga_check(label: &str, source: &str, entries: &[&str], constants: &[Vec<(&'static str, f64)>]) {
        let module = naga::front::wgsl::parse_str(source).unwrap_or_else(|error| panic!("{label}: {}", error.emit_to_string(source)));
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::default() | naga::valid::Capabilities::SHADER_FLOAT16_IN_FLOAT32,
        )
        .validate(&module)
        .unwrap_or_else(|error| panic!("{label}: {error:?}"));
        for constants in constants {
            let mut values = naga::back::PipelineConstants::default();
            values.extend(constants.iter().map(|&(name, value)| (name.to_owned(), value)));
            for &entry in entries {
                let (module, info) = naga::back::pipeline_constants::process_overrides(&module, &info, Some((naga::ShaderStage::Compute, entry)), &values)
                    .unwrap_or_else(|error| panic!("{label} {entry}: {error}"));
                for version in [naga::back::glsl::Version::new_gles(310), naga::back::glsl::Version::Desktop(430)] {
                    let options = naga::back::glsl::Options { version, ..Default::default() };
                    let pipeline =
                        naga::back::glsl::PipelineOptions { shader_stage: naga::ShaderStage::Compute, entry_point: entry.to_owned(), multiview: None };
                    let mut glsl = String::new();
                    naga::back::glsl::Writer::new(&mut glsl, &module, &info, &options, &pipeline, naga::proc::BoundsCheckPolicies::default())
                        .and_then(|mut writer| writer.write())
                        .unwrap_or_else(|error| panic!("{label} {entry} {version:?} {constants:?}: {error}"));
                }
            }
        }
    }

    /// Every package WGSL file and stub, in the composite and the neighbourhood shader, without
    /// an adapter: so this never skips.
    #[test]
    fn package_shaders_validate_and_write_glsl_without_an_adapter() {
        for features in variants() {
            for (curvature, id) in [(false, false), (true, true)] {
                let constants = [false, true].map(|grouped| features.constants(grouped).to_vec());
                let source = features.source(curvature, id, curvature && id);
                naga_check(&format!("{features:?} curvature {curvature} id {id}"), &source, &entry_points(features), &constants);
            }
        }
        naga_check("neighbourhood", &NeighbourhoodGpu::source(), &NeighbourhoodGpu::ENTRY_POINTS, &[Vec::new()]);
    }

    /// Count the paths from this block to the target function under full inlining.
    fn inlined_copies(module: &naga::Module, body: &naga::Block, target: &str, memo: &mut HashMap<naga::Handle<naga::Function>, usize>) -> usize {
        let mut copies = 0;

        for statement in body.iter() {
            copies += match statement {
                naga::Statement::Block(block) => inlined_copies(module, block, target, memo),
                naga::Statement::If { accept, reject, .. } => inlined_copies(module, accept, target, memo) + inlined_copies(module, reject, target, memo),
                naga::Statement::Switch { cases, .. } => cases.iter().map(|case| inlined_copies(module, &case.body, target, memo)).sum(),
                naga::Statement::Loop { body, continuing, .. } => inlined_copies(module, body, target, memo) + inlined_copies(module, continuing, target, memo),
                naga::Statement::Call { function, .. } if module.functions[*function].name.as_deref() == Some(target) => 1,
                naga::Statement::Call { function, .. } => match memo.get(function) {
                    Some(&copies) => copies,
                    None => {
                        let copies = inlined_copies(module, &module.functions[*function].body, target, memo);
                        memo.insert(*function, copies);
                        copies
                    }
                },
                _ => 0,
            };
        }

        copies
    }

    /// Both entry points share one fill, one pattern-library call, and one generator ramp under
    /// full inlining. The full projection package can reach the library again for symmetry copies.
    #[test]
    fn layer_shaders_hold_one_copy_of_the_fill_and_pattern_library() -> Result<(), String> {
        let typical = PipelineFeatures {
            patterns: true,
            authored_images: true,
            built_in_image_fills: true,
            generators: true,
            curvature: true,
            sampled_generator_inputs: true,
            spatial: true,
            mask_effects: true,
            content_effects: true,
            height_mask: true,
            anchors: true,
            ..PipelineFeatures::default()
        };

        for features in variants().into_iter().chain([typical]) {
            let source = features.source(true, true, true);
            let module = naga::front::wgsl::parse_str(&source).map_err(|error| format!("{features:?}: {}", error.emit_to_string(&source)))?;

            let projection = features.packages.projects_beyond_uv_images();
            for entry in entry_points(features) {
                let point = module.entry_points.iter().find(|point| point.name == entry).ok_or_else(|| format!("{features:?} has no {entry}"))?;

                let expected_sites = [("fill_value", 1), ("value", 1 + usize::from(projection)), ("generator_ramp", 1)];
                for (function, expected) in expected_sites {
                    let actual = inlined_copies(&module, &point.function.body, function, &mut HashMap::new());
                    assert_eq!(actual, expected, "{features:?} {entry} calls {function}");
                }
            }
        }

        Ok(())
    }

    /// With asynchronous compiles a new program first answers GPU_PIPELINES_PENDING, leaving the
    /// set's textures as they are, then composites once its pipelines are ready; a pre-warmed
    /// program composites at once.
    #[test]
    #[allow(clippy::unwrap_used)] // A test: a program that does not build fails it
    fn new_pipelines_compile_on_worker_threads() {
        use std::collections::BTreeMap;
        use std::time::{Duration, Instant};

        use texturecraft_compose::PixelStore;
        use texturecraft_core::{Channel, Effect, EffectKind, Fill, Filter, Layer, LayerKind, Project, Source, TextureSet};

        use crate::gpu_composite::{CompositeProgram, GPU_PIPELINES_PENDING};
        use crate::pipeline_cache::DiskPipelineCache;

        const WAIT_TIMEOUT: Duration = Duration::from_secs(300);
        const POLL_INTERVAL: Duration = Duration::from_millis(1);

        // A device of its own: the tests share their pipelines per device
        let Ok(mut gpu) = crate::headless::Headless::for_tests_with_limits(crate::device_limits) else { return };
        let project = |radius: f32| {
            let mut project = Project::new("Asynchronous", "builtin:plane");
            project.texture_sets.push(TextureSet::new("Plane", 0, 64));
            let id = project.alloc_id();
            let checker = Source::Procedural {
                pattern: texturecraft_core::Procedural::new(texturecraft_core::ProceduralKind::Checker),
                low: [0.0; 3],
                high: [1.0; 3],
                ramp: Vec::new(),
            };
            let fill = Fill { sources: BTreeMap::from([(Channel::BaseColor, checker)]), ..Default::default() };
            let mut layer = Layer::new(id, "Fill", LayerKind::Fill(fill), &[Channel::BaseColor]);
            layer.content_effects.push(Effect::new(project.alloc_id(), EffectKind::Filter(Filter::Blur { radius, wrap: false })));
            project.insert_layer(0, layer, None, false).unwrap();
            project
        };
        let mesh = std::sync::Arc::new(texturecraft_geom::primitives::plane(1.0, 1));
        let gbuf = std::sync::Arc::new(texturecraft_geom::UvGBuffer::new(&mesh, 0, 64, 64).unwrap());
        let program = |project: &Project| {
            let mut program = CompositeProgram::compile(project, &PixelStore::default(), 0).unwrap();
            program.set_surface_inputs(&mesh, &gbuf, None).unwrap();
            program
        };
        gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[((64, 64), 0)], 1);
        gpu.renderer.set_asynchronous_compile(true);

        let folder = tempfile::tempdir().unwrap();
        let cached = gpu.renderer.open_pipeline_cache(&gpu.device, folder.path(), "test");
        let first = program(&project(8.0));
        let compiles = gpu.renderer.pipeline_compiles();

        let sample = project(8.0);
        let inputs = crate::gpu_preview::PreviewInputs {
            project: &sample,
            ts: 0,
            pixels: &PixelStore::default(),
            mesh: &mesh,
            gbuf: &gbuf,
            baked: &Default::default(),
            images: &Default::default(),
            shift: 0,
            padding: None,
        };
        let prepared = crate::gpu_preview::PreparedPreview::maps(&inputs, &[texturecraft_compose::DisplayKind::BaseColor]).unwrap();

        // Earlier jobs own this device's compile workers until we have observed the queued work
        let unblock = compiles.device_pipelines().queue.occupy_workers();
        let mut cold_preview = crate::gpu_preview::PreviewCompositor::for_viewport(&gpu.renderer);
        assert!(cold_preview.run(&gpu.device, &gpu.queue, &prepared).unwrap().is_none());
        assert!(cold_preview.compiling());
        assert_eq!(compiles.progress(), None, "speculative preview work has no viewport notice");

        assert_eq!(gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &first), Err(GPU_PIPELINES_PENDING.to_string()));
        let progress = compiles.progress().expect("a viewport waiting on the preview's existing work shows its own notice");
        assert!(progress.total > progress.done, "the viewport's notice counts the queued compiles");
        assert_eq!(gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &first), Err(GPU_PIPELINES_PENDING.to_string()));
        assert_eq!(compiles.progress(), Some(progress), "polling again counts the same wait only once");
        drop(unblock);

        let started = Instant::now();
        loop {
            match gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &first) {
                Err(error) if error == GPU_PIPELINES_PENDING => {
                    assert!(started.elapsed() < WAIT_TIMEOUT, "the pipelines never finished");
                    std::thread::sleep(POLL_INTERVAL);
                }
                result => {
                    assert_eq!(result, Ok(()));
                    assert_eq!(compiles.progress(), None, "the round ends with its pipelines");
                    break;
                }
            }
        }

        if cached {
            let path = folder.path().join(crate::pipeline_cache::file_name(&gpu.device.adapter_info(), "test").unwrap());
            let snapshot = compiles.cache().unwrap().get_data().unwrap();

            // A snapshot of the right size can still hold stale bytes
            while !DiskPipelineCache::snapshot_matches(&path, &snapshot) {
                assert!(started.elapsed() < WAIT_TIMEOUT, "the final cache snapshot was never written");
                std::thread::sleep(POLL_INTERVAL);
            }
        }

        // A newly created shelf renderer uses the same device handles, including the Blur passes
        let mut previews = crate::gpu_preview::PreviewCompositor::for_viewport(&gpu.renderer);
        let workers = compiles.device_pipelines().queue.occupy_workers();
        let first = previews.run(&gpu.device, &gpu.queue, &prepared).unwrap();
        assert!(!previews.compiling(), "warm preview queued a duplicate compile");
        drop(workers);

        // The asynchronous preview may collect its copy on the next try
        let result = match first {
            Some(result) => result,
            None => crate::gpu_preview::run_until_ready(&prepared, None, |prepared| previews.run(&gpu.device, &gpu.queue, prepared)).unwrap(),
        };
        let crate::gpu_preview::PreviewResult::Maps((extent, maps)) = result else { panic!("the preview is not display maps") };
        assert_eq!(extent, (64, 64));
        let viewport = gpu.renderer.display_textures()[0][texturecraft_compose::DisplayKind::BaseColor as usize];
        let reference = crate::readback::Readback::blocking(&gpu.device, &gpu.queue, viewport).unwrap().2;
        assert!(maps[0] == reference, "sharing filter pipelines changed the preview pixels");

        let plain = project(0.0);
        let plain_inputs = crate::gpu_preview::PreviewInputs { project: &plain, ..inputs };
        let (_, plain_maps) = previews.display_maps(&gpu.device, &gpu.queue, &plain_inputs, &[texturecraft_compose::DisplayKind::BaseColor]).unwrap();
        assert!(maps[0] != plain_maps[0], "the spatial filter must change the checker pixels");

        // The same features again: ready at once
        assert_eq!(gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &program(&project(16.0))), Ok(()));
    }

    /// Cold compile times of realistic programs' pipelines (run with the driver's shader cache
    /// off, e.g. `__GL_SHADER_DISK_CACHE=0` on NVIDIA): a material of fills with Blur, Levels and
    /// lighting under a generator mask, a mask comparing the layers below and this layer, and the
    /// test variant with every package and feature. With `TC_BENCH_PIPELINE_CACHE=<folder>` the
    /// pipelines compile with the app's pipeline cache file in that folder, as the desktop app
    /// does, and write it at the end: a second run shows a start with the cache.
    #[test]
    #[ignore = "a measurement: cold pipeline compiles"]
    #[allow(clippy::unwrap_used)] // A measurement: a program that does not build fails it
    fn bench_cold_pipeline_compile() {
        use std::collections::BTreeMap;

        use texturecraft_compose::PixelStore;
        use texturecraft_core::{
            Channel, CompareOp, CompareSource, Effect, EffectKind, Fill, Filter, GeneratorKind, Layer, LayerKind, Levels, Mask, MaskBackground, Project,
            Source, StylizedLighting, TextureSet,
        };

        use crate::gpu_composite::CompositeProgram;

        let Some(gpu) = oracle::headless() else { return };
        let channels = [Channel::BaseColor, Channel::Metallic, Channel::Roughness, Channel::Normal, Channel::Height];
        let fill = |values: [f32; 3]| Fill {
            sources: channels.iter().map(|&channel| (channel, Source::Uniform(values))).collect::<BTreeMap<_, _>>(),
            ..Default::default()
        };
        let project = |content: Vec<EffectKind>, mask: Vec<EffectKind>| {
            let mut project = Project::new("Compile", "builtin:plane");
            project.texture_sets.push(TextureSet::new("Plane", 0, 256));
            let below = project.alloc_id();
            project.insert_layer(0, Layer::new(below, "Below", LayerKind::Fill(fill([0.3; 3])), &channels), None, false).unwrap();
            let owner = project.alloc_id();
            let mut layer = Layer::new(owner, "Layer", LayerKind::Fill(fill([0.6; 3])), &channels);
            for kind in content {
                layer.content_effects.push(Effect::new(project.alloc_id(), kind));
            }
            if !mask.is_empty() {
                let mut layer_mask = Mask::new(MaskBackground::White);
                for kind in mask {
                    layer_mask.effects.push(Effect::new(project.alloc_id(), kind));
                }
                layer.mask = Some(layer_mask);
            }
            project.insert_layer(0, layer, None, false).unwrap();
            project
        };
        let lighting = Filter::BakedLighting {
            azimuth: 30.0,
            elevation: 50.0,
            light: 1.0,
            ambient: 1.0,
            occlusion: 0.4,
            stylized: Some(Box::new(StylizedLighting::library())),
        };

        // Include three resolution scales in one atlas
        let uv_tiles = |mut project: Project| {
            let set = &mut project.texture_sets[0];
            set.uv_tiles = vec![1001, 1002, 1011, 1012];
            set.tile_resolutions.extend([(1002, 128), (1012, 64)]);
            project
        };
        let compare = |left| EffectKind::Compare {
            op: CompareOp::GreaterThan,
            value: 0.4,
            tolerance: 0.1,
            left,
            right: CompareSource::Constant,
            channel: Channel::Roughness,
            hardness: 0.5,
        };
        let cases = [
            (
                "material: Blur, Levels, lighting, generator mask",
                project(
                    vec![
                        EffectKind::Filter(Filter::Blur { radius: 8.0, wrap: false }),
                        EffectKind::Levels(Levels::default()),
                        EffectKind::Filter(lighting.clone()),
                    ],
                    vec![EffectKind::Generator(crate::gpu_composite::oracle::earlier_generator(GeneratorKind::Dirt))],
                ),
            ),
            ("mask comparing Layers Below and This Layer", project(Vec::new(), vec![compare(CompareSource::LayersBelow), compare(CompareSource::ThisLayer)])),
            ("plain fill", project(Vec::new(), Vec::new())),
            (
                "UV tile atlas: Blur, Levels, lighting, generator mask",
                uv_tiles(project(
                    vec![
                        EffectKind::Filter(Filter::Blur { radius: 8.0, wrap: false }),
                        EffectKind::Levels(Levels::default()),
                        EffectKind::Filter(lighting.clone()),
                    ],
                    vec![EffectKind::Generator(crate::gpu_composite::oracle::earlier_generator(GeneratorKind::Dirt))],
                )),
            ),
            ("UV tile atlas: plain fill", uv_tiles(project(Vec::new(), Vec::new()))),
        ];

        let compositor = GpuCompositor::new(&gpu.device);
        let (curvature, id, fields) = {
            let pipelines = compositor.pipelines();
            (pipelines.supports_curvature, pipelines.supports_id, pipelines.supports_fields)
        };
        let disk = std::env::var_os("TC_BENCH_PIPELINE_CACHE")
            .and_then(|folder| crate::pipeline_cache::DiskPipelineCache::open(&gpu.device, std::path::Path::new(&folder), "bench"));
        let info = gpu.device.adapter_info();
        eprintln!("ADAPTER {} ({:?}, driver {} {}), app pipeline cache: {}", info.name, info.backend, info.driver, info.driver_info, disk.is_some());

        let programs = cases
            .map(|(label, project)| (label, PipelineFeatures::of(&CompositeProgram::try_compile_region(&project, &PixelStore::default(), 0, None).unwrap())));
        let everything =
            variants().into_iter().filter(|features| features.mask_preview || (features.spatial && !features.generators)).map(|features| ("variant", features));
        let mut total = std::time::Duration::ZERO;
        for (label, features) in programs.into_iter().chain(everything) {
            let module = gpu.device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("tc_bench"),
                source: wgpu::ShaderSource::Wgsl(features.source(curvature, id, fields).into()),
            });
            for entry in entry_points(features) {
                let started = std::time::Instant::now();
                let _pipeline = gpu.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some(entry),
                    layout: Some(&compositor.pipeline_layout),
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: wgpu::PipelineCompilationOptions { constants: &features.constants(false), ..Default::default() },
                    cache: disk.as_ref().map(|disk| &disk.cache),
                });
                let compile_time = started.elapsed();
                total += compile_time;

                let memory = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
                let peak = memory.lines().filter(|line| line.starts_with("VmHWM") || line.starts_with("VmRSS")).collect::<Vec<_>>().join(" ");
                eprintln!("COMPILE {label} {:?} preview {}, {entry}: {compile_time:?} {peak}", features.packages, features.mask_preview);
            }
        }

        let started = std::time::Instant::now();
        let _filters = NeighbourhoodGpu::new(&gpu.device, disk.as_ref().map(|disk| &disk.cache));
        let filters = started.elapsed();
        eprintln!("SPATIAL FILTER pipeline creation: {filters:?}");
        total += filters;
        eprintln!("TOTAL pipeline compiles: {total:?}");
        if let Some(disk) = disk {
            disk.mark_changed();
            disk.save().unwrap();
        }
    }

    /// The programs with every package in full and with every package as a stub as compute
    /// pipelines on the adapter, as `CompositePipelines::get` creates them (both group variants),
    /// and the neighbourhood pipelines. The variants with one package in full are checked by naga
    /// above: on the adapter they only repeat these compiles.
    #[test]
    fn package_shaders_build_compute_pipelines_in_full_and_as_stubs() {
        let Some(gpu) = oracle::headless() else { return };
        let compositor = GpuCompositor::new(&gpu.device);
        let (curvature, id, fields) = {
            let pipelines = compositor.pipelines();
            (pipelines.supports_curvature, pipelines.supports_id, pipelines.supports_fields)
        };

        // Leave the all-feature prepare pipeline to Naga because llvmpipe exhausts 28 GB
        let one_package = |features: &PipelineFeatures| ShaderFlags::EACH.contains(&features.packages) || features.packages == ShaderFlags::UV_IMAGES_ONLY;
        for features in variants().into_iter().filter(|features| !features.generators && !one_package(features)) {
            let scope = gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);
            let module = gpu.device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("tc_gpu_composite_packages"),
                source: wgpu::ShaderSource::Wgsl(features.source(curvature, id, fields).into()),
            });
            for grouped in [false, true] {
                for entry in entry_points(features) {
                    let _pipeline = gpu.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                        label: Some(entry),
                        layout: Some(&compositor.pipeline_layout),
                        module: &module,
                        entry_point: Some(entry),
                        compilation_options: wgpu::PipelineCompilationOptions { constants: &features.constants(grouped), ..Default::default() },
                        cache: None,
                    });
                }
            }
            let error = pollster::block_on(scope.pop());
            assert!(error.is_none(), "{features:?} on {}: {error:?}", gpu.adapter_name);
        }
        let scope = gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let _neighbourhood = NeighbourhoodGpu::new(&gpu.device, None);
        let error = pollster::block_on(scope.pop());
        assert!(error.is_none(), "neighbourhood on {}: {error:?}", gpu.adapter_name);
    }
}
