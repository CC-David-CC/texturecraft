//! P3b: the generator kinds that read the whole map (UV Border Distance, Dripping Rust, UV
//! Random Color and UV Checker; compose's `whole_map_generator`). Each reads a field compose
//! builds once per layout and settings (`GeneratorMaps::field`); the GPU builds the same field in
//! passes of its own before the composite ([`GeneratorFieldsGpu`], shaders/generator_p3b.wgsl)
//! and the composite reads it at the texel (shaders/generator_p3b_sample.wgsl, binding 17).
//!
//! The UV islands are numbered on the CPU, as `TrianglePartition::uv_islands` numbers them: the
//! per-island values hash that number. Everything per texel runs on the GPU: the coverage, the
//! exact distance transform per UV tile block, the box blurs, the occlusion and grunge, the drips.
//!
//! Declined (composed on the CPU): wear, light or section controls on these kinds, which compose
//! as other kinds do. A UV tile with a resolution of its own builds at its block's scale.

#[path = "gpu_generator_p3b/field_plan.rs"]
pub(crate) mod field_plan;
#[path = "gpu_generator_p3b/field_request.rs"]
pub(crate) mod field_request;
#[path = "gpu_generator_p3b/generator_fields_gpu.rs"]
mod fields_gpu;
#[path = "gpu_generator_p3b/field_params.rs"]
mod params;

use texturecraft_compose::field_recipe;
use texturecraft_core::{Generator, GeneratorKind, KindControls, ProceduralKind};

pub(crate) use field_plan::FieldPlan;
use field_request::FieldRequest;
pub(crate) use fields_gpu::GeneratorFieldsGpu;

use super::generator_p3a::GENERATOR_KIND_OPCODE;
use super::{Operation, ProceduralInputs};

/// The kinds in `procedural[0]` (the same constants in generator_p3b_sample.wgsl)
const BORDER_DISTANCE: u32 = 5;
const DRIPPING_RUST: u32 = 6;
const RANDOM_COLOR: u32 = 7;
const CHECKER: u32 = 8;
/// The kinds this module lowers, by `procedural[0]`
pub(super) const FIELD_KINDS: std::ops::Range<u32> = BORDER_DISTANCE..CHECKER + 1;

/// Whether `kind` reads a whole-map field
pub(super) fn is_field_kind(kind: GeneratorKind) -> bool {
    matches!(kind, GeneratorKind::UvBorderDistance | GeneratorKind::DrippingRust | GeneratorKind::UvRandomColor | GeneratorKind::UvChecker)
}

/// Whether `op` reads a whole-map field
pub(super) fn reads_field(op: &Operation) -> bool {
    op.ids[1] == GENERATOR_KIND_OPCODE && FIELD_KINDS.contains(&op.procedural[0])
}

/// A whole-map kind's generator operation: its field's layer in `procedural[1]`, its finish in
/// `high` (Border Distance's balance and contrast, Dripping Rust's spreading and contrast). None
/// where its ramp would not be its field's (wear, light or section controls).
pub(super) fn operation(generator: &Generator, inputs: &mut ProceduralInputs) -> Option<Operation> {
    // The CPU computes wear, light and section controls before a kind's own (P1 takes those generators first)
    if super::generator_p1::takes(generator) {
        return None;
    }

    let mut controls = generator.kind_controls()?;

    // The composite applies the finish after sampling the shared field
    let (kind, finish, seed) = match &mut controls {
        KindControls::BorderDistance(border) => {
            let finish = [border.balance, border.contrast];
            border.balance = 0.0;
            border.contrast = 0.0;
            (BORDER_DISTANCE, finish, 0)
        }
        KindControls::DrippingRust(rust) => {
            field_recipe::rust_grunge().filter(|grunge| grunge.0 == ProceduralKind::Grunge)?;
            let finish = [rust.spreading, rust.contrast];
            rust.spreading = 0.0;
            rust.contrast = 0.0;
            (DRIPPING_RUST, finish, generator.seed)
        }
        KindControls::UvRandomColor(_) => (RANDOM_COLOR, [0.0; 2], generator.seed),
        KindControls::UvChecker(_) => (CHECKER, [0.0; 2], generator.seed),
        _ => return None,
    };

    let request = FieldRequest { controls, seed };
    let layer = match inputs.p3b_fields.iter().position(|existing| *existing == request) {
        Some(layer) => layer,
        None => {
            inputs.p3b_fields.push(request);
            inputs.p3b_fields.len() - 1
        }
    };

    let mut op = Operation {
        ids: [0, GENERATOR_KIND_OPCODE, generator.seed, u32::from(generator.invert)],
        high: [finish[0], finish[1], 0.0, 0.0],
        // The global balance and contrast stay neutral: these kinds have none (Generator::applied_global)
        projection: [1.0, generator.offset, 0.5, 0.0],
        procedural: [kind, layer as u32, 0, 0],
        ..bytemuck::Zeroable::zeroed()
    };

    // Coarser than the UV tile: the ramps averaged over cells (generator_region), never blurred
    op.spatial[2] = u32::from(generator.resolution.can_reduce());
    let cell = generator.resolution.cell(inputs.resolution, inputs.texture_set);
    if cell >= 2 {
        inputs.generator_stages.push((None, cell));
        op.spatial[1] = inputs.generator_stages.len() as u32;

        // P8: the cells at each further UV tile scale
        let levels = inputs.levels.iter().map(|&resolution| (None, generator.resolution.cell(resolution, inputs.texture_set))).collect();
        inputs.generator_levels.push(levels);
    }
    op.high.iter().chain(&op.projection).all(|value| value.is_finite()).then_some(op)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    #![allow(clippy::unwrap_used)] // Tests: a fixture that does not build fails the test

    use std::collections::BTreeMap;
    use std::sync::Arc;

    use texturecraft_compose::{BakedMaps, ImageStore, PixelStore};
    use texturecraft_core::{
        BakedMap, BorderDistanceParameters, Channel, DrippingRustParameters, Effect, EffectKind, Fill, Generator, GeneratorKind, KindControls, Layer, LayerId,
        LayerKind, LightParameters, Mask, MaskBackground, OutputResolution, Project, SectionParameters, Source, TextureSet, UvCheckerParameters,
        UvRandomColorParameters, WearParameters,
    };
    use texturecraft_geom::glam::Vec2;
    use texturecraft_geom::{Mesh, primitives};

    use super::super::oracle::{OracleCase, Tolerance, assert_matches_cpu, headless};
    use super::super::{CompositeRegion, ProceduralInputs, TilePatterns, generator_operation};

    /// A `kind` generator with `controls`
    fn generator(controls: KindControls) -> Generator {
        Generator { controls: Some(Box::new(controls.clone())), ..Generator::new(controls.kind()) }
    }

    /// One fill layer per generator, its channel at `value` under a black mask holding the generator
    fn masked_fills(project: &mut Project, generators: Vec<(Channel, Generator)>) -> Vec<LayerId> {
        let channels: Vec<Channel> = project.texture_sets[0].channels.iter().map(|&(channel, _)| channel).collect();
        generators
            .into_iter()
            .map(|(channel, generator)| {
                let owner = project.alloc_id();
                let fill = Fill { sources: BTreeMap::from([(channel, Source::Uniform([0.83; 3]))]), ..Default::default() };
                let mut layer = Layer::new(owner, "Masked", LayerKind::Fill(fill), &channels);
                let mut mask = Mask::new(MaskBackground::Black);
                mask.effects.push(Effect::new(project.alloc_id(), EffectKind::Generator(generator)));
                layer.mask = Some(mask);
                project.insert_layer(0, layer, None, false).unwrap();
                owner
            })
            .collect()
    }

    /// The field kernels parse and validate without an adapter (the composite's field read is in the pipelines' naga check)
    #[test]
    fn field_shaders_validate_without_an_adapter() {
        let source = [include_str!("shaders/noise.wgsl"), include_str!("shaders/generator_p3b.wgsl")].join("\n");
        let module = naga::front::wgsl::parse_str(&source).unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::default())
            .validate(&module)
            .unwrap_or_else(|error| panic!("{error:?}"));
    }

    /// The plain kinds lower to one field each, shared when equal; wear, light or section controls
    /// take P1's paths instead of a field
    #[test]
    fn whole_map_kinds_lower_to_shared_fields_and_decline_what_they_do_not_build() {
        let (mut inputs, mut patterns) = (ProceduralInputs::new(64), TilePatterns::default());
        let checker = Generator::new(GeneratorKind::UvChecker);
        let first = generator_operation(&checker, &mut inputs, &mut patterns).unwrap();
        let again = generator_operation(&checker, &mut inputs, &mut patterns).unwrap();
        let rust = generator_operation(&Generator::new(GeneratorKind::DrippingRust), &mut inputs, &mut patterns).unwrap();
        assert_eq!((first.procedural[1], again.procedural[1], rust.procedural[1]), (0, 0, 1), "equal fields share a layer");

        let sectioned = Generator { section: SectionParameters::defaults(GeneratorKind::Curvature), ..checker.clone() };
        let section = generator_operation(&sectioned, &mut inputs, &mut patterns).unwrap();
        assert!(section.ids[1] != super::GENERATOR_KIND_OPCODE && section.ext[0] != 0, "section controls take P1's path");
        assert_eq!(inputs.p3b_fields.len(), 2, "and build no field");
    }

    #[test]
    fn distinct_finishes_share_their_whole_map_field() {
        let mut inputs = ProceduralInputs::new(128);
        let mut patterns = TilePatterns::default();
        let mut finishes = Vec::new();
        let mut expected = Vec::new();

        for step in 1..=8 {
            let value = step as f32 / 10.0;
            for controls in [
                KindControls::BorderDistance(BorderDistanceParameters { balance: value, ..Default::default() }),
                KindControls::DrippingRust(DrippingRustParameters { spreading: value, ..Default::default() }),
            ] {
                let operation = generator_operation(&generator(controls), &mut inputs, &mut patterns).unwrap();
                finishes.push(operation.high[0]);
                expected.push(value);
            }
        }

        assert_eq!(finishes, expected);
        assert_eq!(inputs.p3b_fields.len(), 2, "only the field-building controls need an array layer");
    }

    /// UV Random Color, UV Checker (Random Colors, borders, grid, coarser resolution) and UV Border
    /// Distance (balance, contrast, invert, offset) over the cube's six UV islands, in the
    /// material, the Checker's mask preview and a partial update; and the kinds on wear, light and
    /// section controls, which the CPU computes ahead of their own
    #[test]
    fn island_kinds_match_the_cpu_on_the_cube() {
        let Some(mut gpu) = headless() else { return };
        let mesh = Arc::new(primitives::cube(1.0).unwrap());
        let mut project = Project::new("Islands", "builtin:cube");
        project.texture_sets.push(TextureSet::new("Cube", 0, 128));
        let checker = UvCheckerParameters { random_colors: true, grid_tile: 3, grid_opacity: 0.6, border_width: 0.4, ..Default::default() };
        let coarse_checker = Generator { resolution: OutputResolution { factor: -1, ..Default::default() }, ..generator(KindControls::UvChecker(checker)) };
        let border = BorderDistanceParameters { distance: 0.05, smoothness: 0.0, balance: 0.4, contrast: 0.3 };
        let layers = masked_fills(
            &mut project,
            vec![
                (Channel::BaseColor, generator(KindControls::UvRandomColor(UvRandomColorParameters::default()))),
                (Channel::Roughness, generator(KindControls::UvChecker(checker))),
                (Channel::Metallic, Generator { invert: true, offset: 0.05, ..generator(KindControls::BorderDistance(border)) }),
                (Channel::Height, coarse_checker),
            ],
        );
        let (pixels, baked, images) = (PixelStore::default(), BakedMaps::default(), ImageStore::default());
        let mut case = OracleCase::new(&project, &pixels, &baked, &images, &mesh);
        case.mask_owner = Some(layers[1]);
        case.region = Some(CompositeRegion { min: [40, 50], max: [90, 80] });

        assert_matches_cpu(&mut gpu, &case, Tolerance::POINT, "UV island kinds");

        // Wear, light and section controls come before the kinds' own (P1's paths)
        let mut project = Project::new("Islands on controls", "builtin:cube");
        project.texture_sets.push(TextureSet::new("Cube", 0, 128));
        let without_grunge = WearParameters::defaults(GeneratorKind::Dirt).map(|wear| WearParameters { grunge_amount: 0.0, edges_masking: 0.2, ..wear });
        let section = SectionParameters { invert: true, contrast: 0.4, ..SectionParameters::defaults(GeneratorKind::Position).unwrap() };
        let layers = masked_fills(
            &mut project,
            vec![
                (Channel::BaseColor, Generator { wear: without_grunge, ..Generator::new(GeneratorKind::UvRandomColor) }),
                (Channel::Roughness, Generator { light: LightParameters::defaults(GeneratorKind::Direction), ..Generator::new(GeneratorKind::UvChecker) }),
                (Channel::Metallic, Generator { section: Some(section), ..Generator::new(GeneratorKind::UvBorderDistance) }),
            ],
        );
        let mut case = OracleCase::new(&project, &pixels, &baked, &images, &mesh);
        case.mask_owner = Some(layers[1]);

        assert_matches_cpu(&mut gpu, &case, Tolerance::POINT, "UV island kinds on wear, light and section controls");
    }

    #[test]
    fn wide_border_distances_match_the_cpu_across_islands() {
        let Some(mut gpu) = headless() else { return };
        let mesh = Arc::new(primitives::cube(1.0).unwrap());
        let mut project = Project::new("Wide border", "builtin:cube");
        project.texture_sets.push(TextureSet::new("Cube", 0, 256));
        let controls = BorderDistanceParameters { distance: 1.0, ..Default::default() };
        let owners = masked_fills(&mut project, vec![(Channel::Roughness, generator(KindControls::BorderDistance(controls)))]);
        let (pixels, baked, images) = (PixelStore::default(), BakedMaps::default(), ImageStore::default());
        let mut case = OracleCase::new(&project, &pixels, &baked, &images, &mesh);
        case.mask_owner = Some(owners[0]);

        assert_matches_cpu(&mut gpu, &case, Tolerance::POINT, "wide border across UV islands");
    }

    /// UV Border Distance blurred by Smoothness, UV Checker's borders and Dripping Rust from a
    /// bake on a UV tile atlas of two tiles: each block's distances and blur stop at its edges,
    /// the checker reads the mesh's own UVs. The tiles share the set's resolution, have
    /// resolutions of their own (1002 half its block: its texels, blur radii, reaches and bake
    /// share scale), or share one resolution apart from the set's (every block at scale 1)
    #[test]
    fn border_blur_and_tile_blocks_match_the_cpu_on_uv_tiles() {
        let Some(mut gpu) = headless() else { return };
        const BAKE: u32 = 64;
        let occlusion: Vec<f32> = (0..BAKE * BAKE).map(|texel| 0.3 + 0.6 * (((texel % BAKE) + texel / BAKE) as f32 / (2 * BAKE) as f32)).collect();
        let baked = BakedMaps { resolution: BAKE, maps: BTreeMap::from([(BakedMap::AmbientOcclusion, Arc::new(occlusion))]) };
        let (pixels, images) = (PixelStore::default(), ImageStore::default());
        let layouts =
            [("one resolution", Vec::new()), ("a tile at half its block", vec![(1002, 64)]), ("both tiles apart from the set", vec![(1001, 64), (1002, 64)])];

        for (label, tile_resolutions) in layouts {
            let mut set = TextureSet::new("Tiles", 0, 128);
            set.uv_tiles = vec![1001, 1002];
            set.tile_resolutions.extend(tile_resolutions);
            let grid = set.tile_grid().unwrap();
            let mut mesh = Mesh::default();
            for column in 0..2 {
                let mut part = primitives::plane(1.0, 4);
                for position in &mut part.positions {
                    position.x += 1.5 * column as f32;
                    position.y = 0.3 * position.z;
                }
                let corner = Vec2::new(column as f32, 0.0);

                // An island inset in each tile, so the blur meets both the empty space and the block's edge
                part.map_material_uvs_with(0, |centroid, uv| {
                    let inset = uv * 0.8 + 0.05;
                    Vec2::from(set.to_atlas(&grid, (centroid + corner).to_array(), (inset + corner).to_array()))
                })
                .unwrap();
                mesh.append(&part).unwrap();
            }
            for submesh in &mut mesh.submeshes {
                submesh.material = 0;
            }
            let mesh = Arc::new(mesh);
            let mut project = Project::new("Tiles", "builtin:plane");
            project.texture_sets.push(set);
            let border = BorderDistanceParameters { distance: 0.4, smoothness: 1.0, balance: 0.5, contrast: 0.0 };
            let checker = UvCheckerParameters { grid_tile: 2, grid_opacity: 0.8, border_width: 0.6, ..Default::default() };
            let rust = DrippingRustParameters { spreading_smoothness: 1.0, drips_intensity: 1.0, ..Default::default() };
            masked_fills(
                &mut project,
                vec![
                    (Channel::BaseColor, generator(KindControls::BorderDistance(border))),
                    (Channel::Roughness, generator(KindControls::UvChecker(checker))),
                    (Channel::Metallic, generator(KindControls::DrippingRust(rust))),
                ],
            );
            let case = OracleCase::new(&project, &pixels, &baked, &images, &mesh);

            assert_matches_cpu(&mut gpu, &case, Tolerance::NEIGHBOURHOOD, &format!("UV tiles, {label}"));
        }
    }

    /// Dripping Rust over a strip that rises gently to a ridge, falls steeply past it and lies
    /// flat along the axis at its low end, in the material and the mask preview: from a baked
    /// occlusion dark just below the ridge on both sides (grunge, both blurs over the cover, drips
    /// that the ridge stops), with one tap landing halfway between texels, and on its defaults
    /// without a bake
    #[test]
    fn dripping_rust_matches_the_cpu_over_a_ridge() {
        let Some(mut gpu) = headless() else { return };
        const BAKE: u32 = 64;
        let mut mesh = primitives::plane(2.0, 32);
        for position in &mut mesh.positions {
            position.y = if position.z < -0.5 {
                0.5
            } else if position.z <= 0.0 {
                1.0 + position.z
            } else {
                1.0 - 8.0 * position.z
            };
        }
        let mesh = Arc::new(mesh);

        // The plane's rows run along z: dark bands on the gentle side below the ridge and just past it on the steep side
        let dark = |row: u32| (BAKE * 2 / 5..BAKE * 12 / 25).contains(&row) || (BAKE / 2 + 1..BAKE * 14 / 25).contains(&row);
        let occlusion: Vec<f32> = (0..BAKE * BAKE).map(|texel| if dark(texel / BAKE) { 0.3 } else { 0.95 }).collect();
        let baked = BakedMaps { resolution: BAKE, maps: BTreeMap::from([(BakedMap::AmbientOcclusion, Arc::new(occlusion))]) };
        let rust = DrippingRustParameters {
            spreading: 0.6,
            contrast: 0.4,
            spreading_smoothness: 0.6,
            drips_intensity: 1.0,
            drips_smoothness: 1.0,
            drips_samples: 12,
            axis: 1,
        };

        // One tap 1.5 texels up the rows of a 256 texel tile: reach is intensity × 90.86 / 8 (DRIP_LENGTH_2K)
        let half_tap = DrippingRustParameters { drips_intensity: 12.0 / 90.86, drips_samples: 1, spreading_smoothness: 0.0, drips_smoothness: 0.0, ..rust };
        let (pixels, images) = (PixelStore::default(), ImageStore::default());
        let cases = [
            ("Dripping Rust from a bake", rust, baked.clone()),
            ("Dripping Rust with a tap between texels", half_tap, baked),
            ("Dripping Rust without a bake", DrippingRustParameters::default(), BakedMaps::default()),
        ];

        for (label, rust, baked) in cases {
            let mut project = Project::new("Rust", "builtin:plane");
            project.texture_sets.push(TextureSet::new("Strip", 0, 256));
            let layers = masked_fills(&mut project, vec![(Channel::BaseColor, generator(KindControls::DrippingRust(rust)))]);
            let mut case = OracleCase::new(&project, &pixels, &baked, &images, &mesh);
            case.mask_owner = layers.first().copied();

            assert_matches_cpu(&mut gpu, &case, Tolerance::TRANSCENDENTAL, label);
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod bench {
    #![allow(clippy::unwrap_used)] // A benchmark: a fixture that does not build fails it

    use std::collections::BTreeMap;
    use std::sync::Arc;

    use texturecraft_compose::{BakedMaps, ImageStore, PixelStore};
    use texturecraft_core::{
        BorderDistanceParameters, Channel, DrippingRustParameters, Effect, EffectKind, Fill, Generator, KindControls, Layer, LayerKind, Mask, MaskBackground,
        Project, Source, TextureSet,
    };
    use texturecraft_geom::{UvGBuffer, primitives};

    use super::super::CompositeProgram;
    use super::super::oracle::headless;

    /// Each whole-map field built afresh on a 2K plane filling its UV tile (the distance
    /// transform's worst case), and on the CPU for comparison. Run with `--ignored --nocapture`.
    #[test]
    #[ignore = "benchmark"]
    fn bench_whole_map_fields() {
        let Some(mut gpu) = headless() else { return };
        const SIDE: u32 = 2048;
        const RUNS: u32 = 3;
        let mesh = Arc::new(primitives::plane(1.0, 8));
        let gbuf = Arc::new(UvGBuffer::new(&mesh, 0, SIDE, SIDE).unwrap());
        let baked = BakedMaps::default();
        gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[((SIDE, SIDE), 0)], 1);
        let controls = |run: u32| {
            let step = run as f32 * 0.01;
            [
                ("Border Distance", KindControls::BorderDistance(BorderDistanceParameters { distance: 0.5 + step, smoothness: 0.5, ..Default::default() })),
                ("Dripping Rust", KindControls::DrippingRust(DrippingRustParameters { drips_intensity: 0.5 + step, ..Default::default() })),
            ]
        };
        for index in 0..2 {
            let mut gpu_ms = 0.0;
            let mut cpu_ms = 0.0;
            for run in 0..=RUNS {
                let (label, control) = controls(run)[index].clone();
                let mut project = Project::new("Bench", "builtin:plane");
                project.texture_sets.push(TextureSet::new("Plane", 0, SIDE));
                let owner = project.alloc_id();
                let fill = Fill { sources: BTreeMap::from([(Channel::BaseColor, Source::Uniform([0.8; 3]))]), ..Default::default() };
                let mut layer = Layer::new(owner, "Masked", LayerKind::Fill(fill), &[Channel::BaseColor]);
                let mut mask = Mask::new(MaskBackground::Black);
                let generator = Generator { controls: Some(Box::new(control.clone())), ..Generator::new(control.kind()) };
                mask.effects.push(Effect::new(project.alloc_id(), EffectKind::Generator(generator)));
                layer.mask = Some(mask);
                project.insert_layer(0, layer, None, false).unwrap();
                let pixels = PixelStore::default();
                let mut program = CompositeProgram::try_compile_region(&project, &pixels, 0, None).unwrap();
                program.set_surface_inputs(&mesh, &gbuf, Some(&baked)).unwrap();
                program.set_tile_images(&ImageStore::default());

                let started = std::time::Instant::now();
                gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &program).unwrap();
                gpu.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None }).unwrap();
                let gpu_elapsed = started.elapsed().as_secs_f64() * 1000.0;

                let set = &project.texture_sets[0];
                let inputs = texturecraft_compose::Inputs {
                    project: &project,
                    ts: 0,
                    mesh: &mesh,
                    gbuf: &gbuf,
                    pixels: &pixels,
                    baked: &baked,
                    block_scales: set.block_scales(),
                    preview: None,
                    images: &ImageStore::default(),
                    bounds: mesh.bounds(),
                };
                let started = std::time::Instant::now();
                let _ = texturecraft_compose::mask_values(&inputs, owner, &[(0, 0)]);
                let cpu_elapsed = started.elapsed().as_secs_f64() * 1000.0;

                // The first run compiles the pipelines
                if run > 0 {
                    gpu_ms += gpu_elapsed;
                    cpu_ms += cpu_elapsed;
                }
                if run == RUNS {
                    println!("{label}: GPU {:.1} ms, CPU (one tile, field included) {:.1} ms", gpu_ms / f64::from(RUNS), cpu_ms / f64::from(RUNS));
                }
            }
        }
    }
}
