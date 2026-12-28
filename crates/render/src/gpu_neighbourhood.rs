//! GPU stages for the neighbourhood filters over a premultiplied texel field.
//!
//! The GPU port packages extend these stages from their own files: P4 (box family and distance
//! filters) in `gpu_neighbourhood_box.rs` with kinds 16..32, P5 (gather and whole-set filters)
//! in `gpu_neighbourhood_gather.rs` with kinds 32..56. Package 0 froze this file: every hook
//! below already routes a package's kinds to its module and its WGSL file.

use std::ops::Range;

use bytemuck::{Pod, Zeroable};
use texturecraft_core::{ChannelKind, Filter, HighpassSpace};

#[path = "gpu_neighbourhood_box.rs"]
pub(crate) mod box_family;
#[path = "gpu_neighbourhood_gather.rs"]
pub(crate) mod gather;

/// Words of a field texel: premultiplied RGB, material alpha and UV coverage. A program whose
/// stages carry an input (`FilterStage::input`) adds a sixth word to every field; the shaders read
/// the stride from their parameters (`field_layout`), never from a literal.
pub(crate) const FIELD_WORDS: u32 = 5;
const LINE_WORKGROUP: u32 = 64;
const APPLY_WORKGROUP: u32 = 8;
const BOX_PASSES: usize = 3;

/// Independent sliding windows keep both axes parallel even on a wide, shallow band.
fn box_groups(width: u32, height: u32, vertical: bool, radius: u32) -> [u32; 2] {
    let (length, lines) = if vertical { (height, width) } else { (width, height) };
    [lines.div_ceil(LINE_WORKGROUP), length.div_ceil(radius.max(32))]
}

/// P4: the box family (wrap, Highpass space and alpha, Pixelate alpha, gradient pre-blur, Glow,
/// Drop Shadow, Mask Outline).
pub(crate) const BOX_KINDS: Range<u32> = 16..24;
/// P4: the distance filters (Bevel, Bevel Smooth, Directional Distance).
pub(crate) const DISTANCE_KINDS: Range<u32> = 24..32;
/// P5: the gather filters (FXAA, Kuwahara, Height To Normal, Warp, Blur Slope, Mirror, Transform).
pub(crate) const GATHER_KINDS: Range<u32> = 32..48;
/// P5: the whole-set filters (Color Match).
pub(crate) const WHOLE_SET_KINDS: Range<u32> = 48..56;

mod budget;
mod budget_guard;
#[cfg(not(target_arch = "wasm32"))]
mod filter_compile_state;
#[cfg(not(target_arch = "wasm32"))]
mod filter_pipelines;
mod kind;
mod neighbourhood_filter;
mod neighbourhood_gpu;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use filter_pipelines::FilterPipelines;
mod neighbourhood_region;
mod params;
mod stage_inputs;

use budget::Budget;
pub(crate) use budget_guard::BudgetGuard;
pub(crate) use kind::Kind;
pub(crate) use neighbourhood_filter::NeighbourhoodFilter;
pub(crate) use neighbourhood_gpu::NeighbourhoodGpu;
pub(crate) use neighbourhood_region::NeighbourhoodRegion;
use params::Params;
pub(crate) use stage_inputs::StageInputs;

#[cfg(all(test, not(target_arch = "wasm32")))]
thread_local! {
    /// Test seam: built-in stages reaching at least this many texels run in the whole-set
    /// pre-pass, so its tests need no package stage.
    pub(crate) static WHOLE_SET_TEST_REACH: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
}

/// `params.stage.x` of a stage filtering a mask, and of content by the channel's kind.
pub(crate) const STAGE_MASK: u32 = 0;
pub(crate) const STAGE_COLOR: u32 = 1;
pub(crate) const STAGE_SCALAR: u32 = 2;
pub(crate) const STAGE_SIGNED: u32 = 3;
pub(crate) const STAGE_NORMAL_MAP: u32 = 4;

/// The stage context word of `channel` (None: a mask).
pub(crate) fn stage_context(channel: Option<ChannelKind>) -> u32 {
    match channel {
        None => STAGE_MASK,
        Some(ChannelKind::Color) => STAGE_COLOR,
        Some(ChannelKind::Scalar) => STAGE_SCALAR,
        Some(ChannelKind::Signed) => STAGE_SIGNED,
        Some(ChannelKind::NormalMap) => STAGE_NORMAL_MAP,
    }
}

thread_local! {
    static BUDGET: std::cell::RefCell<Option<Budget>> = const { std::cell::RefCell::new(None) };
}

#[cfg(all(test, not(target_arch = "wasm32")))]
thread_local! {
    /// Test seam: Height To Normal and Color Match become the input probe stage
    /// (`Kind::INPUT_PROBE`), lowered by `packages::lower_filter`'s seam.
    pub(crate) static INPUT_PROBE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether the GPU stages evaluate neighbourhood filter `filter` as the CPU does. Kinds without a
/// stage, and settings the stages do not model, make the caller composite on the CPU.
pub(crate) fn supports(filter: &Filter) -> bool {
    supports_built_in(filter) || box_family::supports(filter) || gather::supports(filter)
}

/// The built-in stages. Edge wrapping, Highpass colour space and alpha, and Mosaic leaving alpha
/// alone are P4's; P4 and P5 take every filter this rejects.
fn supports_built_in(filter: &Filter) -> bool {
    matches!(
        filter,
        Filter::Blur { wrap: false, .. }
            | Filter::Sharpen { .. }
            | Filter::HighPass { space: HighpassSpace::Working, alpha: false, .. }
            | Filter::Bevel { wrap: false, .. }
            | Filter::Glow { .. }
            | Filter::DirectionalBlur { .. }
            | Filter::Warp { .. }
            | Filter::DirectionalWarp { .. }
            | Filter::EdgeDetect { .. }
            | Filter::SlopeBlur { .. }
            | Filter::Mosaic { alpha: true, .. }
    )
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::sync::Arc;

    use texturecraft_compose::{BakedMaps, ImageStore, PixelStore};
    use texturecraft_core::{Channel, Effect, EffectKind, Filter, Layer, LayerKind, Mask, MaskBackground, Project, TextureSet};
    use texturecraft_geom::primitives;
    use texturecraft_texel::{TileImage, to_u16};

    use crate::gpu_composite::CompositeRegion;
    use crate::gpu_composite::oracle::{OracleCase, Tolerance, assert_matches_cpu, headless};

    const SIDE: u32 = 128;

    /// The material's display map `kind` composited on the GPU.
    #[allow(clippy::unwrap_used)] // A test helper: a project that does not build fails the test
    fn display(
        gpu: &mut crate::headless::Headless,
        project: &Project,
        mesh: &Arc<texturecraft_geom::Mesh>,
        kind: texturecraft_compose::DisplayKind,
    ) -> Vec<u8> {
        use crate::gpu_composite::CompositeProgram;
        let program = CompositeProgram::try_compile_region(project, &PixelStore::default(), 0, None);
        super::INPUT_PROBE.set(false);
        let mut program = program.unwrap();
        let gbuf = Arc::new(texturecraft_geom::UvGBuffer::new(mesh, 0, 64, 64).unwrap());
        program.set_surface_inputs(mesh, &gbuf, None).unwrap();
        program.set_tile_images(&ImageStore::default());
        gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[((64, 64), 0)], 1);
        gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &program).unwrap();
        let texture = gpu.renderer.display_textures()[0][kind as usize];
        crate::readback::Readback::blocking(&gpu.device, &gpu.queue, texture).unwrap().2
    }

    /// A fill layer of `sources` with `content` effects on each channel's content.
    #[allow(clippy::unwrap_used)] // A test helper: a project that does not build fails the test
    fn fill_layer(sources: &[(Channel, [f32; 3])], content: &[(Channel, Filter)]) -> (Project, texturecraft_core::LayerId) {
        use std::collections::BTreeMap;

        use texturecraft_core::{Fill, Source};
        let channels: Vec<Channel> = sources.iter().map(|(channel, _)| *channel).collect();
        let mut project = Project::new("Inputs", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, 64));
        let owner = project.alloc_id();
        let fill =
            Fill { sources: sources.iter().map(|&(channel, value)| (channel, Source::Uniform(value))).collect::<BTreeMap<_, _>>(), ..Default::default() };
        let mut layer = Layer::new(owner, "Fill", LayerKind::Fill(fill), &channels);
        for (channel, filter) in content {
            let mut added = Effect::new(project.alloc_id(), EffectKind::Filter(filter.clone()));
            added.off_channels = channels.iter().copied().filter(|other| other != channel).collect();
            layer.content_effects.push(added);
        }
        project.insert_layer(0, layer, None, false).unwrap();
        (project, owner)
    }

    /// The whole-set pre-pass in a wrapping program matches the CPU: a wrapping stage below the
    /// whole-set stage, a stage that does not wrap below that, a wrapping stage above it, and a
    /// gather in row chunks of a tiny work budget. Each stack runs as its own pass, whose fields
    /// reach past the set only by its stages at and below its topmost wrapping stage.
    #[test]
    fn whole_set_passes_in_a_wrapping_program_match_the_cpu() {
        use super::WHOLE_SET_TEST_REACH;
        use crate::gpu_composite::{CompositeProgram, PRE_PASS_CHUNK_WINDOWS, PRE_PASS_TEST_BUDGET, PRE_PASS_TEST_PAINT_WORDS};

        let Some(mut gpu) = headless() else { return };
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let (baked, images) = (BakedMaps::default(), ImageStore::default());
        let reach = |filter: &Filter| super::NeighbourhoodFilter::new(filter, SIDE, SIDE, 1.0, None).unwrap().reach();
        let wide = Filter::Blur { radius: 60.0, wrap: false };
        let wrap = Filter::Blur { radius: 4.0, wrap: true };
        let small = Filter::Blur { radius: 3.0, wrap: false };
        let warp = Filter::Warp { intensity: 40.0, scale: 3.0, seed: 5, divider: 1 };
        let cases = [
            ("a wrapping stage below", vec![wrap.clone(), wide.clone()], reach(&wide), reach(&wrap), None),
            ("a stage below a wrapping stage below", vec![small.clone(), wrap.clone(), wide.clone()], reach(&wide), reach(&small) + reach(&wrap), None),
            ("a wrapping stage above", vec![wide.clone(), wrap.clone()], reach(&wide), 0, None),
            ("a gather in row chunks", vec![warp.clone(), wrap.clone()], reach(&warp), 0, Some(4096)),
            ("box passes in line chunks", vec![wide.clone(), wrap.clone()], reach(&wide), 0, Some(4096)),
            ("paint in windows per chunk", vec![wrap.clone(), wide.clone()], reach(&wide), reach(&wrap), None),
        ];
        for (label, stack, whole_reach, past_edges, budget) in cases {
            let (project, pixels, owner) = striped(&stack);
            WHOLE_SET_TEST_REACH.set(Some(whole_reach));
            PRE_PASS_TEST_BUDGET.set(budget);

            // The whole set's paint (2 × 2 tiles of three images) does not fit, a tile row does
            let windows = label.starts_with("paint");
            PRE_PASS_TEST_PAINT_WORDS.set(windows.then_some(40_000));
            PRE_PASS_CHUNK_WINDOWS.set(0);
            let program = CompositeProgram::try_compile_region(&project, &pixels, 0, None).unwrap();
            let whole = program.whole_set_passes();
            assert!(!whole.is_empty() && whole.iter().all(|&(_, past)| past == past_edges), "{label}: {whole:?}, past the edges {past_edges}");
            let mut case = OracleCase::new(&project, &pixels, &baked, &images, &mesh);
            case.mask_owner = Some(owner);
            case.region = Some(CompositeRegion { min: [0, 0], max: [16, 16] });
            assert_matches_cpu(&mut gpu, &case, Tolerance::TRANSCENDENTAL, label);
            assert_eq!(PRE_PASS_CHUNK_WINDOWS.get() > 0, windows, "{label}: paint windows per chunk");
            WHOLE_SET_TEST_REACH.set(None);
            PRE_PASS_TEST_BUDGET.set(None);
            PRE_PASS_TEST_PAINT_WORDS.set(None);
        }
    }

    /// The whole-set pre-pass of large programs plans and runs: at 4K one painted layer over a
    /// six-channel material with a whole-tile stage (a Blur reaching across the set stands in for
    /// Mirror) on Base Color, Roughness, Height and its mask, its paint too large for one upload;
    /// at 2K the same below a wrapping Blur. Prints the working and paint bytes of each update.
    #[test]
    #[ignore = "heavy: 2K and 4K whole-set programs on the GPU"]
    #[allow(clippy::unwrap_used)] // A heavy check: a program that does not run fails it
    fn whole_set_programs_run_at_2k_and_4k() {
        use super::WHOLE_SET_TEST_REACH;
        use crate::gpu_composite::CompositeProgram;

        let Some(mut gpu) = headless() else { return };
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let channels = [Channel::BaseColor, Channel::Metallic, Channel::Roughness, Channel::Normal, Channel::Height, Channel::AmbientOcclusion];
        for (side, wrapping) in [(4096u32, false), (2048, true)] {
            // A built-in gather reaching across the set, standing in for Mirror
            let wide = Filter::Warp { intensity: 4096.0, scale: 3.0, seed: 9, divider: 1 };
            let reach = super::NeighbourhoodFilter::new(&wide, side, side, 1.0, None).unwrap().reach();
            let mut project = Project::new("Large", "builtin:plane");
            project.texture_sets.push(TextureSet::new("Plane", 0, side));
            let set = &mut project.texture_sets[0];
            set.channels = channels.iter().map(|&channel| (channel, texturecraft_core::ChannelFormat::default_for(channel))).collect();

            // A full material below, the painted layer with Base Color, Roughness and Height
            let base = project.alloc_id();
            project.insert_layer(0, Layer::new(base, "Material", LayerKind::Fill(texturecraft_core::Fill::default()), &channels), None, false).unwrap();
            let painted = [Channel::BaseColor, Channel::Roughness, Channel::Height];
            let owner = project.alloc_id();
            let mut layer = Layer::new(owner, "Paint", LayerKind::Paint, &painted);
            let mut mask = Mask::new(MaskBackground::Black);
            let mask_paint = project.alloc_id();
            mask.effects.push(Effect::new(mask_paint, EffectKind::Paint));
            let mut stack = Vec::new();
            if wrapping {
                stack.push(Filter::Blur { radius: 8.0, wrap: true });
            }
            stack.push(wide);
            for filter in &stack {
                layer.content_effects.push(Effect::new(project.alloc_id(), EffectKind::Filter(filter.clone())));
                mask.effects.push(Effect::new(project.alloc_id(), EffectKind::Filter(filter.clone())));
            }
            layer.mask = Some(mask);
            project.insert_layer(0, layer, None, false).unwrap();
            let mut pixels = PixelStore::default();
            for &channel in &painted {
                let image = pixels.layer_mut(owner, channel, (side, side));
                let comps = channel.components();
                for y in 0..side {
                    for x in 0..side {
                        let mut texel = [u16::MAX; 4];
                        texel[0] = to_u16(((x ^ y) % 97) as f32 / 97.0);
                        image.set(x, y, &texel[..comps + 1]);
                    }
                }
            }
            let mut mask_pixels = TileImage::new(side, side, 2);
            for y in 0..side {
                for x in 0..side {
                    mask_pixels.set(x, y, &[to_u16(((x + y) % 13) as f32 / 13.0), u16::MAX]);
                }
            }
            pixels.masks.insert(mask_paint, mask_pixels);
            WHOLE_SET_TEST_REACH.set(Some(reach));
            let program = CompositeProgram::try_compile_region(&project, &pixels, 0, None);
            WHOLE_SET_TEST_REACH.set(None);
            let mut program = program.unwrap();
            assert_eq!(program.whole_set_passes().len(), 4, "{side}: a pass per stack");
            let gbuf = Arc::new(texturecraft_geom::UvGBuffer::new(&mesh, 0, side, side).unwrap());
            program.set_surface_inputs(&mesh, &gbuf, None).unwrap();
            program.set_tile_images(&ImageStore::default());
            gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[((side, side), 0)], 1);
            let started = std::time::Instant::now();
            gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &program).unwrap();
            gpu.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None }).unwrap();
            let [working, paint] = gpu.renderer.composite_update_bytes();
            let limits = gpu.device.limits();
            eprintln!(
                "{side} wrapping {wrapping}: working {} MiB, paint upload {} MiB, binding limit {} MiB, {:?}",
                working >> 20,
                paint >> 20,
                limits.max_storage_buffer_binding_size.min(limits.max_buffer_size) >> 20,
                started.elapsed()
            );
        }
    }

    /// A Height To Normal stage on a Normal operation reads its layer's own Height content (times
    /// its coverage) as its input, prepared after the Height's own stages; without a Height
    /// operation it keeps its effect's input. Colour inputs, a second one too, reach the kernel as colour.
    #[test]
    fn stage_inputs_reach_the_kernels() {
        use texturecraft_compose::DisplayKind;
        use texturecraft_core::{ColorMatch, HeightToNormal};

        let Some(mut gpu) = headless() else { return };
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let to_normal = Filter::HeightToNormal(HeightToNormal::LIBRARY);
        let blur = Filter::Blur { radius: 30.0, wrap: false };
        let compare = |gpu: &mut crate::headless::Headless, probed: &Project, reference: &Project, kind: DisplayKind, label: &str| {
            super::INPUT_PROBE.set(true);
            let actual = display(gpu, probed, &mesh, kind);
            let expected = display(gpu, reference, &mesh, kind);
            assert!(actual.iter().zip(&expected).all(|(a, b)| a.abs_diff(*b) <= 1), "{label}: {:?} vs {:?}", &actual[..8], &expected[..8]);
        };

        // The layer's blurred Height (0.3 everywhere) as the Normal stage's input
        let (probed, _) =
            fill_layer(&[(Channel::Normal, [0.5, 0.5, 1.0]), (Channel::Height, [0.3; 3])], &[(Channel::Height, blur), (Channel::Normal, to_normal.clone())]);
        let (reference, _) = fill_layer(&[(Channel::Normal, [0.3; 3]), (Channel::Height, [0.3; 3])], &[]);
        super::INPUT_PROBE.set(true);
        let program = crate::gpu_composite::CompositeProgram::try_compile_region(&probed, &PixelStore::default(), 0, None).unwrap();
        super::INPUT_PROBE.set(false);
        let (height, normal) = program.input_stages();
        assert!(height < normal, "the Height's stage first: {height} {normal}");
        compare(&mut gpu, &probed, &reference, DisplayKind::Normal, "Height input");

        // No Height operation: the stage keeps its effect's (absent) input
        let (alone, _) = fill_layer(&[(Channel::Normal, [0.5, 0.5, 1.0])], &[(Channel::Normal, to_normal)]);
        super::INPUT_PROBE.set(true);
        let program = crate::gpu_composite::CompositeProgram::try_compile_region(&alone, &PixelStore::default(), 0, None).unwrap();
        super::INPUT_PROBE.set(false);
        assert_eq!(program.input_of_last_stage(), (0, 0));

        // Two colour inputs, summed by the probe
        let (source_color, target_color) = ([0.2, 0.3, 0.1], [0.1, 0.2, 0.4]);
        let matching = ColorMatch { source_color, target_color, ..ColorMatch::LIBRARY };
        let (probed, _) = fill_layer(&[(Channel::BaseColor, [0.9; 3])], &[(Channel::BaseColor, Filter::ColorMatch(matching))]);
        let (reference, _) = fill_layer(&[(Channel::BaseColor, [0.3, 0.5, 0.5])], &[]);
        compare(&mut gpu, &probed, &reference, DisplayKind::BaseColor, "two colour inputs");
    }

    /// A paint layer of Base Color and Roughness in stripes and steps that run across the set's
    /// edges, its mask painted alike, and `stack` after both.
    #[allow(clippy::unwrap_used)] // A test helper: a project that does not build fails the test
    fn striped(stack: &[Filter]) -> (Project, PixelStore, texturecraft_core::LayerId) {
        let channels = [Channel::BaseColor, Channel::Roughness];
        let mut project = Project::new("Wrapping", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, SIDE));
        let owner = project.alloc_id();
        let mut layer = Layer::new(owner, "Paint", LayerKind::Paint, &channels);
        let mut mask = Mask::new(MaskBackground::Black);
        let mask_paint = project.alloc_id();
        mask.effects.push(Effect::new(mask_paint, EffectKind::Paint));
        for effects in [&mut layer.content_effects, &mut mask.effects] {
            for filter in stack {
                effects.push(Effect::new(project.alloc_id(), EffectKind::Filter(filter.clone())));
            }
        }
        layer.mask = Some(mask);
        project.insert_layer(0, layer, None, false).unwrap();
        let size = (SIDE, SIDE);
        let mut pixels = PixelStore::default();
        let mut mask_pixels = TileImage::new(SIDE, SIDE, 2);
        for y in 0..SIDE {
            for x in 0..SIDE {
                let tone = if (x / 9 + y / 13) % 2 == 0 { 0.85 } else { 0.2 } * if (5..SIDE - 7).contains(&x) { 1.0 } else { 0.5 };
                let other = (x as f32 / SIDE as f32 + 0.3 * (y % 17) as f32 / 17.0).fract();
                pixels.layer_mut(owner, Channel::BaseColor, size).set(x, y, &[to_u16(tone), to_u16(other), to_u16(0.5 * tone), u16::MAX]);
                pixels.layer_mut(owner, Channel::Roughness, size).set(x, y, &[to_u16(other), u16::MAX]);
                mask_pixels.set(x, y, &[to_u16(tone), u16::MAX]);
            }
        }
        pixels.masks.insert(mask_paint, mask_pixels);
        (project, pixels, owner)
    }

    /// Warp, Directional Warp, Slope Blur and Pixelate (built-in kinds 6, 7, 9 and 10) below a
    /// Blur with Wrap match the CPU, whose wrapped Blur reads the lower stage at the texel's home
    /// in the set: the noise and the cells follow the home position in every periodic copy.
    #[test]
    fn built_in_gathers_below_a_wrapping_blur_match_the_cpu() {
        let Some(mut gpu) = headless() else { return };
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let (baked, images) = (BakedMaps::default(), ImageStore::default());
        let wrap = Filter::Blur { radius: 2.0, wrap: true };
        let cases = [
            ("Warp", Filter::Warp { intensity: 6.0, scale: 3.0, seed: 7, divider: 1 }),
            ("Directional Warp", Filter::DirectionalWarp { intensity: 6.0, angle: 30.0, scale: 3.0, seed: 3, divider: 1 }),
            ("Slope Blur", Filter::SlopeBlur { radius: 2.0, scale: 2.0, seed: 4, divider: 1 }),
            ("Pixelate", Filter::Mosaic { size: 24.0, alpha: true }),
        ];

        // Near an axis, sample weights and floor must agree on the stripe edge
        for (label, filter) in cases {
            let (project, pixels, owner) = striped(&[filter, wrap.clone()]);
            let mut case = OracleCase::new(&project, &pixels, &baked, &images, &mesh);
            case.mask_owner = Some(owner);
            case.region = Some(CompositeRegion { min: [0, 0], max: [16, 16] });
            assert_matches_cpu(&mut gpu, &case, Tolerance::TRANSCENDENTAL, &format!("{label} below a wrapping Blur"));
        }
    }
}
