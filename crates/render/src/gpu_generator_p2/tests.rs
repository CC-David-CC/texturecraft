use std::collections::BTreeMap;
use std::sync::Arc;

use texturecraft_compose::{BakedMaps, ImageRes, ImageStore, PixelStore};
use texturecraft_core::{
    BakedMap, BlendMode, Channel, ContentsOffset, Effect, EffectKind, Fill, Generator, GeneratorKind, Layer, LayerId, LayerKind, Mask, MaskBackground,
    MicroCurvatureType, MicroDetails, NormalFormat, Procedural, ProceduralKind, Project, Projection, Sampling, Source, TextureLayer, TextureSet,
};
use texturecraft_geom::primitives;
use texturecraft_texel::TILE;

use super::super::{LOOKUP_WORDS, ProceduralInputs};
use super::{bind_sources, block_groups, grunge_record, texture_record};
use crate::gpu_composite::oracle::{OracleCase, Tolerance, assert_matches_cpu, earlier_generator, headless};

/// Blocks of one size come out together, the clipped last column, row and corner apart
#[test]
fn blocks_group_by_their_clipped_size() {
    let groups = block_groups([10, 7], [3, 2]);

    let sizes: Vec<_> = groups.iter().map(|group| (group.origin, group.count, group.size)).collect();
    assert_eq!(sizes, vec![([0, 0], [3, 2], [3, 3]), ([9, 0], [1, 2], [1, 3]), ([0, 6], [3, 1], [3, 1]), ([9, 6], [1, 1], [1, 1])]);
    assert_eq!(block_groups([8, 8], [1, 1]).len(), 1, "a classic set is one block");
}

/// A texture slot holding a procedural and a wear grunge's own pattern read source operations
/// whose indices become absolute once the program lays out its generator sources
#[test]
fn slot_and_grunge_sources_become_operation_indices() {
    let mut inputs = ProceduralInputs::new(64);
    let pattern = Source::Procedural { pattern: Procedural::new(ProceduralKind::Clouds), low: [0.0; 3], high: [1.0; 3], ramp: Vec::new() };
    let texture = TextureLayer { enabled: true, opacity: 1.0, source: Some(pattern), ..TextureLayer::default() };
    let textured = Generator { texture: Some(Box::new(texture)), ..Generator::new(GeneratorKind::Curvature) };
    const OPERATIONS: u32 = 100;

    let texture = texture_record(&textured, &mut inputs).unwrap();
    let grunge = grunge_record(&Generator::new(GeneratorKind::EdgeWear), &mut inputs).unwrap();
    bind_sources(&mut inputs, OPERATIONS);

    let word = |record: u32, index: u32| inputs.ramp_words[(record - LOOKUP_WORDS + index) as usize];
    assert_eq!(word(texture, 9), OPERATIONS + 1, "the texture's procedural, the first source");
    assert_eq!((word(grunge, 1), word(grunge, 2)), (OPERATIONS + 2, 0), "the edge wear's scratches, without a breakup");
    assert_eq!(inputs.generator_sources.len(), 2);
}

/// An image of `size` texels of hashed noise, each channel its own
fn noise(size: (u32, u32), seed: u32) -> Arc<ImageRes> {
    let hash = |texel: u32, channel: u32| {
        let mixed = (texel.wrapping_mul(0x9e37_79b9) ^ (channel + seed).wrapping_mul(0x85eb_ca6b)).wrapping_mul(0xc2b2_ae35);
        (mixed >> 8) as f32 / (1 << 24) as f32
    };
    let rgba = (0..size.0 * size.1).map(|texel| [hash(texel, 0), hash(texel, 1), hash(texel, 2), 1.0]).collect();
    Arc::new(ImageRes::new(size.0, size.1, rgba, false))
}

/// Micro Details on the earlier model match the CPU: the Sobel, Standard and Smooth curvature
/// of a height and a normal image (Sobel's normal DirectX, with the detail sizes blurring the
/// micro curvature; Smooth's kernel and box blurs), a uniform height and an empty normal slot,
/// the occlusion of a height image over at most and over more than 16 steps, a radius that
/// occludes nothing and no baked occlusion; the bake's own detail sizes beside two micro
/// curvatures' in one mask; a texture and a custom grunge leave the earlier model as it is
#[test]
fn micro_details_match_the_cpu() {
    let Some(mut gpu) = headless() else { return };

    // A 512 bake: Smooth's sigmas reach the box blur, AO Radius 1 more than 16 steps
    const BAKE: u32 = 512;
    let mesh = Arc::new(primitives::plane(1.0, 1));
    let map = |phase: f32| -> Arc<Vec<f32>> {
        Arc::new((0..BAKE * BAKE).map(|texel| 0.5 + 0.2 * ((texel % BAKE) as f32 * 0.07 + phase).sin() * ((texel / BAKE) as f32 * 0.05).cos()).collect())
    };
    let baked = BakedMaps { resolution: BAKE, maps: BTreeMap::from([(BakedMap::Curvature, map(0.0)), (BakedMap::AmbientOcclusion, map(1.3))]) };
    let images = ImageStore::from([("height".to_string(), noise((101, 97), 1)), ("normal".to_string(), noise((89, 83), 2))]);
    let height = Some(Source::Image { name: "height".into(), normal_format: NormalFormat::OpenGl });
    let normal = Some(Source::Image { name: "normal".into(), normal_format: NormalFormat::DirectX });
    let micro = |kind| MicroDetails { enabled: true, ..MicroDetails::defaults(kind).unwrap() };
    let curvature = |micro: MicroDetails| Generator { detail: None, micro: Some(Box::new(micro)), ..earlier_generator(GeneratorKind::Curvature) };
    let images_of = |curvature_type| MicroDetails {
        curvature_type,
        height_source: height.clone(),
        normal_source: Some(Source::image("normal")),
        ..micro(GeneratorKind::Curvature)
    };
    let unbaked = BakedMaps::default();
    let cases = [
        (
            "Sobel with detail sizes",
            vec![Generator {
                micro: Some(Box::new(MicroDetails { normal_source: normal, curvature_intensity: 0.6, ..images_of(MicroCurvatureType::Sobel) })),
                ..earlier_generator(GeneratorKind::Curvature)
            }],
            &baked,
        ),
        ("Standard", vec![curvature(images_of(MicroCurvatureType::Standard))], &baked),
        ("Smooth", vec![curvature(MicroDetails { height_intensity: 4.0, ..images_of(MicroCurvatureType::Smooth) })], &baked),
        (
            "a uniform height and an empty normal",
            vec![curvature(MicroDetails {
                curvature_type: MicroCurvatureType::Standard,
                height_source: Some(Source::Uniform([0.3, 0.5, 0.7])),
                ..micro(GeneratorKind::Curvature)
            })],
            &baked,
        ),
        (
            "occlusion over more than 16 steps",
            vec![Generator {
                micro: Some(Box::new(MicroDetails { height_source: height.clone(), ao_radius: 1.0, ao_depth: 0.3, ..micro(GeneratorKind::AmbientOcclusion) })),
                ..earlier_generator(GeneratorKind::AmbientOcclusion)
            }],
            &baked,
        ),
        (
            "occlusion over 16 steps at most",
            vec![Generator {
                micro: Some(Box::new(MicroDetails {
                    height: true,
                    height_source: height.clone(),
                    ao_radius: 0.5,
                    ao_depth: 0.5,
                    ..micro(GeneratorKind::Dirt)
                })),
                ..earlier_generator(GeneratorKind::Dirt)
            }],
            &baked,
        ),
        (
            "an occlusion radius too short to occlude",
            vec![Generator {
                micro: Some(Box::new(MicroDetails { height_source: height.clone(), ao_radius: 0.1, ..micro(GeneratorKind::AmbientOcclusion) })),
                ..earlier_generator(GeneratorKind::AmbientOcclusion)
            }],
            &baked,
        ),
        (
            "occlusion without a baked map",
            vec![Generator {
                micro: Some(Box::new(MicroDetails { height_source: height.clone(), ao_radius: 1.0, ..micro(GeneratorKind::AmbientOcclusion) })),
                ..earlier_generator(GeneratorKind::AmbientOcclusion)
            }],
            &unbaked,
        ),
        (
            "a texture and a custom grunge, which the earlier model does not read",
            vec![Generator {
                detail: None,
                texture: Some(Box::new(TextureLayer { enabled: true, opacity: 0.8, source: height.clone(), ..TextureLayer::default() })),
                grunge: height.clone(),
                ..earlier_generator(GeneratorKind::Curvature)
            }],
            &baked,
        ),
        (
            "the bake's own detail sizes and two micro curvatures'",
            vec![
                earlier_generator(GeneratorKind::Curvature),
                Generator { micro: Some(Box::new(images_of(MicroCurvatureType::Sobel))), ..earlier_generator(GeneratorKind::Curvature) },
                Generator { micro: Some(Box::new(images_of(MicroCurvatureType::Standard))), ..earlier_generator(GeneratorKind::EdgeWear) },
            ],
            &baked,
        ),
    ];
    for (label, generators, baked) in cases {
        let mut project = Project::new("Micro Details", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, TILE));
        let owner = project.alloc_id();
        let fill = Fill { sources: BTreeMap::from([(Channel::BaseColor, Source::Uniform([0.9, 0.6, 0.3]))]), ..Default::default() };
        let mut layer = Layer::new(owner, "Micro", LayerKind::Fill(fill), &[Channel::BaseColor]);
        let mut mask = Mask::new(MaskBackground::Black);
        for (index, generator) in generators.into_iter().enumerate() {
            let mut generated = Effect::new(project.alloc_id(), EffectKind::Generator(generator));
            if index > 0 {
                generated.blend = BlendMode::Multiply;
            }
            mask.effects.push(generated);
        }
        layer.mask = Some(mask);
        project.insert_layer(0, layer, None, false).unwrap();

        let pixels = PixelStore::default();
        let mut case = OracleCase::new(&project, &pixels, baked, &images, &mesh);
        case.mask_owner = Some(owner);
        assert_matches_cpu(&mut gpu, &case, Tolerance::NEIGHBOURHOOD, label);
    }
}

#[test]
fn releasing_sets_drops_their_micro_maps() {
    let Some(gpu) = headless() else { return };
    let mut compositor = super::GpuCompositor::new(&gpu.device);
    let mut project = Project::new("Micro map lifetime", "builtin:plane");
    project.texture_sets.push(TextureSet::new("Plane", 0, TILE));
    let mut program = super::CompositeProgram::try_compile_region(&project, &PixelStore::default(), 0, None).unwrap();
    program.micro.requests.push(super::MicroRequest {
        micro: MicroDetails::defaults(GeneratorKind::Curvature).unwrap(),
        height: None,
        normal: None,
        curvature: true,
        occlusion: false,
    });
    let mut handles = Vec::new();
    for set in 0..6 {
        let maps =
            super::MicroGpu::maps(&mut compositor.micro, (&gpu.device, &gpu.queue), (set, true), &program, (&compositor.default_baked, &[])).unwrap().unwrap();
        handles.push(Arc::downgrade(&maps));
    }

    compositor.release_inputs(1);
    compositor.retain_texture_sets(3);

    let retained: Vec<_> = handles.iter().enumerate().filter_map(|(set, handle)| (handle.strong_count() > 0).then_some(set)).collect();
    assert_eq!(retained, [0, 2]);

    compositor.clear_baked_inputs();
    assert!(handles.iter().all(|handle| handle.strong_count() == 0));
}

/// A GPU error while a brush stroke starts leaves no micro maps or curvature helper behind: an upload
/// that failed would otherwise stay cached unfilled, and the next stroke would read it (every other
/// cached input is freed the same way)
#[test]
fn a_failed_brush_start_drops_the_micro_maps() {
    let Some(mut gpu) = headless() else { return };
    let mut project = Project::new("Micro maps after a failed start", "builtin:plane");
    project.texture_sets.push(TextureSet::new("Plane", 0, TILE));
    let mut program = super::CompositeProgram::try_compile_region(&project, &PixelStore::default(), 0, None).unwrap();
    program.micro.requests.push(super::MicroRequest {
        micro: MicroDetails::defaults(GeneratorKind::Curvature).unwrap(),
        height: None,
        normal: None,
        curvature: true,
        occlusion: false,
    });
    let mut compositor = super::GpuCompositor::new(&gpu.device);
    let maps = super::MicroGpu::maps(&mut compositor.micro, (&gpu.device, &gpu.queue), (0, true), &program, (&compositor.default_baked, &[])).unwrap().unwrap();
    let cached = Arc::downgrade(&maps);
    drop(maps);
    assert!(cached.strong_count() > 0, "the compositor caches the maps it built");

    // The curvature helper a pickup composite builds on first use, whose buffer the failure may have hit
    compositor.curvature.as_mut().unwrap().gpu = Some(crate::gpu_curvature::CurvatureGpu::new(&gpu.device));
    *gpu.renderer.compositor_slot() = Some(compositor);

    let mesh = Arc::new(primitives::plane(1.0, 1));
    let input = crate::gpu_brush::BrushInput {
        mesh: mesh.clone(),
        bvh: Arc::new(texturecraft_geom::Bvh::new(&mesh)),
        uv: Arc::new(texturecraft_geom::UvGBuffer::new(&mesh, 0, 64, 64).unwrap()),
        material: 0,
        depth: None,
        settings: texturecraft_paint::BrushSettings::default(),
        alpha_image: None,
        stencil: None,
        limit: None,
        clone: None,
        smudge: None,
    };
    gpu.renderer.fail_next_gpu_attempts(1);

    assert!(gpu.renderer.start_gpu_brush(&gpu.device, &gpu.queue, input).is_err());
    assert_eq!(cached.strong_count(), 0, "the failed start dropped the micro maps");
    let compositor = gpu.renderer.compositor_slot().as_ref().unwrap();
    assert!(compositor.curvature.as_ref().unwrap().gpu.is_none(), "the failed start dropped the curvature helper");
}

#[test]
fn micro_map_binding_limits_decline_before_creating_the_layout() {
    let mut project = Project::new("Micro binding limits", "builtin:plane");
    project.texture_sets.push(TextureSet::new("Plane", 0, TILE));
    let mut program = super::CompositeProgram::try_compile_region(&project, &PixelStore::default(), 0, None).unwrap();
    program.micro.requests.push(super::MicroRequest {
        micro: MicroDetails::defaults(GeneratorKind::Curvature).unwrap(),
        height: None,
        normal: None,
        curvature: true,
        occlusion: false,
    });

    for (buffers, textures) in [(6, 2), (7, 1)] {
        let limits = wgpu::Limits { max_storage_buffers_per_shader_stage: buffers, max_storage_textures_per_shader_stage: textures, ..Default::default() };
        let (device, queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor { required_limits: limits, ..Default::default() });
        let placeholder = super::empty_maps(&device);
        let mut gpu = None;

        let result = super::MicroGpu::maps(&mut gpu, (&device, &queue), (0, true), &program, (&placeholder, &[]));

        assert!(matches!(result, Err(error) if error.contains("binding limits")));
        assert!(gpu.is_none(), "no Micro Details layout should be created");
    }
}

#[test]
fn micro_map_size_includes_the_metadata_row() {
    let (device, queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor { required_limits: wgpu::Limits::default(), ..Default::default() });
    let placeholder = super::empty_maps(&device);
    let mut project = Project::new("Micro texture budget", "builtin:plane");
    project.texture_sets.push(TextureSet::new("Plane", 0, TILE));
    let mut program = super::CompositeProgram::try_compile_region(&project, &PixelStore::default(), 0, None).unwrap();
    let request = super::MicroRequest {
        micro: MicroDetails::defaults(GeneratorKind::Curvature).unwrap(),
        height: None,
        normal: None,
        curvature: false,
        occlusion: false,
    };
    program.micro.requests = vec![request; 2];
    // The default limits' largest side: the metadata row needs one more
    const BAKE_SIDE: u32 = 8192;
    let mut maps = std::array::from_fn(|_| None);
    maps[2] = Some(Arc::new(vec![0.0]));
    let mut heights = [0; super::super::SEPARATE_MAPS];
    heights[2] = BAKE_SIDE;
    program.baked = Some(super::super::BakedInputs { width: BAKE_SIDE, height: BAKE_SIDE, maps, rows: std::array::from_fn(|_| None), heights });
    let mut gpu = None;

    let result = super::MicroGpu::maps(&mut gpu, (&device, &queue), (0, true), &program, (&placeholder, &[]));

    assert!(matches!(result, Err(error) if error.contains("texture dimensions")));
    assert!(gpu.is_none(), "an oversized map also skips layout creation");
}

/// A micro height read from an anchor point matches the CPU: the anchor's height under the
/// reader, gathered over the whole set, feeds the micro curvature and its detail sizes
#[test]
fn a_micro_height_read_from_an_anchor_matches_the_cpu() {
    let Some(mut gpu) = headless() else { return };
    const BAKE: u32 = 256;
    let curvature = (0..BAKE * BAKE).map(|texel| 0.5 + 0.2 * ((texel % BAKE) as f32 * 0.07).sin() * ((texel / BAKE) as f32 * 0.05).cos()).collect();
    let baked = BakedMaps { resolution: BAKE, maps: BTreeMap::from([(BakedMap::Curvature, Arc::new(curvature))]) };
    let images = ImageStore::from([("height".to_string(), noise((53, 47), 3))]);
    let mut project = Project::new("Micro anchor", "builtin:plane");
    project.texture_sets.push(TextureSet::new("Plane", 0, TILE));

    // A height fill with an anchor point after it, under a layer whose mask reads it as its micro height
    let height = project.alloc_id();
    let fill = Fill { sources: BTreeMap::from([(Channel::Height, Source::image("height"))]), ..Default::default() };
    let mut layer = Layer::new(height, "Height", LayerKind::Fill(fill), &[Channel::BaseColor, Channel::Height]);
    let anchor = project.alloc_id();
    layer.content_effects.push(Effect::new(anchor, EffectKind::Anchor));
    project.insert_layer(0, layer, None, false).unwrap();
    let owner = project.alloc_id();
    let fill = Fill { sources: BTreeMap::from([(Channel::BaseColor, Source::Uniform([0.9, 0.6, 0.3]))]), ..Default::default() };
    let mut layer = Layer::new(owner, "Micro", LayerKind::Fill(fill), &[Channel::BaseColor]);
    let micro = MicroDetails {
        enabled: true,
        normal: false,
        height_source: Some(Source::Anchor { anchor, channel: Channel::Height, ramp: Vec::new() }),
        ..MicroDetails::defaults(GeneratorKind::Curvature).unwrap()
    };
    let mut mask = Mask::new(MaskBackground::Black);
    let generator = Generator { micro: Some(Box::new(micro)), ..earlier_generator(GeneratorKind::Curvature) };
    mask.effects.push(Effect::new(project.alloc_id(), EffectKind::Generator(generator)));
    layer.mask = Some(mask);
    project.insert_layer(0, layer, None, false).unwrap();
    let pixels = PixelStore::default();

    // A cube's UV islands leave texels uncovered, which the anchor's heights border
    for (label, mesh) in [("plane", primitives::plane(1.0, 1)), ("cube", primitives::cube(1.0).unwrap())] {
        let mesh = Arc::new(mesh);
        let mut case = OracleCase::new(&project, &pixels, &baked, &images, &mesh);
        case.mask_owner = Some(owner);

        assert_matches_cpu(&mut gpu, &case, Tolerance::NEIGHBOURHOOD, &format!("a micro height read from an anchor point on a {label}"));
    }
}

/// A layer whose mask reads anchor point `anchor`'s height as a Curvature's micro height
fn anchor_reader(project: &mut Project, anchor: LayerId) -> Layer {
    let fill = Fill { sources: BTreeMap::from([(Channel::BaseColor, Source::Uniform([0.9, 0.6, 0.3]))]), ..Default::default() };
    let mut layer = Layer::new(project.alloc_id(), "Micro", LayerKind::Fill(fill), &[Channel::BaseColor]);
    let micro = MicroDetails::defaults(GeneratorKind::Curvature).map(|defaults| MicroDetails {
        enabled: true,
        normal: false,
        height_source: Some(Source::Anchor { anchor, channel: Channel::Height, ramp: Vec::new() }),
        ..defaults
    });
    let mut mask = Mask::new(MaskBackground::Black);
    let generator = Generator { micro: micro.map(Box::new), ..earlier_generator(GeneratorKind::Curvature) };
    mask.effects.push(Effect::new(project.alloc_id(), EffectKind::Generator(generator)));
    layer.mask = Some(mask);
    layer
}

/// A height fill of the "height" image with an anchor point after it: the layer and the anchor
fn anchored_height(project: &mut Project) -> (Layer, LayerId) {
    let fill = Fill { sources: BTreeMap::from([(Channel::Height, Source::image("height"))]), ..Default::default() };
    let mut layer = Layer::new(project.alloc_id(), "Height", LayerKind::Fill(fill), &[Channel::BaseColor, Channel::Height]);
    let anchor = project.alloc_id();
    layer.content_effects.push(Effect::new(anchor, EffectKind::Anchor));
    (layer, anchor)
}

#[test]
fn a_live_brush_declines_gpu_micro_height_anchor_captures() {
    let (device, _) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
    let mut project = Project::new("Live micro anchor", "builtin:plane");
    project.texture_sets.push(TextureSet::new("Plane", 0, TILE));
    let donor_id = project.alloc_id();
    let mut donor = Layer::new(donor_id, "Donor", LayerKind::Paint, &[Channel::Height]);
    let anchor = project.alloc_id();
    donor.content_effects.push(Effect::new(anchor, EffectKind::Anchor));
    project.insert_layer(0, donor, None, false).unwrap();
    let reader = anchor_reader(&mut project, anchor);
    let reader_id = reader.id;
    project.insert_layer(0, reader, None, false).unwrap();
    let pixels = PixelStore::default();
    let alpha = super::texture(&device, "live alpha", [TILE, TILE, 1], wgpu::TextureFormat::R16Uint, wgpu::TextureUsages::TEXTURE_BINDING);
    let brush = super::super::LiveBrush {
        target: super::super::LiveBrushTarget::Layer { layer: donor_id, values: BTreeMap::from([(Channel::Height, [0.5; 3])]) },
        opacity: 1.0,
        erase: false,
        alpha: alpha.create_view(&Default::default()),
        stencil: None,
        carried: Default::default(),
    };

    let material = super::CompositeProgram::try_compile_with_brush(&project, &pixels, 0, None, Some(brush.clone()));
    let mask = super::CompositeProgram::try_compile_mask_preview(&project, &pixels, 0, reader_id, None, Some(brush));
    let committed = super::CompositeProgram::try_compile_region(&project, &pixels, 0, None).unwrap();

    assert!(matches!(material, Err(error) if error.contains("Live paint with micro height anchors")));
    assert!(matches!(mask, Err(error) if error.contains("Live paint with micro height anchors")));
    assert!(!committed.micro.captures.is_empty(), "committed paint still uses the GPU capture");
}

#[test]
fn successive_micro_anchor_readers_limit_whole_set_captures() {
    let mut project = Project::new("Micro anchors", "builtin:plane");
    project.texture_sets.push(TextureSet::new("Plane", 0, TILE));
    let pixels = PixelStore::default();

    for _ in 0..5 {
        let (height, anchor) = anchored_height(&mut project);
        project.insert_layer(0, height, None, false).unwrap();
        let reader = anchor_reader(&mut project, anchor);
        project.insert_layer(0, reader, None, false).unwrap();
    }

    let result = super::CompositeProgram::try_compile_region(&project, &pixels, 0, None);

    assert_eq!(result.err(), Some("The micro height captures exceed the whole-set pass budget."));
}

fn advance_warm_page(job: &crate::gpu_composite::MaterialCacheJob, mut step: impl FnMut()) {
    // Bound idle retries independently of the time a cold driver spends compiling a step
    const MAX_POLLS: usize = 12_000;
    for _ in 0..MAX_POLLS {
        step();
        if job.state() != crate::gpu_composite::MaterialCacheState::Pending {
            return;
        }

        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn warm_micro_anchor_readers_with_different_bake_inputs_finish_their_page() {
    use crate::gpu_composite::{CompositeRegion, MaterialCacheJob, MaterialCacheState};

    let Some(mut gpu) = headless() else { return };
    let mut project = Project::new("Micro anchor upload", "builtin:plane");
    project.texture_sets.push(TextureSet::new("Plane", 0, TILE));
    for first in [true, false] {
        let (height, anchor) = anchored_height(&mut project);
        project.insert_layer(0, height, None, false).unwrap();
        let mut reader = anchor_reader(&mut project, anchor);
        if first {
            let selection = texturecraft_core::ColorSelection::new(vec![[1.0; 3]], 0.1);
            reader.mask.as_mut().unwrap().effects.push(Effect::new(project.alloc_id(), EffectKind::ColorSelection(selection)));
        }
        project.insert_layer(0, reader, None, false).unwrap();
    }
    let active = project.alloc_id();
    project.insert_layer(0, Layer::new(active, "Active", LayerKind::Paint, &[Channel::BaseColor]), None, false).unwrap();

    let mut program = super::CompositeProgram::try_compile_region(&project, &PixelStore::default(), 0, None).unwrap();
    let mesh = Arc::new(primitives::plane(1.0, 1));
    let gbuf = Arc::new(texturecraft_geom::UvGBuffer::new(&mesh, 0, TILE, TILE).unwrap());
    let baked = BakedMaps {
        resolution: TILE,
        maps: BTreeMap::from([
            (BakedMap::Id, Arc::new(vec![1.0; (TILE * TILE * 3) as usize])),
            (BakedMap::Curvature, Arc::new(vec![0.5; (TILE * TILE) as usize])),
        ]),
    };
    program.set_surface_inputs(&mesh, &gbuf, Some(&baked)).unwrap();
    program.set_tile_images(&ImageStore::from([("height".into(), noise((TILE, TILE), 3))]));

    let captures: Vec<_> = program.micro.captures.iter().map(|capture| capture.program.id_bake.is_some()).collect();

    assert_eq!(captures, [false, true], "only the second anchored stack includes Color Selection");

    program.cache_material_below(active, Arc::default(), 0, None);
    assert!(program.has_material_below(), "the warmup fixture must schedule lower material");

    let program = Arc::new(program);
    let job = MaterialCacheJob::new(CompositeRegion::from_pixels([0, 0], [TILE, TILE]));
    gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[((TILE, TILE), 0)], 1);
    advance_warm_page(&job, || gpu.renderer.warm_material_below(&gpu.device, &gpu.queue, 0, &program, &job));

    assert_eq!(job.state(), MaterialCacheState::Ready, "the second reader's upload never finished");
}

/// A stack with a micro anchor capture under a blur keeps a stroke's paint tiles from frame to
/// frame, and its background whole-set pre-pass resumes at the stripe where it yielded
#[test]
fn a_micro_anchor_stack_keeps_stroke_tiles_and_resumes_its_warm_pre_pass() {
    use crate::gpu_composite::{CompositeRegion, GpuCompositor, MaterialCacheJob, MaterialCacheState, PRE_PASS_TEST_STRIPE_ROWS};
    use crate::gpu_neighbourhood::WHOLE_SET_TEST_REACH;
    let Some(mut gpu) = headless() else { return };
    let size = 2 * TILE;
    let color = Channel::BaseColor;
    let mut project = Project::new("Micro anchor stroke", "builtin:plane");
    project.texture_sets.push(TextureSet::new("Plane", 0, size));
    let (height, anchor) = anchored_height(&mut project);
    project.insert_layer(0, height, None, false).unwrap();
    let reader = anchor_reader(&mut project, anchor);
    project.insert_layer(0, reader, None, false).unwrap();
    let blur = project.alloc_id();
    let mut layer = Layer::new(blur, "Blur", LayerKind::Paint, &[color]);
    layer.content_effects.push(Effect::new(project.alloc_id(), EffectKind::Filter(texturecraft_core::Filter::Blur { radius: 48.0, wrap: false })));
    project.insert_layer(0, layer, None, false).unwrap();
    let active = project.alloc_id();
    project.insert_layer(0, Layer::new(active, "Active", LayerKind::Paint, &[color]), None, false).unwrap();
    let mut pixels = PixelStore::default();
    for y in 0..size {
        for x in 0..size {
            pixels.layer_mut(blur, color, (size, size)).set(x, y, &[(x * 400) as u16, (y * 400) as u16, 0, u16::MAX]);
        }
    }
    pixels.layer_mut(active, color, (size, size)).set(10, 10, &[40_000, 0, 0, u16::MAX]);
    let mesh = Arc::new(primitives::plane(1.0, 1));
    let gbuf = Arc::new(texturecraft_geom::UvGBuffer::new(&mesh, 0, size, size).unwrap());
    let baked = BakedMaps { resolution: size, maps: BTreeMap::from([(BakedMap::Curvature, Arc::new(vec![0.5; (size * size) as usize]))]) };
    let images = ImageStore::from([("height".into(), noise((size, size), 3))]);
    let compile = |region| {
        WHOLE_SET_TEST_REACH.set(Some(1));
        let program = super::CompositeProgram::try_compile_region(&project, &pixels, 0, region);
        WHOLE_SET_TEST_REACH.set(None);
        let mut program = program.unwrap();
        program.set_surface_inputs(&mesh, &gbuf, Some(&baked)).unwrap();
        program.set_tile_images(&images);
        assert!(program.micro.captures_anchors());
        program
    };
    let (device, queue) = (&gpu.device, &gpu.queue);

    let stroke = compile(Some(CompositeRegion::from_pixels([0, 0], [64, 64])));
    gpu.renderer.set_texture_sets(device, queue, &[((size, size), 0)], 1);
    gpu.renderer.composite_on_gpu(device, queue, 0, &stroke).unwrap();
    let tiles = gpu.renderer.paint_tile_buffer().expect("a regional draw keeps its tiles");
    gpu.renderer.composite_on_gpu(device, queue, 0, &stroke).unwrap();

    assert_eq!(gpu.renderer.paint_tile_buffer(), Some(tiles), "the capture's own draws leave the stroke's tiles");

    let mut program = compile(None);
    program.cache_material_below(active, Arc::default(), 0, None);
    assert!(program.has_material_below(), "the warmup fixture must schedule lower material");
    let program = Arc::new(program);
    let job = MaterialCacheJob::new(CompositeRegion::from_pixels([0, 0], [size, size]));
    let mut compositor = GpuCompositor::new(device);
    compositor.make_room(0);

    // The blur's pair of paint tiles and the active layer's tile fill an upload; the stripes each read at least that much
    compositor.paint_word_limit = Some(3 * 64 * 64 * 2 + 32);
    PRE_PASS_TEST_STRIPE_ROWS.set(Some(32));

    // The input uploads finish on a worker; the pre-pass then yields at each upload limit
    advance_warm_page(&job, || {
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let step = compositor.prepare_material_below((device, queue), &program, (0, (size, size), 0), &job);
        if let Err(error) = step {
            assert_eq!(error, crate::gpu_composite::GPU_PIPELINES_PENDING);
        }
    });
    PRE_PASS_TEST_STRIPE_ROWS.set(None);

    assert_eq!(job.state(), MaterialCacheState::Ready, "each step starts the pre-pass over at its first stripe");
}

/// Micro height readers inside folders match the CPU (a sibling's anchor, the folder's own mask
/// anchor), and so do readers after and between the two draws of an instanced folder's anchor; a
/// reader inside an instanced folder, drawn twice, composes on the CPU
#[test]
fn micro_anchor_readers_in_folders_and_instances() {
    let Some(mut gpu) = headless() else { return };
    let channels = [Channel::BaseColor, Channel::Height];
    let mesh = Arc::new(primitives::plane(1.0, 1));
    let baked = BakedMaps {
        resolution: 128,
        maps: BTreeMap::from([(BakedMap::Curvature, Arc::new((0..128 * 128).map(|texel| 0.5 + 0.1 * ((texel % 128) as f32 * 0.09).sin()).collect()))]),
    };
    let images = ImageStore::from([("height".to_string(), noise((53, 47), 3))]);
    let project = || {
        let mut project = Project::new("Micro anchor", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, TILE));
        project
    };
    let folder = |project: &mut Project| {
        let id = project.alloc_id();
        project.insert_layer(0, Layer::new(id, "Folder", LayerKind::folder(), &channels), None, false).unwrap();
        id
    };

    // An instance of `source` in a folder that scales and turns it, so its draw publishes another height
    let instance_of = |project: &mut Project, source: LayerId| {
        let around = folder(project);
        if let Some(LayerKind::Group { contents, .. }) = project.layers.get_mut(&around).map(|layer| &mut layer.kind) {
            *contents = ContentsOffset { scale: 2.0, rotation: 30.0 };
        }
        let instance = project.alloc_id();
        project.insert_layer(0, Layer::new(instance, "Instance", LayerKind::Instance { source }, &channels), Some(around), true).unwrap();
    };

    // A reader beside the anchor's layer inside a folder
    let mut inside = project();
    let group = folder(&mut inside);
    let (height, anchor) = anchored_height(&mut inside);
    inside.insert_layer(0, height, Some(group), true).unwrap();
    let reader = anchor_reader(&mut inside, anchor);
    let sibling = inside.insert_layer(0, reader, Some(group), true).unwrap();

    // A reader inside a folder whose own mask holds the anchor
    let mut masked = project();
    let group = folder(&mut masked);
    let anchor = masked.alloc_id();
    let mut mask = Mask::new(MaskBackground::Black);
    let fill = EffectKind::Fill { source: Source::image("height"), projection: Projection::default(), sampling: Sampling::SAVED_BEFORE };
    mask.effects.push(Effect::new(masked.alloc_id(), fill));
    mask.effects.push(Effect::new(anchor, EffectKind::Anchor));
    masked.layers.get_mut(&group).unwrap().mask = Some(mask);
    let reader = anchor_reader(&mut masked, anchor);
    let under_mask = masked.insert_layer(0, reader, Some(group), true).unwrap();

    // An instanced folder publishes its anchor twice; the reader after both reads the last
    let mut instanced = project();
    let group = folder(&mut instanced);
    let (height, anchor) = anchored_height(&mut instanced);
    instanced.insert_layer(0, height, Some(group), true).unwrap();
    instance_of(&mut instanced, group);
    let reader = anchor_reader(&mut instanced, anchor);
    let after = instanced.insert_layer(0, reader, None, false).unwrap();

    // A reader between the two: it reads the first, the instance's draw after it hidden
    let mut between = project();
    let group = folder(&mut between);
    let (height, anchor) = anchored_height(&mut between);
    between.insert_layer(0, height, Some(group), true).unwrap();
    let reader = anchor_reader(&mut between, anchor);
    let before = between.insert_layer(0, reader, None, false).unwrap();
    instance_of(&mut between, group);

    let pixels = PixelStore::default();
    let cases = [
        ("inside a folder", &inside, sibling),
        ("under its folder's mask anchor", &masked, under_mask),
        ("after an instance", &instanced, after),
        ("between an instance's draws", &between, before),
    ];
    for (label, project, owner) in cases {
        let mut case = OracleCase::new(project, &pixels, &baked, &images, &mesh);
        case.mask_owner = Some(owner);

        assert_matches_cpu(&mut gpu, &case, Tolerance::NEIGHBOURHOOD, &format!("a micro anchor reader {label}"));
    }

    // The reader inside the instanced folder: drawn twice, it composes on the CPU
    let reader = anchor_reader(&mut instanced, anchor);
    instanced.insert_layer(0, reader, Some(group), true).unwrap();
    let compiled = super::super::CompositeProgram::try_compile_region(&instanced, &pixels, 0, None);
    assert_eq!(compiled.err(), Some("A micro height reader drawn more than once uses CPU compositing."));
}
