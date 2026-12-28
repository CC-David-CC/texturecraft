//! Compile the viewport's supported UV fills to a small GPU layer program.

use std::sync::{Arc, Weak};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};

use bytemuck::{Pod, Zeroable};
use rayon::prelude::*;
use texturecraft_compose::environment_sh::EnvironmentSh;
use texturecraft_compose::pattern::pattern_pixels;
use texturecraft_compose::{BakedMaps, DisplayKind, ImageStore, PixelStore};
use texturecraft_core::project::DisplaySettings;
use texturecraft_core::{
    BakedMap, BlendMode, Channel, ChannelKind, ColorSelection, CompareOp, CompareSource, ContentsOffset, CurvatureDetail, CurvatureMode, Effect, EffectKind,
    Filter, Generator, GeneratorKind, LayerId, LayerKind, LevelsCurve, Mask, MaskBackground, NormalFormat, ProceduralKind, Project, Projection, Sampling,
    Source, ThresholdMode,
};
use texturecraft_geom::{Mesh, NO_TRI, UvGBuffer, glam::Vec3};
use texturecraft_texel::{TILE, TileImage};

use crate::gpu_curvature::{self, CurvatureGpu, CurvatureInput, CurvatureLevels};
use crate::gpu_image_source::{DECAL_PROJECTION, DecalAlpha, IMAGE_SOURCE_OPCODE, ImageUse, MaterialImages};
use crate::gpu_neighbourhood::{self, FIELD_WORDS, NeighbourhoodFilter, NeighbourhoodGpu, NeighbourhoodRegion};
use crate::gpu_stencil::GpuStencil;
use crate::gpu_tile_pattern::{TILE_GENERATOR_OPCODE, TileImageAtlas, TilePatterns};
use crate::material_underlay::MaterialUnderlay;
use crate::paint_window::CompositePaintWindow;

#[path = "gpu_generator_p1.rs"]
mod generator_p1;
#[path = "gpu_composite_groups.rs"]
mod groups;
#[path = "composite_pipeline/mod.rs"]
mod pipelines;

// Shader package hooks share the registration table in gpu_composite_packages
#[path = "gpu_composite_brush.rs"]
mod brush;
#[path = "gpu_composite_projection.rs"]
mod fill_projection;
#[path = "gpu_composite_lighting.rs"]
mod lighting;
#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "gpu_composite_oracle.rs"]
pub(crate) mod oracle;
#[path = "gpu_composite_packages.rs"]
mod packages;
#[path = "gpu_composite_point.rs"]
mod point;
#[path = "gpu_composite_stack.rs"]
mod stack;
#[path = "gpu_composite_udim.rs"]
mod udim;
// GPU generators P3a: the kinds that read per-texel inputs alone
#[path = "gpu_generator_p3a.rs"]
mod generator_p3a;
// P3b: the whole-map generator kinds (UV Border Distance, Dripping Rust, UV Random Color, UV Checker)
#[path = "gpu_generator_p3b.rs"]
mod p3b;
// The generator GPU port's P2: Micro Details, texture and grunge
#[path = "gpu_generator_p2/mod.rs"]
mod generator_p2;
use groups::{BEGIN_GROUP, END_GROUP, GroupPlan, StackWork};
use pipelines::CompositePipelines;
pub(crate) use pipelines::DeviceVariants;

const LOOKUP_WORDS: u32 = 4096;

mod material_cache_use;
pub use material_cache_use::MaterialCacheUse;

const NO_PAINT_IMAGE: u32 = u32::MAX;
const LEVELS_OPCODE: u32 = 20;
const BAKED_LIGHTING_OPCODE: u32 = 35;
const NEIGHBOURHOOD_OPCODE: u32 = 36;
const COMPARE_OPCODE: u32 = 37;
const COLOR_SELECTION_OPCODE: u32 = 38;
const NOOP_EFFECT_OPCODE: u32 = 39;
const UV_TILE_PROJECTION: u32 = 10;
const MASK_STAGE: u32 = 1 << 31;
const GENERATOR_STAGE: u32 = 1 << 30;
const MATERIAL_ANCHOR_STAGE: u32 = 1 << 29;
const MASK_ANCHOR_STAGE: u32 = 1 << 28;
/// P1: a generator's second stage, which adjusts its section between two blurs (`generator_second_stage` in WGSL)
const SECOND_GENERATOR_STAGE: u32 = 1 << 27;
const ANCHOR_SOURCE: u32 = 15;
const ANCHOR_PUBLISH_MASK: u32 = 16;
const ANCHOR_PUBLISH_LAYER: u32 = 17;

// Keep opcode ranges in sync with is_fill_opcode in composite_packages.wgsl
// Existing opcodes retain their values across extensions
const FIRST_GENERATOR: u32 = 40;
const FIRST_EXTENDED_PATTERN: u32 = 48;
pub(crate) const ROWS: u32 = 64;
const WORKGROUP: u32 = 8;

// Bound submission work even when a fill has many overlapping or symmetric copies
const MAX_TILE_WORK_PER_BAND: u64 = 64 << 20;
const MAX_TILE_WORK_PER_SUBMISSION: u64 = 256 << 20;
const BAKE_MAPS: [BakedMap; 4] = [BakedMap::AmbientOcclusion, BakedMap::Normal, BakedMap::Curvature, BakedMap::Thickness];
/// The maps of the second bake row block, for programs that ask (`ProceduralInputs::read_bake_rows`):
/// its texel holds the height in x and the stored world normal in yzw (f32 bits). Bit `i` of the
/// presence word (`bake_has` in WGSL) is set when map `i` is baked.
const BAKE_ROW_MAPS: [BakedMap; 2] = [BakedMap::Height, BakedMap::WorldNormal];
/// Side-table words of the environment's diffuse light (`ProceduralInputs::reserve_environment`)
const ENVIRONMENT_WORDS: usize = 28;

mod anchor_inputs;
mod bake_cache;
mod baked_inputs;
mod banded_inputs;
mod below_cache;
pub use below_cache::{MATERIAL_CACHE_BATCH, MATERIAL_CACHE_PAGE, MaterialCacheJob, MaterialCacheState};
mod composite_output;
mod composite_program;
mod composite_region;
mod curvature_cache;
mod curvature_resources;
mod exact_sources;
mod filter_plan;
mod filter_stage;
mod flatten_capture;
mod gathered_band;
mod geometry_masks;
mod gpu_compositor;
mod id_bake;
mod id_bake_cache;
mod late_environment;
mod live_brush;
mod live_brush_target;
mod material_cache_accounting;
mod material_cache_submission;
mod operation;
mod paint_inputs;
mod paint_tile_cache;
mod paint_tile_plan;
mod procedural_inputs;
mod resident_crossings;
mod resident_sources;
mod seam_crossing_pass;
mod seam_crossings;
mod seam_map;
mod seam_update;
mod selected_pairs;
mod source_gather;
mod source_texels;
mod surface_cache;
#[cfg(not(target_arch = "wasm32"))]
mod uploaded_input;
mod uv_coverage;
#[cfg(not(target_arch = "wasm32"))]
mod warm_upload;
mod whole_pass;
mod whole_set;
mod whole_set_pass;

use anchor_inputs::AnchorInputs;
use bake_cache::BakeCache;
use baked_inputs::BakedInputs;
use banded_inputs::{BandInputs, BandedInputs};
pub(crate) use composite_output::CompositeOutput;
pub use composite_program::CompositeProgram;
pub use composite_region::CompositeRegion;
use curvature_cache::CurvatureCache;
use curvature_resources::CurvatureResources;
use filter_plan::FilterPlan;
use filter_stage::FilterStage;
pub use flatten_capture::FlattenCapture;
use geometry_masks::GeometryMasks;
pub(crate) use gpu_compositor::GpuCompositor;
use id_bake::IdBake;
use id_bake_cache::IdBakeCache;
use late_environment::LateEnvironment;
pub use live_brush::{CarriedSlot, LiveBrush, LiveCarried};
pub use live_brush_target::LiveBrushTarget;
pub(crate) use material_cache_accounting::MaterialCacheAccounting;
use operation::Operation;
use paint_inputs::PaintInputs;
use procedural_inputs::ProceduralInputs;
use seam_crossing_pass::SeamCrossingPass;
use seam_crossings::SeamCrossings;
use seam_map::SeamMap;
use selected_pairs::SelectedPairs;
use surface_cache::SurfaceCache;
use whole_pass::WholePass;
use whole_set::WholeSet;
use whole_set_pass::WholeSetPass;

/// P8: the maps of the bake texture with maps of different heights, [`BAKE_MAPS`] then
/// [`BAKE_ROW_MAPS`], as `udim_separate_bake` in WGSL numbers them
const SEPARATE_MAPS: usize = BAKE_MAPS.len() + BAKE_ROW_MAPS.len();
/// P8: the order their rows take: the Curvature's first, where the curvature detail sizes read them
const SEPARATE_ORDER: [usize; SEPARATE_MAPS] = [2, 0, 1, 3, 4, 5];

/// P8: upload baked maps of different heights ([`BakedInputs::separate_layout`]): each height's
/// maps in rows of their own, laid as the one-height texture lays them (a map of another height
/// keeps its fallback there), then each map's first row and height in the header rows, texel
/// `map` (`udim_separate_bake` in WGSL).
fn write_separate_bakes(queue: &wgpu::Queue, texture: &wgpu::Texture, baked: &BakedInputs, (entries, header): ([[u32; 2]; SEPARATE_MAPS], u32)) {
    let width = baked.width;
    let mut texels = Vec::new();
    let mut written: Vec<u32> = Vec::new();
    for (index, &[first, height]) in entries.iter().enumerate() {
        if height == 0 || written.contains(&first) {
            continue;
        }

        written.push(first);
        let row_maps = index >= BAKE_MAPS.len();
        let own = |map: usize| entries[map] == [first, height];
        for top in (0..height).step_by(ROWS as usize) {
            let end = (top + ROWS).min(height);
            let indices = top as usize * width as usize..end as usize * width as usize;
            if row_maps {
                // Height in x, the stored world normal in yzw; zeros where a map is not baked here
                let row = |map: usize, i: usize, component: usize| {
                    let components = BAKE_ROW_MAPS[map].components();
                    let data = baked.rows[map].as_ref().filter(|_| own(BAKE_MAPS.len() + map));
                    data.and_then(|data| data.get(i * components + component).copied()).unwrap_or(0.0).to_bits()
                };
                indices.into_par_iter().map(|i| [row(0, i, 0), row(1, i, 0), row(1, i, 1), row(1, i, 2)]).collect_into_vec(&mut texels)
            } else {
                let value = |map: usize, i: usize, fallback: f32| {
                    baked.maps[map].as_ref().filter(|_| own(map)).and_then(|data| data.get(i).copied()).unwrap_or(fallback)
                };
                indices
                    .into_par_iter()
                    .map(|i| {
                        let normal = if baked.maps[1].is_some() && own(1) {
                            encode_baked_normal([value(1, i * 3, 0.5), value(1, i * 3 + 1, 0.5), value(1, i * 3 + 2, 1.0)])
                        } else {
                            0
                        };
                        [value(0, i, 1.0).to_bits(), value(2, i, 0.5).to_bits(), value(3, i, 1.0).to_bits(), normal]
                    })
                    .collect_into_vec(&mut texels)
            };
            write_input(queue, texture, (width, end - top), (first + top, 0), &texels);
        }
    }

    let header_rows = SEPARATE_MAPS.div_ceil(width.max(1) as usize) as u32;
    texels.clear();
    texels.resize(width as usize * header_rows as usize, [0; 4]);
    for (texel, [first, height]) in texels.iter_mut().zip(entries) {
        *texel = [first, height, 0, 0];
    }
    write_input(queue, texture, (width, header_rows), (header, 0), &texels);
}

/// `FilterStage::input_kind`, also the bits of the prepare pass's `field_layout.w`: the input is a
/// layer operation whose content times coverage the prepare pass evaluates (Height To Normal's
/// own Height, `layer_content`), or an input source read as colour into words 5..8.
const INPUT_LAYER: u32 = 2;
const INPUT_COLOR: u32 = 4;
/// The prepare pass's `field_layout.w` bits of a stage's view (`FilterStage::view`): the layer's
/// own material read as the channels' defaults, and every neighbourhood stage as identity
const OWN_VIEW: u32 = 8;
const NO_FIELDS: u32 = 32;
/// The prepare pass's `field_layout.w` bit of a stage with a second input (`FilterStage::input2`),
/// whose operation plus one goes in `params.anchor.z`
const INPUT2: u32 = 16;

/// Whole-set stages the band uniform can address (`whole_slots` in composite.wgsl)
const MAX_WHOLE_SET_STAGES: usize = 4;

/// What `FilterPlan::compile` has done so far: the layer operations whose content is planned, the
/// capture stages of the stack reads by (end operation, channel), and the effects bound to one.
type ContentProgress<'a> = (&'a mut BTreeSet<usize>, &'a mut BTreeMap<(u32, Channel), u32>, &'a mut BTreeSet<usize>);

/// The layer's own Height operation (in `run`, the draw of layer operation `index`) when
/// `index` is a Normal operation whose content has a Height To Normal stage: the CPU's stage
/// reads the layer's Height content times its coverage as its gray (`plan_in(.., Height)`).
fn layer_height(layers: &[Operation], effects: &[Operation], index: usize, run: std::ops::Range<usize>, inputs: &ProceduralInputs) -> Option<usize> {
    let layer = &layers[index];
    if layer.ids[0] != channel_slot(Channel::Normal) {
        return None;
    }

    let [_, _, content, count] = layer.effects.map(|word| word as usize);
    let reads = effects.iter().skip(content).take(count).any(|op| {
        op.ids[1] == NEIGHBOURHOOD_OPCODE && inputs.filters.get(op.ids[2] as usize).is_some_and(|(filter, _)| matches!(filter, Filter::HeightToNormal(_)))
    });
    if !reads {
        return None;
    }

    run.into_iter().find(|&own| layers[own].ids[0] == channel_slot(Channel::Height))
}

/// The channel slots plus one an effect operation asks the stack for (`FilterPlan::bind_stack_reads`):
/// `spatial[3]`, and `spatial[2]` for a package effect; 0 for none. Generators use those words for
/// their own stages.
fn stack_reads(op: &Operation) -> [u32; 2] {
    if (FIRST_GENERATOR..FIRST_EXTENDED_PATTERN).contains(&op.ids[1]) {
        return [0; 2];
    }

    [op.spatial[3], if packages::EXTENDED_EFFECTS.contains(&op.ids[1]) { op.spatial[2] } else { 0 }]
}

/// The layer operations of the draw holding layer operation `index`, from the draws
/// `try_compile_with_brush` records (`AnchorInputs::draw_ranges`); the operation alone without
/// them (the standalone mask preview has one layer operation)
fn layer_run(draw_ranges: &[std::ops::Range<u32>], index: usize) -> std::ops::Range<usize> {
    let at = u32::try_from(index).unwrap_or(u32::MAX);
    draw_ranges.iter().find(|range| range.contains(&at)).map_or(index..index + 1, |range| range.start as usize..range.end as usize)
}

/// An operation's mask and content effects
fn effect_ranges(op: &Operation) -> impl Iterator<Item = usize> {
    let [mask, mask_count, content, content_count] = op.effects.map(|word| word as usize);
    (mask..mask + mask_count).chain(content..content + content_count)
}

/// The Base Color operation of the run when one of its effects reads the layer's material (`effects[1]` 1)
fn own_material_base(layers: &[Operation], effects: &[Operation], run: std::ops::Range<usize>) -> Option<usize> {
    let reads = run
        .clone()
        .flat_map(|own| effect_ranges(&layers[own]))
        .any(|effect| effects.get(effect).is_some_and(|op| stack_reads(op) != [0; 2] && op.effects[1] == 1));
    run.into_iter().find(|&own| layers[own].ids[0] == channel_slot(Channel::BaseColor)).filter(|_| reads)
}

/// Append the effects' image input sources and rebind each effect's `effects[3]` reference to
/// the source's operation index plus one (generators keep their own source words).
fn bind_input_sources(operations: &mut Vec<Operation>, layer_count: u32, sources: &[Operation]) {
    if sources.is_empty() {
        return;
    }

    let offset = operations.len() as u32;
    for op in operations.iter_mut().skip(layer_count as usize).filter(|op| !(FIRST_GENERATOR..FIRST_EXTENDED_PATTERN).contains(&op.ids[1])) {
        if op.effects[3] != 0 {
            op.effects[3] += offset;
        }

        // A neighbourhood stage's second input (`FilterStage::input2`)
        if op.ids[1] == NEIGHBOURHOOD_OPCODE && op.effects[2] != 0 {
            op.effects[2] += offset;
        }
    }
    operations.extend_from_slice(sources);
}

fn bind_generator_sources(operations: &mut Vec<Operation>, sources: &[Operation]) {
    let offset = operations.len() as u32;
    for op in operations.iter_mut().filter(|op| (FIRST_GENERATOR..FIRST_EXTENDED_PATTERN).contains(&op.ids[1])) {
        for source in &mut op.effects[2..] {
            if *source != 0 {
                *source += offset;
            }
        }
    }
    operations.extend_from_slice(sources);
}

fn display_bit(kind: DisplayKind) -> u32 {
    1 << kind as u32
}

/// The output after the display maps that carries, per texel, the baked occlusion the Orm map
/// multiplies in and the occlusion channel (two f32), for padding copied across UV seams
/// (`SeamCrossings::occlusion`; `SEAM_OCCLUSION` in composite.wgsl)
pub(crate) const SEAM_OCCLUSION_OUTPUT: u32 = 1 << DisplayKind::ALL.len();

/// Bytes per texel of [`SEAM_OCCLUSION_OUTPUT`]
pub(crate) const SEAM_OCCLUSION_BYTES: u32 = 8;

// Destination slots match the channel groups consumed by composite.wgsl
pub(super) fn channel_slot(channel: Channel) -> u32 {
    use Channel::*;
    match channel {
        BaseColor => 0,
        Opacity => 1,
        AmbientOcclusion => 2,
        Roughness => 3,
        Metallic => 4,
        SpecularLevel => 5,
        Height => 6,
        Normal => 7,
        SheenColor => 8,
        Specular => 9,
        Emissive => 10,
        CoatNormal => 11,
        SheenWeight => 12,
        SheenRoughness => 13,
        ScatterWeight => 14,
        CoatWeight => 15,
        CoatRoughness => 16,
        AnisotropyLevel => 17,
        AnisotropyAngle => 18,
        Transmission => 19,
        Glossiness => 20,
        _ => channel.index() as u32,
    }
}

/// `channel_default(slot)` in WGSL: each channel's default value by its destination slot
/// ([`channel_slot`], `Channel::default_value`), zero for an unknown slot.
fn channel_defaults_wgsl() -> String {
    let cases: String = Channel::ALL
        .into_iter()
        .map(|channel| {
            let [r, g, b] = channel.default_value();
            format!("        case {}u: {{ return vec3({r:?}, {g:?}, {b:?}); }}\n", channel_slot(channel))
        })
        .collect();
    format!("fn channel_default(slot: u32) -> vec3<f32> {{\n    switch slot {{\n{cases}        default: {{ return vec3(0.0); }}\n    }}\n}}")
}

/// The kind of the channel in destination slot `slot` ([`channel_slot`]).
fn slot_kind(slot: u32) -> ChannelKind {
    Channel::ALL.into_iter().find(|&channel| channel_slot(channel) == slot).map_or(ChannelKind::Scalar, Channel::kind)
}

/// Filter library ids that still composite on the CPU with their library defaults, as
/// (package, id). The GPU port's library gate (crates/ui-egui/src/gpu_port_gate.rs) checks this
/// against the compiler; at the end of the port it is empty.
#[doc(hidden)]
pub fn library_filters_still_on_cpu() -> Vec<(&'static str, &'static str)> {
    packages::library_still_on_cpu()
}

fn needs_surface(operations: &[Operation]) -> bool {
    operations.iter().any(|op| {
        op.procedural[3] != 0
            || op.ids[1] == BAKED_LIGHTING_OPCODE
            || (FIRST_GENERATOR..FIRST_EXTENDED_PATTERN).contains(&op.ids[1])
            || packages::needs_surface(op)
    })
}

fn sparse_channel(pixels: &PixelStore, id: LayerId, channel: Channel) -> Result<Option<&TileImage>, &'static str> {
    let image = pixels.layer(id, channel).filter(|image| image.allocated_count() > 0);
    if image.is_some_and(|image| image.comps() != channel.components() + 1) {
        return Err("A paint layer has a layout that uses CPU compositing.");
    }

    Ok(image)
}

/// `projection` under the Scale and Rotation `around` of the folders holding its fill, borrowed
/// when they change nothing.
fn placed(around: ContentsOffset, projection: &Projection) -> Cow<'_, Projection> {
    if around.is_none() { Cow::Borrowed(projection) } else { Cow::Owned(around.apply(projection)) }
}

fn content_paint(
    id: LayerId,
    channel: Channel,
    image: Option<&TileImage>,
    brush_value: Option<([f32; 3], f32, bool)>,
    stencil_pigment: bool,
    carried: Option<CarriedSlot>,
    paint: &mut PaintInputs,
) -> Operation {
    let image_index = image.map_or(NO_PAINT_IMAGE, |image| paint.register(id, Some(channel), image));
    let mut op = Operation { ids: [channel_slot(channel), 10, image_index, (channel.components() + 1) as u32], ..Operation::zeroed() };
    if let Some(([r, g, b], opacity, erase)) = brush_value {
        op.projection[3] = if stencil_pigment && channel == Channel::BaseColor { 2.0 } else { 1.0 };
        op.uv = [r, g, b, opacity];
        op.ext[2] = brush::live_paint_bits(erase, false);
        if let Some(slot) = carried {
            op.ext[3] = slot.descriptor();
        }
    }
    op
}

fn content_depends_on_channel(effect: &Effect) -> bool {
    matches!(effect.kind, EffectKind::Material(_) | EffectKind::Paint | EffectKind::Path(_))
}

fn content_filter(effect: &Effect, procedural: &mut ProceduralInputs) -> Option<Operation> {
    let noop = Operation { ids: [0, NOOP_EFFECT_OPCODE, 0, 0], ..Operation::zeroed() };
    match &effect.kind {
        // A mask-only effect authored in this stack leaves its content alone
        EffectKind::Fill { .. } | EffectKind::Generator(_) | EffectKind::ColorSelection(_) | EffectKind::Compare { .. } => Some(noop),
        // A blending effect set to Disable leaves the content as it is
        kind if kind.blends() && effect.blend == BlendMode::Disable && uniform_blend(effect) => Some(noop),
        _ => {
            let mut op = point_effect(effect, procedural)?;
            stack::attach_distance_map(effect, &mut op, procedural)?;
            stack::attach_gather_input(effect, &mut op, procedural)?;
            Some(op)
        }
    }
}

/// Whether the effect blends every channel alike: one operation then serves every channel
fn uniform_blend(effect: &Effect) -> bool {
    effect.channel_blends.is_empty() && effect.off_channels.is_empty()
}

/// Whether a content effect lays onto each channel apart: per-channel blends, switched-off
/// channels, or Levels that depend on which channel they remap.
fn blends_per_channel(effect: &Effect) -> bool {
    !uniform_blend(effect) || matches!(&effect.kind, EffectKind::Levels(levels) if levels.affects.is_some() || levels.has_component_curves())
}

/// A content filter's operation on `channel`: lowered with the channel's own blend and opacity
/// ([`Effect::applied_blend`], none on a switched-off channel), and Levels only on the channel it
/// remaps, as the CPU's `content_effect` lays it on.
fn channel_filter(effect: &Effect, channel: Channel, procedural: &mut ProceduralInputs) -> Option<Operation> {
    if let EffectKind::Levels(levels) = &effect.kind
        && !levels.remaps(channel)
    {
        return Some(Operation { ids: [0, NOOP_EFFECT_OPCODE, 0, 0], ..Operation::zeroed() });
    }

    let blend = effect.applied_blend(Some(channel));
    let mut on_channel = effect.clone();
    on_channel.blend = blend.mode;
    on_channel.opacity = blend.opacity;
    on_channel.channel_blends.clear();
    on_channel.off_channels.clear();

    if let EffectKind::Levels(levels) = &mut on_channel.kind {
        levels.affects = None;
        if channel.kind() != ChannelKind::Color {
            levels.rgb = [LevelsCurve::default(); 3];
        } else if !channel.is_shaded() && levels.has_component_curves() {
            // The material shader's color path only covers shaded channels
            return None;
        }
    }

    content_filter(&on_channel, procedural)
}

fn content_deposit(
    effect: &Effect,
    (channel, around): (Channel, ContentsOffset),
    pixels: &PixelStore,
    brush: Option<&LiveBrush>,
    (paint, procedural, tile_patterns): (&mut PaintInputs, &mut ProceduralInputs, &mut TilePatterns),
) -> Result<Option<Operation>, &'static str> {
    // The channel's own blend, at no opacity where the effect is switched off
    let blend = effect.applied_blend(Some(channel));
    if !blend.opacity.is_finite() {
        return Err("A content effect has an invalid opacity.");
    }

    // A deposit set to Disable leaves the content and its coverage as they are
    if blend.opacity <= 0.0 || blend.mode == BlendMode::Disable {
        return Ok(None);
    }

    let mut op = if let EffectKind::Material(fill) = &effect.kind {
        let Some(source) = fill.sources.get(&channel) else { return Ok(None) };
        let mut op = fill_source_operation(Some(source), &placed(around, &fill.projection), fill.sampling, channel.default_value(), channel.kind(), procedural)
            .ok_or("A content material source or projection uses CPU compositing.")?;
        if let Some(decal) = register_decal(fill, procedural)? {
            op.uv[0] = decal as f32;
        }
        bind_tile_source(&mut op, Some(source), tile_patterns);
        op.ids[0] = channel_slot(channel);
        op
    } else {
        let image = sparse_channel(pixels, effect.id, channel)?;
        let value = brush.and_then(|brush| brush.value_for_layer(effect.id, channel));
        if image.is_none() && value.is_none() {
            return Ok(None);
        }

        let stencil_pigment = brush.is_some_and(|brush| brush.stencil.as_ref().is_some_and(|stencil| stencil.colors));
        content_paint(effect.id, channel, image, value, stencil_pigment, brush.and_then(|brush| brush.carried_slot(channel)), paint)
    };
    op.low[3] = blend.opacity.min(1.0);
    op.balance[2] = blend_code(blend.mode) as f32;
    Ok(Some(op))
}

/// `mask`'s effects as operations, its fills under the Scale and Rotation `around` of the folders
/// holding the layer, and the mask's background value.
fn compile_mask(
    mask: Option<&Mask>,
    around: ContentsOffset,
    pixels: &PixelStore,
    brush: Option<&LiveBrush>,
    (paint, procedural, tile_patterns): (&mut PaintInputs, &mut ProceduralInputs, &mut TilePatterns),
    effects: &mut Vec<Operation>,
) -> Result<f32, &'static str> {
    let Some(mask) = mask else { return Ok(1.0) };
    for effect in mask.effects.iter().filter(|e| e.visible) {
        let mut op = match &effect.kind {
            EffectKind::Fill { source, projection, sampling } => {
                let mut operation = fill_source_operation(Some(source), &placed(around, projection), *sampling, [0.0; 3], ChannelKind::Scalar, procedural)
                    .ok_or("A mask fill source or projection uses CPU compositing.")?;
                if let Some(frame) = projection.frame() {
                    operation.uv[0] = register_frame(*frame, std::iter::once(source), *sampling, procedural)? as f32;
                }
                operation
            }
            EffectKind::Paint | EffectKind::Path(_) => {
                let live = brush.and_then(|brush| match &brush.target {
                    LiveBrushTarget::Mask { effect: id, value, image } if *id == effect.id && matches!(effect.kind, EffectKind::Paint) => {
                        Some((value.clamp(0.0, 1.0), brush.opacity.clamp(0.0, 1.0), brush.erase, image.as_deref()))
                    }
                    _ => None,
                });
                let image = pixels.masks.get(&effect.id).filter(|im| im.allocated_count() > 0);
                if image.is_none() && live.is_none() {
                    continue;
                }

                if image.is_some_and(|image| image.comps() != 2) {
                    return Err("A painted mask has a layout that uses CPU compositing.");
                }

                let image_index = image.map_or(NO_PAINT_IMAGE, |image| paint.register(effect.id, None, image));
                let mut op = Operation { ids: [0, 10, image_index, 2], ..Operation::zeroed() };
                if let Some((value, opacity, erase, mask_image)) = live {
                    op.projection[3] = 1.0;
                    op.uv = [value, value, value, opacity];
                    if let Some(slot) = brush.and_then(|brush| brush.carried_slot(texturecraft_compose::MASK_CHANNEL)) {
                        op.ext[3] = slot.descriptor();
                    }
                    let mask_image = mask_image.filter(|_| !erase);
                    op.ext[2] = brush::live_paint_bits(erase, mask_image.is_some());
                    if let Some(name) = mask_image {
                        op.ext[0] = procedural.pack_image(name, ImageUse::Material).ok_or("The live brush's mask image does not fit the GPU program.")?;
                    }
                }
                op
            }
            EffectKind::Generator(generator) => generator_operation(generator, procedural, tile_patterns).ok_or("A mask generator uses CPU compositing.")?,
            EffectKind::ColorSelection(selection) => {
                // The baked ID map, or an image as ID map through the side table
                let ColorSelection { colors, tolerance, .. } = selection;
                let [offset, count] = procedural.pack_rgb(colors).ok_or("A color selection has invalid colors.")?;
                if !tolerance.is_finite() {
                    return Err("A color selection has invalid tolerance.");
                }

                let mut operation = Operation {
                    ids: [0, COLOR_SELECTION_OPCODE, 0, 0],
                    low: [*tolerance, 0.0, 0.0, 0.0],
                    procedural: [0, offset, count, 0],
                    ..Operation::zeroed()
                };
                stack::soften_selection(&mut operation, selection, procedural).ok_or("A color selection has invalid parameters.")?;
                operation
            }
            EffectKind::Anchor => {
                let publication = procedural.anchors.publish(effect.id, true);
                Operation { ids: [0, ANCHOR_PUBLISH_MASK, publication, 0], ..Operation::zeroed() }
            }
            EffectKind::Compare { op, value, tolerance, left, right, channel, hardness } => {
                if !value.is_finite() || !tolerance.is_finite() {
                    return Err("A mask comparison has invalid parameters.");
                }

                let compare = match op {
                    CompareOp::LesserThan => 0,
                    CompareOp::WithinTolerance => 1,
                    CompareOp::GreaterThan => 2,
                };
                let mut operation = Operation { ids: [0, COMPARE_OPCODE, compare, 0], low: [*value, *tolerance, 0.0, 0.0], ..Operation::zeroed() };
                stack::soften_compare(&mut operation, *hardness);

                // Stack reads resolve against the material channel at the sampled texel
                if left.reads_stack() || right.reads_stack() || (*left, *right) != (CompareSource::ThisMask, CompareSource::Constant) {
                    stack::read_layers(&mut operation, *left, *right, *channel);
                }
                operation
            }

            // Mask operations have no base color for lighting or PBR validation
            EffectKind::Filter(Filter::BakedLighting { .. } | Filter::EnvironmentLighting { .. } | Filter::PbrValidate(_)) => continue,
            _ => {
                let first_input = procedural.input_sources.len();
                let mut operation = point_effect(effect, procedural).ok_or("A mask effect uses CPU compositing.")?;
                stack::attach_distance_map(effect, &mut operation, procedural).ok_or("A mask effect's Distance Map uses CPU compositing.")?;
                stack::attach_gather_input(effect, &mut operation, procedural).ok_or("A mask effect's image input uses CPU compositing.")?;
                stack::bind_input_tiles(effect, &mut procedural.input_sources[first_input..], tile_patterns);
                operation
            }
        };
        if !effect.opacity.is_finite() {
            return Err("A mask effect has an invalid opacity.");
        }

        if let EffectKind::Fill { source, .. } = &effect.kind {
            bind_tile_source(&mut op, Some(source), tile_patterns);
        }
        op.low[3] = effect.opacity.clamp(0.0, 1.0);
        op.balance[2] = blend_code(effect.blend) as f32;

        // A lowering with a stage before its operation (`ProceduralInputs::precede_with_stage`)
        effects.extend(procedural.preceding_stage.take());
        effects.push(op);
    }
    Ok(if mask.background == MaskBackground::White { 1.0 } else { 0.0 })
}

// Bytecode values used by composite.wgsl. Keep these stable if BlendMode is reordered
fn blend_code(mode: BlendMode) -> u32 {
    use BlendMode::*;
    match mode {
        Normal | Passthrough => 0,
        Disable => 1,
        Replace => 2,
        Multiply => 3,
        Divide => 4,
        InverseDivide => 5,
        Darken => 6,
        Lighten => 7,
        LinearDodge => 8,
        Subtract => 9,
        InverseSubtract => 10,
        Difference => 11,
        Exclusion => 12,
        SignedAddition | LinearLight => 13,
        Overlay => 14,
        Screen => 15,
        LinearBurn => 16,
        ColorBurn => 17,
        ColorDodge => 18,
        SoftLight => 19,
        HardLight => 20,
        VividLight => 21,
        PinLight => 22,
        Tint => 23,
        Saturation => 24,
        Color => 25,
        Value => 26,
        NormalMapCombine => 27,
        NormalMapDetail => 28,
        NormalMapInverseDetail => 29,
    }
}

fn bind_tile_source(op: &mut Operation, source: Option<&Source>, patterns: &mut TilePatterns) {
    if op.ids[1] == TILE_GENERATOR_OPCODE
        && let Some(Source::Procedural { pattern, .. }) = source
    {
        let settings = pattern.tile.as_deref().cloned().unwrap_or_default();
        op.high[3] = patterns.register(settings, pattern.seed) as f32;
    }
}

/// The frame record of a placed planar or warp fill (its first image's alpha also controls the
/// non-image channels), as `op.uv[0]` of its operations.
fn register_decal(fill: &texturecraft_core::Fill, inputs: &mut ProceduralInputs) -> Result<Option<u32>, &'static str> {
    let Some(frame) = fill.projection.frame() else { return Ok(None) };
    register_frame(*frame, fill.sources.values(), fill.sampling, inputs).map(Some)
}

/// The frame record of `frame` cropped by the alpha of the first of `sources` with an image
/// there (`Texel::shape_cover`): an image, or the texel's UV tile's image of one image per UV
/// tile. Bilinear HQ `sampling` reads the alpha's halved levels.
fn register_frame<'a>(
    frame: texturecraft_core::Decal,
    sources: impl Iterator<Item = &'a Source>,
    sampling: Sampling,
    inputs: &mut ProceduralInputs,
) -> Result<u32, &'static str> {
    let usage = if sampling.filtering == texturecraft_core::Filtering::BilinearHq { ImageUse::MipmappedAlpha } else { ImageUse::Material };
    let mut alphas = Vec::new();
    for source in sources {
        match source {
            Source::Image { name, .. } => alphas.push(DecalAlpha::Image(inputs.materials.register_image(name, usage))),
            Source::ImageTiles { tiles, .. } => {
                alphas.push(DecalAlpha::Tiles(inputs.pack_tile_images(tiles, usage).ok_or("The GPU parameter table is full.")?));
            }
            Source::Uniform(_) | Source::Procedural { .. } | Source::Anchor { .. } => {}
        }
    }
    Ok(inputs.materials.register_decal(frame, alphas))
}

/// [`source_operation`] for a fill (a fill layer's channel, a content material or a mask fill),
/// which also reads one image per UV tile: a [`Source::ImageTiles`] compiles as an image source
/// whose `ext[3]` holds its tile-image table (`ProceduralInputs::pack_tile_images`); `fill_value`
/// in WGSL reads the texel's tile's image from it, and the fill covers nothing where that tile
/// has none, as the CPU's `Texel::fill_texel`.
fn fill_source_operation(
    source: Option<&Source>,
    projection: &Projection,
    sampling: Sampling,
    default: [f32; 3],
    channel: ChannelKind,
    inputs: &mut ProceduralInputs,
) -> Option<Operation> {
    let Some(Source::ImageTiles { tiles, normal_format }) = source else {
        return source_operation(source, projection, sampling, default, channel, inputs);
    };

    let first = Source::Image { name: tiles.values().next().cloned().unwrap_or_default(), normal_format: *normal_format };
    let mut op = source_operation(Some(&first), projection, sampling, default, channel, inputs)?;
    op.ext[3] = inputs.pack_tile_images(tiles, fill_projection::image_use(sampling, channel))?;
    Some(op)
}

fn source_operation(
    source: Option<&Source>,
    projection: &Projection,
    sampling: Sampling,
    default: [f32; 3],
    channel: ChannelKind,
    inputs: &mut ProceduralInputs,
) -> Option<Operation> {
    let mut op = Operation::zeroed();
    match source {
        None => op.low[..3].copy_from_slice(&default),
        Some(Source::Uniform(value)) => op.low[..3].copy_from_slice(value),
        Some(Source::Image { name, normal_format }) => {
            let kind = match channel {
                ChannelKind::Color => 0,
                ChannelKind::Scalar => 1,
                ChannelKind::Signed => 2,
                ChannelKind::NormalMap => {
                    if *normal_format == NormalFormat::DirectX {
                        4
                    } else {
                        3
                    }
                }
            };
            op.ids = [0, IMAGE_SOURCE_OPCODE, inputs.materials.register_image(name, fill_projection::image_use(sampling, channel)), kind];
            fill_projection::place_image(projection, sampling, &mut op, inputs)?;
        }

        // One image per UV tile only where a fill reads it (`fill_source_operation`)
        Some(Source::ImageTiles { .. }) => return None,
        Some(Source::Anchor { anchor, channel: read_channel, ramp }) => {
            let (reference, is_mask) = inputs.anchors.read(*anchor, *read_channel);
            let gray =
                matches!(read_channel.kind(), ChannelKind::Color | ChannelKind::NormalMap) && matches!(channel, ChannelKind::Scalar | ChannelKind::Signed);
            op.ids = [0, ANCHOR_SOURCE, reference, u32::from(gray) | (u32::from(read_channel.kind() == ChannelKind::Signed && !is_mask) << 1)];
            op.low[..3].copy_from_slice(&read_channel.default_value());
            if channel == ChannelKind::Color && !ramp.is_empty() {
                op.procedural[1..3].copy_from_slice(&inputs.pack_rgb(ramp)?);
            }
        }
        Some(Source::Procedural { pattern, low, high, ramp }) => {
            let kind = match pattern.kind {
                ProceduralKind::Clouds => 1,
                ProceduralKind::Perlin => 2,
                ProceduralKind::Noise => 3,
                ProceduralKind::Cells => 4,
                ProceduralKind::Grunge => 5,
                ProceduralKind::Scratches => 6,
                ProceduralKind::Wood => 7,
                ProceduralKind::Marble => 8,
                ProceduralKind::Gradient => 9,
                ProceduralKind::Pores => 11,
                ProceduralKind::Chips => 12,
                ProceduralKind::Streaks => 13,
                ProceduralKind::Checker => 48,
                ProceduralKind::Stripes => 49,
                ProceduralKind::Bricks => 50,
                ProceduralKind::Tiles => 51,
                ProceduralKind::Weave => 52,
                ProceduralKind::Twill => 53,
                ProceduralKind::Leather => 54,
                ProceduralKind::Hammered => 55,
                ProceduralKind::Brushed => 56,
                ProceduralKind::Voronoi => 57,
                ProceduralKind::Smudges => 58,
                ProceduralKind::HexagonTiles => 60,
                ProceduralKind::WaveScales => 61,
                ProceduralKind::HerringbonePlanks => 62,
                ProceduralKind::HalftoneDots => 63,
                ProceduralKind::DiamondBrocade => 64,
                ProceduralKind::TruchetArcs => 65,
                ProceduralKind::SmoothFur => 66,
                ProceduralKind::MackerelSky => 67,
                ProceduralKind::Billow => 68,
                ProceduralKind::ReptileScales => 69,
                ProceduralKind::Bark => 70,
                ProceduralKind::Flesh => 71,
                ProceduralKind::Camouflage => 72,
                ProceduralKind::Knit => 73,
                ProceduralKind::BasketWeave => 74,
                ProceduralKind::GooseEye => 75,
                ProceduralKind::SlubSilk => 76,
                ProceduralKind::StripFlooring => 77,
                ProceduralKind::KnottyWood => 78,
                ProceduralKind::TileGenerator => TILE_GENERATOR_OPCODE,
            };
            op.ids = [0, kind, pattern.seed, u32::from(pattern.invert)];
            op.low[..3].copy_from_slice(low);
            op.high[..3].copy_from_slice(high);
            op.uv[2] = pattern.scale.max(1e-4);
            op.uv[3] = pattern.contrast.max(0.0);
            op.balance[0] = pattern.balance;
            op.procedural[0] = pattern_pixels(pattern, inputs.resolution, inputs.texture_set).unwrap_or(0);

            // P8: a UV tile atlas's smaller tiles reduce the pattern at their own resolution
            op.ext[3] = udim::pattern_levels(pattern, inputs)?;
            if channel == ChannelKind::Color && !ramp.is_empty() {
                op.procedural[1..3].copy_from_slice(&inputs.pack_rgb(ramp)?);
            }
            fill_projection::place_procedural(projection, sampling, &mut op, inputs)?;
        }
    }

    // Coverage of every source kind (wrap, crop, backface, depth culling, decals)
    fill_projection::place_cover(projection, sampling, &mut op, inputs)?;
    op.low.iter().chain(&op.high).chain(&op.projection).chain(&op.uv).chain(&op.balance).all(|v| v.is_finite()).then_some(op)
}

fn generator_operation(generator: &Generator, inputs: &mut ProceduralInputs, patterns: &mut TilePatterns) -> Option<Operation> {
    // Wear, section and light controls take precedence over the generator kind
    if generator_p1::takes(generator) {
        return generator_p1::operation(generator, inputs, patterns);
    }

    // P3a: 3D Distance, 3D Linear Gradient and Grayscale Conversion
    if generator_p3a::ports(generator.kind) {
        return generator_p3a::generator_operation(generator, inputs, patterns);
    }

    // P3b: the whole-map kinds read a field built before the composite
    if p3b::is_field_kind(generator.kind) {
        return p3b::operation(generator, inputs);
    }

    // Any other kind with only its own controls composes on the CPU
    if generator.kind_controls().is_some() || !generator.on_earlier_model() {
        return None;
    }

    let kind = match generator.kind {
        GeneratorKind::EdgeWear => 40,
        GeneratorKind::Dirt => 41,
        GeneratorKind::ThinAreas => 42,
        GeneratorKind::Curvature => 43,
        GeneratorKind::AmbientOcclusion => 44,
        GeneratorKind::Position => 45,
        GeneratorKind::Direction => 46,
        _ => return None,
    };
    let direction = Vec3::from(generator.direction).try_normalize().unwrap_or(Vec3::Y);
    let mut op = Operation {
        ids: [0, kind, generator.seed, u32::from(generator.invert)],
        low: [generator.level, generator.softness.max(Generator::MIN_SOFTNESS), generator.noise_amount, 0.0],
        high: [direction.x, direction.y, direction.z, 0.0],
        projection: [generator.noise_scale.max(1e-3), generator.offset, generator.global.balance, generator.global.contrast],
        ..Operation::zeroed()
    };

    // The map the earlier model reads (GeneratorKind::inputs lists the newer controls' maps too)
    let earlier_input = match generator.kind {
        GeneratorKind::EdgeWear | GeneratorKind::Curvature => Some(BakedMap::Curvature),
        GeneratorKind::Dirt | GeneratorKind::AmbientOcclusion => Some(BakedMap::AmbientOcclusion),
        GeneratorKind::ThinAreas => Some(BakedMap::Thickness),
        _ => None,
    };
    if let Some(source) = earlier_input.and_then(|map| generator.inputs.get(&map)) {
        let mut source_op = source_operation(Some(source), &Projection::default(), Sampling::SAVED_BEFORE, [0.0; 3], ChannelKind::Scalar, inputs)?;
        bind_tile_source(&mut source_op, Some(source), patterns);
        inputs.generator_sources.push(source_op);
        op.effects[3] = inputs.generator_sources.len() as u32;
    }

    // A micro detail saved before Micro Details: its anchor's height times the amount
    if let Some((anchor, amount)) = generator.earlier_micro() {
        let source = Source::Anchor { anchor, channel: Channel::Height, ramp: Vec::new() };
        let source = source_operation(Some(&source), &Projection::default(), Sampling::SAVED_BEFORE, [0.0; 3], ChannelKind::Signed, inputs)?;
        inputs.generator_sources.push(source);
        op.effects[2] = inputs.generator_sources.len() as u32;
        op.uv[2] = amount;
    }
    op.spatial[2] = u32::from(generator.global.blur > 0.0 || generator.resolution.can_reduce());
    let (blur, cell) = generator_stage(generator, inputs.resolution, inputs);
    if let (Some(_), _) | (None, 2..) = (blur, cell) {
        inputs.generator_stages.push((blur, cell));
        op.spatial[1] = inputs.generator_stages.len() as u32;

        // P8: the generator's cells and blur at each further UV tile scale
        let levels: Vec<_> = inputs.levels.iter().map(|&resolution| generator_stage(generator, resolution, inputs)).collect();
        inputs.generator_levels.push(levels);
    }

    // P2: the micro details' maps, and the micro curvature detail sizes read with them blur
    let reads_levels = op.effects[3] == 0
        && matches!(generator.kind, GeneratorKind::Curvature | GeneratorKind::EdgeWear)
        && generator.detail.as_ref().is_some_and(|detail| detail.blurred_sizes_in_use().contains(&true));
    op.uv[3] = generator_p2::generator_record(generator, reads_levels, inputs)?;
    if matches!(generator.kind, GeneratorKind::Curvature | GeneratorKind::EdgeWear)
        && let Some(detail) = &generator.detail
    {
        op.uv[..2].copy_from_slice(&inputs.pack_curvature(detail, op.effects[3] == 0)?);
    }
    op.low.iter().chain(&op.projection).all(|x| x.is_finite()).then_some(op)
}

/// A generator's blur and cell side for a UV tile of `resolution` texels (`generator_region` in
/// eval.rs): its blur stage, if it blurs, and its cells' side in texels.
fn generator_stage(generator: &Generator, resolution: u32, inputs: &ProceduralInputs) -> (Option<NeighbourhoodFilter>, u32) {
    let cell = generator.resolution.cell(resolution, inputs.texture_set);
    let blur = (generator.global.blur_radius_at(resolution).round() > 0.0)
        .then(|| Filter::Blur { radius: generator.global.blur_radius(), wrap: false })
        .and_then(|blur| NeighbourhoodFilter::new(&blur, resolution, inputs.longest_side, 1.0, None));
    (blur, cell)
}

/// One effect as a GPU point operation, or a neighbourhood stage. None for any kind or setting
/// the GPU program does not evaluate as the CPU does, so the stack composites on the CPU.
fn point_effect(effect: &Effect, inputs: &mut ProceduralInputs) -> Option<Operation> {
    use Filter::*;

    // Per-channel blends are checked by the content caller; a mask ignores them
    if !effect.opacity.is_finite() {
        return None;
    }

    let mut op = Operation::zeroed();
    let (kind, params) = match &effect.kind {
        EffectKind::Levels(levels) => {
            // The shader reads clamp alongside the combined output handles
            op.high[..3].copy_from_slice(&[levels.out_low, levels.out_high, f32::from(u8::from(levels.clamp))]);
            let mut component_words = [[0.0; 5]; 3];
            for (index, (values, curve)) in component_words.iter_mut().zip(levels.rgb).enumerate() {
                if curve != LevelsCurve::default() {
                    op.ids[2] |= 1 << index;
                    *values = [curve.in_low, curve.in_high, curve.gamma, curve.out_low, curve.out_high];
                }
            }
            if op.ids[2] != 0 {
                op.ext[0] = inputs.pack_params(component_words.as_flattened())?;
            }

            (LEVELS_OPCODE, [levels.in_low, levels.in_high, levels.gamma])
        }
        EffectKind::Filter(filter) => match filter {
            Invert => (21, [0.0; 3]),
            Threshold { level, mode } => {
                // The comparison in ids.z: 0 at or above (projects saved before the modes), 1 above, 2 below, 3 at or below
                op.ids[2] = match mode {
                    ThresholdMode::GreaterOrEqual => 0,
                    ThresholdMode::Greater => 1,
                    ThresholdMode::Lower => 2,
                    ThresholdMode::LowerOrEqual => 3,
                };
                (22, [*level, 0.0, 0.0])
            }
            ContrastLuminosity { contrast, luminosity } => (23, [*contrast, *luminosity, 0.0]),
            Posterize { levels, alpha: false } => (24, [*levels, 0.0, 0.0]),
            Clamp { min, max } => (25, [min.min(*max), min.max(*max), 0.0]),
            HistogramScan { position, contrast, invert_position: false } => (26, [*position, *contrast, 0.0]),
            HistogramRange { range, position } => (27, [*range, *position, 0.0]),
            HistogramShift { offset } => (28, [*offset, 0.0, 0.0]),
            Grayscale => (29, [0.0; 3]),
            NormalInvert => (30, [0.0; 3]),
            Hsl { hue, saturation, lightness, perceptive: false } => (31, [*hue, *saturation, *lightness]),
            ColorBalance { shadows, midtones, highlights } => {
                op.high[..3].copy_from_slice(midtones);
                op.projection[..3].copy_from_slice(highlights);
                (32, *shadows)
            }

            // An evenly spaced linear ramp read from the plain gray
            GradientMap { colors, positions, quantity: None, input, linear: true, debug: false } if positions.is_empty() && input.is_unchanged() => {
                op.procedural[1..3].copy_from_slice(&inputs.pack_rgb(colors)?);
                (33, [0.0; 3])
            }
            ReplaceColor { from, to, tolerance, softness } => {
                op.high[..3].copy_from_slice(to);
                op.projection[..2].copy_from_slice(&[tolerance.clamp(0.0, 1.0), softness.clamp(0.0, 1.0)]);
                (34, *from)
            }
            BakedLighting { azimuth, elevation, light, ambient, occlusion, stylized: None } => {
                let (sa, ca) = azimuth.to_radians().sin_cos();
                let (se, ce) = elevation.to_radians().sin_cos();
                op.high[..3].copy_from_slice(&[ce * sa, se, ce * ca]);
                (BAKED_LIGHTING_OPCODE, [*light, *ambient, occlusion.clamp(0.0, 1.0)])
            }

            // Invert switched off and a filter not chosen yet change nothing
            InvertOff | Empty => (NOOP_EFFECT_OPCODE, [0.0; 3]),
            filter if gpu_neighbourhood::supports(filter) => {
                // A known stage whose size reaches nothing leaves the field as the CPU does
                let spatial = NeighbourhoodFilter::new(filter, inputs.resolution, inputs.longest_side, effect.opacity, None);
                if spatial.is_some() {
                    op.ids[2] = inputs.filters.len() as u32;
                    inputs.filters.push((filter.clone(), effect.opacity));
                }
                (if spatial.is_some() { NEIGHBOURHOOD_OPCODE } else { NOOP_EFFECT_OPCODE }, [0.0; 3])
            }

            // Every other filter, and new settings of the ones above: a GPU port package lowers it, or the stack composites on the CPU
            filter => packages::lower_filter(filter, effect, &mut op, inputs)?,
        },
        _ => return None,
    };
    op.ids[1] = kind;
    op.low = [params[0], params[1], params[2], effect.opacity.clamp(0.0, 1.0)];
    op.low.iter().chain(&op.high).chain(&op.projection).all(|x| x.is_finite()).then_some(op)
}

// Three 10-bit components followed by a validity bit
fn encode_baked_normal(normal: [f32; 3]) -> u32 {
    if !normal.iter().all(|value| (0.0..=1.0).contains(value)) {
        return 0;
    }

    // An even scale preserves the flat normal's exact 0.5 components
    let [x, y, z] = [normal[0], normal[1], normal[2].sqrt()].map(|value| (value * 1022.0 + 0.5) as u32);

    // Square-root encoding preserves precision near zero, where RNM is most sensitive
    let z = z.max(u32::from(normal[2] > 0.0));
    x | (y << 10) | (z << 20) | (1 << 30)
}

fn validate_triangle_grid(grid: &UvGBuffer) -> Result<(), String> {
    let texels = u64::from(grid.width) * u64::from(grid.height);
    if texels == 0 || grid.tri.len() as u64 != texels {
        return Err("The UV triangle data does not match the texture dimensions.".into());
    }

    Ok(())
}

fn coverage_word(triangles: &[u32]) -> u32 {
    triangles.iter().enumerate().fold(0, |word, (bit, &triangle)| word | (u32::from(triangle != NO_TRI) << bit))
}

fn input_texture(device: &wgpu::Device, label: &str, size: (u32, u32), layers: u32, format: wgpu::TextureFormat) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: layers },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

fn write_input<T: Pod>(queue: &wgpu::Queue, texture: &wgpu::Texture, size: (u32, u32), row_layer: (u32, u32), texels: &[T]) {
    queue.write_texture(
        wgpu::TexelCopyTextureInfo { origin: wgpu::Origin3d { x: 0, y: row_layer.0, z: row_layer.1 }, ..texture.as_image_copy() },
        bytemuck::cast_slice(texels),
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(size.0 * size_of::<T>() as u32), rows_per_image: None },
        wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
    );
}

/// What `Renderer::composite_on_gpu` answers while a new program's pipelines compile on worker
/// threads: neither a failure nor a reason for the CPU; the viewport keeps its last result and
/// asks again.
pub const GPU_PIPELINES_PENDING: &str = "GPU pipelines are compiling.";

/// The input fits beside resident inputs once working buffers or outstanding reservations retire.
pub(crate) use crate::gpu_memory::upload_budget::MATERIAL_CACHE_BUDGET_BUSY;

/// A bounded UV upload will continue on the next viewport update.
pub const GPU_SURFACE_PENDING: &str = "GPU surface data is uploading.";

/// The work one submission of the whole-set pre-pass's kernels may hold
fn pre_pass_budget() -> u64 {
    #[cfg(all(test, not(target_arch = "wasm32")))]
    if let Some(budget) = PRE_PASS_TEST_BUDGET.get() {
        return budget;
    }

    MAX_TILE_WORK_PER_SUBMISSION
}

/// The paint words one upload of the whole-set pre-pass may hold
fn pre_pass_paint_words(max_words: usize) -> usize {
    #[cfg(all(test, not(target_arch = "wasm32")))]
    if let Some(words) = PRE_PASS_TEST_PAINT_WORDS.get() {
        return words;
    }

    max_words
}

#[cfg(all(test, not(target_arch = "wasm32")))]
thread_local! {
    /// Test seam: a smaller work budget for the pre-pass's kernels (their row chunks)
    pub(crate) static PRE_PASS_TEST_BUDGET: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
    /// Test seam: a smaller paint upload for the pre-pass (its per-chunk windows)
    pub(crate) static PRE_PASS_TEST_PAINT_WORDS: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    /// Test seam: shorter whole-set pre-pass stripes
    pub(crate) static PRE_PASS_TEST_STRIPE_ROWS: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
    /// Tests: the per-chunk paint windows the pre-pass uploaded
    pub(crate) static PRE_PASS_CHUNK_WINDOWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Tests: the chunks that uploaded banded inputs (`BandedInputs::upload`)
    pub(crate) static BANDED_UPLOADS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Tests: the waits for earlier chunks before a chunk's paint and banded inputs upload
    pub(crate) static UPLOAD_WAITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Bound scratch by the adapter limits and the shader's 32-bit word addressing.
/// The paint words one upload may hold: what the device binds as one storage buffer. Updates
/// split into windows of this size; only a single texel whose paint exceeds the device is
/// refused.
fn max_paint_words(limits: &wgpu::Limits) -> usize {
    usize::try_from(scratch_limit(limits) / 4).unwrap_or(usize::MAX)
}

fn scratch_limit(limits: &wgpu::Limits) -> u64 {
    let addressable = (u64::from(u32::MAX) + 1) * 4;
    limits.max_storage_buffer_binding_size.min(limits.max_buffer_size).min(addressable)
}

/// The source texels [low, high) a prepare chunk `[x, y, columns, rows]` of a pre-pass field at
/// `field_rect` (origin as i32 bits) reads paint at: the chunk itself, moved into the set when it
/// lies in one periodic copy of a wrapping program, else the whole axis there.
fn chunk_paint(field_rect: [u32; 4], [x, y, columns, rows]: [u32; 4], size: (u32, u32), wraps: bool) -> ([u32; 2], [u32; 2]) {
    let axis = |origin: u32, start: u32, count: u32, side: u32| -> (u32, u32) {
        let low = i64::from(origin as i32) + i64::from(start);
        let high = low + i64::from(count);
        let side = i64::from(side.max(1));
        if !wraps {
            return (low.clamp(0, side) as u32, high.clamp(0, side) as u32);
        }

        let copy = low.div_euclid(side);
        if (high - 1).div_euclid(side) != copy {
            return (0, side as u32);
        }

        ((low - copy * side) as u32, (high - copy * side) as u32)
    };
    let (left, right) = axis(field_rect[0], x, columns, size.0);
    let (upper, lower) = axis(field_rect[1], y, rows, size.1);
    ([left, upper], [right, lower])
}

/// The set in the field-local texels of `field_rect` (origin as i32 bits) [x0, y0, x1, y1]:
/// what a stage that does not wrap stays within (`NeighbourhoodRegion::bounds`).
fn field_bounds(field_rect: [u32; 4], source_size: (u32, u32)) -> [i32; 4] {
    let origin = [field_rect[0] as i32, field_rect[1] as i32];
    [-origin[0], -origin[1], source_size.0 as i32 - origin[0], source_size.1 as i32 - origin[1]]
}

/// Whether one texel's fill work fits a band: the bands and submissions split an update of any
/// size, but not a texel. Only a single texel beyond a whole band's budget is refused.
fn check_texel_work(work_per_pixel: u64) -> Result<(), &'static str> {
    if work_per_pixel > MAX_TILE_WORK_PER_BAND {
        return Err("The fill work of one texel exceeds what a GPU dispatch may hold.");
    }

    Ok(())
}

fn composite_band_size(width: u32, tile_work_per_pixel: u64) -> (u32, u32) {
    let texels = MAX_TILE_WORK_PER_BAND / tile_work_per_pixel.max(1);

    // Leave room for a full workgroup of rows when a costly pattern needs narrower bands
    let width = width.min((texels / u64::from(WORKGROUP)).max(1) as u32);
    let rows = (texels / u64::from(width)).clamp(1, u64::from(ROWS)) as u32;
    (width, rows)
}

/// The set rows [low, high) whose row-addressed inputs (`BandedInputs`) the display rows of
/// `chunk` read: its source rows and `reach` texels around them, within the set
fn input_rows(chunk: CompositeRegion, shift: u32, reach: u32, height: u32) -> [u32; 2] {
    let low = (chunk.min[1] << shift).saturating_sub(reach).min(height);
    let high = (chunk.max[1] << shift).saturating_add(reach).min(height);
    [low, high.max(low)]
}

/// Split only when the paint for this viewport window exceeds the device budget. Include a
/// source halo because the UV padding shader can choose a texel from an adjoining window.
/// `sampled`: the composite reads paint at one texel per display block, so the windows hold
/// only those texels. `inputs` says whether the banded inputs of a chunk's
/// input rows ([`input_rows`]) fit the device; chunks whose inputs do not split by rows.
fn paint_windows(
    program: &CompositeProgram,
    regions: &[CompositeRegion],
    size: (u32, u32),
    (shift, sampled): (u32, bool),
    radius: u32,
    limit: usize,
    inputs: &dyn Fn(CompositeRegion) -> bool,
) -> Result<Vec<(CompositeRegion, CompositePaintWindow, usize)>, String> {
    let step = 1 << shift;

    // Match the histogram coordinates in composite.wgsl, including a source narrower than a block
    let histogram = (program.mask_preview || program.thumb[0] != 0) && program.thumb[3] == 0 && program.thumb[2] >= 3;
    let sample_offset = if histogram { [size.0, size.1].map(|side| side.min(step) / 2) } else { [0; 2] };

    let mut work: Vec<CompositeRegion> = regions.iter().rev().copied().collect();
    let mut windows = Vec::new();
    while let Some(chunk) = work.pop() {
        if !inputs(chunk) {
            // Tiling: the band's UV and baked inputs exceed the device, so it splits by rows
            let length = chunk.max[1] - chunk.min[1];
            if length < 2 {
                return Err("The UV and baked inputs of one row of GPU texels exceed the adapter's limits.".into());
            }

            let middle = chunk.min[1] + length / 2;
            work.push(CompositeRegion { min: [chunk.min[0], middle], max: chunk.max });
            work.push(CompositeRegion { min: chunk.min, max: [chunk.max[0], middle] });
            continue;
        }

        let mut source = CompositeRegion { min: chunk.min.map(|p| p << shift), max: chunk.max.map(|p| p << shift) }.expanded(radius);
        if program.filters.wraps() {
            // A wrapping program's fields read the far side of the set across a crossed edge
            for (axis, side) in [size.0, size.1].into_iter().enumerate() {
                if (chunk.min[axis] << shift) < radius || source.max[axis] > side {
                    (source.min[axis], source.max[axis]) = (0, side);
                }
            }
        }
        let mut window = CompositePaintWindow::covering(source.min, source.max, [size.0, size.1], &program.paint);
        if sampled {
            window = window.sampled(step, sample_offset);
        }

        if let Some(words) = window.words(&program.paint, limit) {
            windows.push((chunk, window, words));
            continue;
        }

        let width = chunk.max[0] - chunk.min[0];
        let height = chunk.max[1] - chunk.min[1];
        let axis = usize::from(height >= width);
        let length = chunk.max[axis] - chunk.min[axis];
        if length < 2 {
            return Err("Paint inputs for one GPU texel exceed the adapter's buffer limit".into());
        }

        let mut first = chunk;
        let mut second = chunk;
        let middle = chunk.min[axis] + length / 2;
        first.max[axis] = middle;
        second.min[axis] = middle;
        work.push(second);
        work.push(first);
    }
    Ok(windows)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod procedural_tests {
    use super::*;
    use crate::{headless::Headless, readback::Readback};
    use texturecraft_compose::PatternContext;
    use texturecraft_compose::pattern::{Coords, procedural_in};
    use texturecraft_core::{CompareSource, Fill, HighpassSpace, Layer, Levels, Mask, OutputResolution, Procedural, TextureSet};
    use texturecraft_geom::primitives;
    use texturecraft_texel::{srgb_lut, to_u16};

    #[test]
    fn channel_overrides_preserve_both_color_match_tile_inputs() {
        use texturecraft_core::{ChannelBlend, ChannelFormat, ColorMatch, Filter, ImageInput, SourceColorMode, TargetColorMode};

        let channels = [Channel::BaseColor, Channel::Emissive];
        let mut project = Project::new("Color Match tiles", "builtin:plane");
        let mut set = TextureSet::new("Plane", 0, TILE);
        set.channels = channels.iter().map(|&channel| (channel, ChannelFormat::default_for(channel))).collect();
        project.texture_sets.push(set);
        let mut layer = Layer::new(project.alloc_id(), "Fill", LayerKind::Fill(Fill::default()), &channels);
        let filter = ColorMatch { source_mode: SourceColorMode::Input, target_mode: TargetColorMode::ImageInput, ..ColorMatch::LIBRARY };
        let mut effect = Effect::new(project.alloc_id(), EffectKind::Filter(Filter::ColorMatch(filter)));
        effect.channel_blends.insert(Channel::Emissive, ChannelBlend { mode: BlendMode::Normal, opacity: 0.5 });
        for (seed, input) in [(12, ImageInput::SOURCE_INPUT), (34, ImageInput::TARGET_INPUT)] {
            let pattern = Procedural { seed, ..Procedural::new(ProceduralKind::TileGenerator) };
            effect.inputs.insert(input.id.into(), Source::Procedural { pattern, low: [0.0; 3], high: [1.0; 3], ramp: Vec::new() });
        }
        layer.content_effects.push(effect);
        project.insert_layer(0, layer, None, false).unwrap();

        let program = CompositeProgram::try_compile_region(&project, &PixelStore::default(), 0, None).unwrap();
        let tiles: Vec<_> = program.operations.iter().filter(|op| op.ids[1] == TILE_GENERATOR_OPCODE).map(|op| op.high[3]).collect();

        assert_eq!(tiles.len(), 4);
        assert_ne!(tiles[0], tiles[1]);
        assert_eq!(&tiles[..2], &tiles[2..]);
    }

    #[test]
    fn material_underlay_checks_drawn_anchor_readers() {
        let channels = [Channel::BaseColor];
        let mut project = Project::new("Underlay anchors", "builtin:plane");
        let mut set = TextureSet::new("Plane", 0, TILE);
        set.channels.retain(|&(channel, _)| channel == Channel::BaseColor);
        project.texture_sets.push(set);
        let below = project.alloc_id();
        let anchor = project.alloc_id();
        let mut layer = Layer::new(below, "Underlay", LayerKind::Fill(Fill::default()), &channels);
        layer.content_effects.push(Effect::new(anchor, EffectKind::Anchor));
        project.insert_layer(0, layer, None, false).unwrap();

        let paint = project.alloc_id();
        project.insert_layer(0, Layer::new(paint, "Paint", LayerKind::Paint, &channels), None, false).unwrap();
        let folder = project.alloc_id();
        project.insert_layer(0, Layer::new(folder, "Folder", LayerKind::folder(), &channels), None, false).unwrap();
        let reader = project.alloc_id();
        let source = Source::Anchor { anchor, channel: Channel::BaseColor, ramp: Vec::new() };
        let fill = Fill { sources: BTreeMap::from([(Channel::BaseColor, source)]), ..Fill::default() };
        let mut layer = Layer::new(reader, "Anchor reader", LayerKind::Fill(fill), &channels);
        layer.visible = false;
        project.insert_layer(0, layer, Some(folder), true).unwrap();

        let mut pixels = PixelStore::default();
        pixels.layer_mut(paint, Channel::BaseColor, (TILE, TILE)).set(0, 0, &[u16::MAX; 4]);
        let compile = |project: &Project| CompositeProgram::try_compile_above(project, &pixels, 0, 1, None, None);
        let boundary = "The GPU layer stack reads across the CPU material boundary.";
        assert!(compile(&project).unwrap().layer_count > 0, "the hidden reader must not block the paint draw");

        project.layer_mut(reader).unwrap().visible = true;
        assert_eq!(compile(&project).err(), Some(boundary));
        project.layer_mut(folder).unwrap().visible = false;
        assert!(compile(&project).is_ok(), "a hidden folder does not draw its readers");

        project.layer_mut(reader).unwrap().visible = false;
        let instance = project.alloc_id();
        let layer = Layer::new(instance, "Instance", LayerKind::Instance { source: reader }, &[]);
        project.insert_layer(0, layer, None, false).unwrap();
        assert_eq!(compile(&project).err(), Some(boundary), "a visible instance still draws its hidden source");

        let mask_effect = project.alloc_id();
        let mut mask = Mask::new(MaskBackground::White);
        mask.effects.push(Effect::new(
            mask_effect,
            EffectKind::Fill {
                source: Source::Anchor { anchor, channel: Channel::BaseColor, ramp: Vec::new() },
                projection: Projection::default(),
                sampling: Sampling::SAVED_BEFORE,
            },
        ));
        let source = project.layer_mut(reader).unwrap();
        source.kind = LayerKind::Fill(Fill::default());
        source.mask = Some(mask);
        assert_eq!(compile(&project).err(), Some(boundary), "an inherited mask can read the anchor");
        project.layer_mut(instance).unwrap().mask = Some(Mask::new(MaskBackground::White));
        assert!(compile(&project).is_ok(), "the instance mask replaces the source mask");
    }

    #[test]
    fn mask_and_content_anchors_match_cpu_in_material_and_mask_views() {
        use texturecraft_compose::eval::{Composite, Inputs, composite_tiles, mask_image};
        use texturecraft_compose::tile_bytes;
        use texturecraft_core::MicroDetails;

        let Ok(mut gpu) = Headless::new() else { return };
        const SIZE: u32 = 64;
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let gbuf = Arc::new(UvGBuffer::new(&mesh, 0, SIZE, SIZE).unwrap());
        let mut project = Project::new("Anchor stages", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, SIZE));
        let channels = [Channel::BaseColor, Channel::Height];
        let folder = project.alloc_id();
        let mut group = Layer::new(folder, "Translucent folder", LayerKind::folder(), &channels);
        group.channels.get_mut(&Channel::Height).unwrap().opacity = 0.45;
        project.insert_layer(0, group, None, false).unwrap();
        let lower = project.alloc_id();
        let mask_anchor = project.alloc_id();
        let height_anchor = project.alloc_id();
        let source = BTreeMap::from([(Channel::Height, Source::Uniform([0.8; 3]))]);
        let mut layer = Layer::new(lower, "Donor", LayerKind::Fill(Fill { sources: source, ..Fill::default() }), &channels);
        let mut mask = Mask::new(MaskBackground::Black);
        mask.effects.push(Effect::new(
            project.alloc_id(),
            EffectKind::Fill { source: Source::Uniform([0.6; 3]), projection: Projection::default(), sampling: Sampling::SAVED_BEFORE },
        ));
        mask.effects.push(Effect::new(mask_anchor, EffectKind::Anchor));
        mask.effects.push(Effect::new(project.alloc_id(), EffectKind::Filter(Filter::Invert)));
        layer.mask = Some(mask);
        layer.content_effects.push(Effect::new(height_anchor, EffectKind::Anchor));
        layer.content_effects.push(Effect::new(project.alloc_id(), EffectKind::Filter(Filter::Invert)));
        project.insert_layer(0, layer, Some(folder), true).unwrap();

        let after_group = project.alloc_id();
        let after_group_anchor = project.alloc_id();
        let mut bookmark = Layer::new(after_group, "Mixed height", LayerKind::Fill(Fill::default()), &channels);
        bookmark.channels.get_mut(&Channel::Height).unwrap().mode = BlendMode::Disable;
        bookmark.content_effects.push(Effect::new(after_group_anchor, EffectKind::Anchor));
        project.insert_layer(0, bookmark, None, false).unwrap();

        let owner = project.alloc_id();
        let source = BTreeMap::from([(
            Channel::BaseColor,
            Source::Anchor { anchor: mask_anchor, channel: Channel::BaseColor, ramp: vec![[0.1, 0.15, 0.3], [0.8, 0.45, 0.2]] },
        )]);
        let mut layer = Layer::new(owner, "Reader", LayerKind::Fill(Fill { sources: source, ..Fill::default() }), &channels);
        let mut mask = Mask::new(MaskBackground::Black);
        let mut generator = crate::gpu_composite::oracle::earlier_generator(GeneratorKind::AmbientOcclusion);
        generator.micro = MicroDetails::of_anchor(GeneratorKind::AmbientOcclusion, height_anchor, 0.8).map(Box::new);
        generator.inputs.insert(BakedMap::AmbientOcclusion, Source::Anchor { anchor: mask_anchor, channel: Channel::BaseColor, ramp: Vec::new() });
        generator.global.blur = 0.7;
        mask.effects.push(Effect::new(project.alloc_id(), EffectKind::Generator(generator)));

        // P1: the section and light controls read anchors as their inputs too, as a gray and as a direction, and P2's texture slot
        let anchored = Source::Anchor { anchor: mask_anchor, channel: Channel::BaseColor, ramp: Vec::new() };
        let mut section = Generator::new(GeneratorKind::AmbientOcclusion);
        section.inputs.insert(BakedMap::AmbientOcclusion, anchored.clone());
        section.section = section.section.map(|section| texturecraft_core::SectionParameters { balance: 0.3, ..section });

        // P2: a texture slot holding an anchor reads it unprojected
        let texture = texturecraft_core::TextureLayer { enabled: true, source: Some(anchored.clone()), opacity: 0.6, ..Default::default() };
        section.texture = Some(Box::new(texture));
        let mut light = Generator::new(GeneratorKind::Direction);
        light.inputs.insert(BakedMap::WorldNormal, anchored);
        for generator in [section, light] {
            let mut controls = Effect::new(project.alloc_id(), EffectKind::Generator(generator));
            controls.opacity = 0.4;
            mask.effects.push(controls);
        }
        let mut mix_height = Effect::new(
            project.alloc_id(),
            EffectKind::Fill {
                source: Source::Anchor { anchor: after_group_anchor, channel: Channel::Height, ramp: Vec::new() },
                projection: Projection::default(),
                sampling: Sampling::SAVED_BEFORE,
            },
        );
        mix_height.opacity = 0.3;
        mask.effects.push(mix_height);
        layer.mask = Some(mask);
        project.insert_layer(0, layer, None, false).unwrap();

        let pixels = PixelStore::default();
        let baked = BakedMaps::default();
        let images = ImageStore::default();
        let inputs = Inputs {
            project: &project,
            ts: 0,
            mesh: &mesh,
            gbuf: &gbuf,
            pixels: &pixels,
            baked: &baked,
            images: &images,
            block_scales: project.texture_sets[0].block_scales(),
            preview: None,
            bounds: mesh.bounds(),
        };
        let mut oracle = Composite::new(&channels, SIZE);
        composite_tiles(&inputs, &mut oracle, &[(0, 0)]);
        let expected = tile_bytes(&oracle, &baked, texturecraft_core::AoMixing::Multiply, DisplayKind::BaseColor, 0, 0);
        gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[((SIZE, SIZE), 0)], 1);
        let mut program = CompositeProgram::try_compile_region(&project, &pixels, 0, None).unwrap();
        program.set_surface_inputs(&mesh, &gbuf, None).unwrap();
        gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &program).unwrap();
        let texture = gpu.renderer.display_textures()[0][DisplayKind::BaseColor as usize];
        let (_, _, actual) = Readback::blocking(&gpu.device, &gpu.queue, texture).unwrap();
        assert!(actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 2));

        let expected = mask_image(&inputs, owner, SIZE).unwrap();
        let mut program = CompositeProgram::try_compile_mask_preview(&project, &pixels, 0, owner, None, None).unwrap();
        program.set_surface_inputs(&mesh, &gbuf, None).unwrap();
        gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &program).unwrap();
        let (_, _, actual) = Readback::blocking(&gpu.device, &gpu.queue, gpu.renderer.aux_texture(0).unwrap()).unwrap();
        assert!(actual.as_chunks::<4>().0.iter().zip(expected).all(|(pixel, value)| pixel[0].abs_diff(value) <= 2));
    }

    #[test]
    fn restricted_passthrough_groups_publish_child_anchors_on_both_parts() {
        use texturecraft_compose::eval::{Composite, Inputs, composite_tiles};
        use texturecraft_compose::tile_bytes;
        use texturecraft_geom::SubMesh;

        let Ok(mut gpu) = Headless::new() else { return };
        let mut mesh = primitives::plane(1.0, 1);
        let original = mesh.submeshes[0].clone();
        mesh.submeshes[0].count = 3;
        mesh.submeshes.push(SubMesh { name: "Other part".into(), start: 3, count: 3, ..original.clone() });
        let mesh = Arc::new(mesh);
        let gbuf = Arc::new(UvGBuffer::new(&mesh, 0, TILE, TILE).unwrap());
        let probes = [0, 1].map(|id| gbuf.tri.iter().position(|&tri| tri == id).unwrap());

        let mut project = Project::new("Part-restricted anchors", "builtin:plane");
        let mut set = TextureSet::new("Plane", 0, TILE);
        set.channels.push((Channel::Opacity, texturecraft_core::ChannelFormat::default_for(Channel::Opacity)));
        let channels = set.channel_list();
        project.texture_sets.push(set);
        let folder = project.alloc_id();
        let mut group = Layer::new(folder, "One part", LayerKind::folder(), &channels);
        for blend in group.channels.values_mut() {
            blend.mode = BlendMode::Passthrough;
        }
        group.geometry_mask = Some(vec![original.name]);
        project.insert_layer(0, group, None, false).unwrap();

        let donor = project.alloc_id();
        let mask_anchor = project.alloc_id();
        let content_anchor = project.alloc_id();
        let material_anchor = project.alloc_id();
        let mut donor = Layer::new(
            donor,
            "Donor",
            LayerKind::Fill(Fill { sources: BTreeMap::from([(Channel::BaseColor, Source::Uniform([0.95; 3]))]), ..Default::default() }),
            &channels,
        );
        let mut mask = Mask::new(MaskBackground::Black);
        mask.effects.push(Effect::new(
            project.alloc_id(),
            EffectKind::Fill { source: Source::Uniform([0.8; 3]), projection: Projection::default(), sampling: Sampling::SAVED_BEFORE },
        ));
        mask.effects.push(Effect::new(mask_anchor, EffectKind::Anchor));
        donor.mask = Some(mask);
        donor.content_effects.push(Effect::new(content_anchor, EffectKind::Anchor));
        donor.content_effects.push(Effect::new(project.alloc_id(), EffectKind::Filter(Filter::Invert)));
        donor.content_effects.push(Effect::new(material_anchor, EffectKind::Anchor));
        project.insert_layer(0, donor, Some(folder), true).unwrap();

        let reader = project.alloc_id();
        let sources = [(Channel::Opacity, mask_anchor), (Channel::Roughness, content_anchor), (Channel::Metallic, material_anchor)]
            .into_iter()
            .map(|(target, anchor)| (target, Source::Anchor { anchor, channel: Channel::BaseColor, ramp: Vec::new() }))
            .collect();
        project.insert_layer(0, Layer::new(reader, "Reader", LayerKind::Fill(Fill { sources, ..Default::default() }), &channels), None, false).unwrap();

        let pixels = PixelStore::default();
        let baked = BakedMaps::default();
        let images = ImageStore::default();
        let mut cpu = Composite::new(&channels, TILE);
        composite_tiles(
            &Inputs {
                project: &project,
                ts: 0,
                mesh: &mesh,
                gbuf: &gbuf,
                pixels: &pixels,
                baked: &baked,
                images: &images,
                block_scales: project.texture_sets[0].block_scales(),
                preview: None,
                bounds: mesh.bounds(),
            },
            &mut cpu,
            &[(0, 0)],
        );
        gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[((TILE, TILE), 0)], 1);
        let mut program = CompositeProgram::try_compile_region(&project, &pixels, 0, None).unwrap();
        program.set_surface_inputs(&mesh, &gbuf, None).unwrap();
        gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &program).unwrap();
        for kind in [DisplayKind::BaseColor, DisplayKind::Orm] {
            let expected = tile_bytes(&cpu, &baked, texturecraft_core::AoMixing::Multiply, kind, 0, 0);
            let texture = gpu.renderer.display_textures()[0][kind as usize];
            let (_, _, actual) = Readback::blocking(&gpu.device, &gpu.queue, texture).unwrap();
            for (part, texel) in probes.into_iter().enumerate() {
                let (actual, expected) = (&actual[texel * 4..][..4], &expected[texel * 4..][..4]);
                assert!(actual.iter().zip(expected).all(|(a, b)| a.abs_diff(*b) <= 2), "{kind:?}, part {part}: GPU {actual:?}, CPU {expected:?}");
            }
        }
    }

    #[test]
    fn generator_global_blur_and_resolution_match_cpu_with_an_image_override() {
        use texturecraft_compose::{
            ImageRes,
            eval::{Inputs, mask_image},
        };

        let Ok(mut gpu) = Headless::new() else { return };
        const SIZE: u32 = 128;
        let mut mesh = primitives::plane(1.0, 1);
        for uv in &mut mesh.uvs {
            *uv = *uv * 0.8 + texturecraft_geom::glam::Vec2::splat(0.1);
        }
        let mesh = Arc::new(mesh);
        let gbuf = Arc::new(UvGBuffer::new(&mesh, 0, SIZE, SIZE).unwrap());
        let mut project = Project::new("Generator ramp", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, SIZE));
        let owner = project.alloc_id();
        let mut layer = Layer::new(owner, "Surface", LayerKind::Fill(Fill::default()), &[Channel::BaseColor]);
        let mut generator = crate::gpu_composite::oracle::earlier_generator(GeneratorKind::Dirt);
        generator.noise_amount = 0.0;
        generator.invert = true;
        generator.offset = 0.07;
        generator.global.blur = 0.85;
        generator.global.balance = 0.58;
        generator.global.contrast = 0.23;
        generator.resolution.factor = -3;
        generator.inputs.insert(BakedMap::AmbientOcclusion, Source::image("AO override"));
        let pixels = PixelStore::default();
        let baked = BakedMaps::default();
        let images = ImageStore::from([("AO override".into(), Arc::new(ImageRes::new(2, 2, vec![[0.15; 4], [0.7; 4], [0.85; 4], [0.3; 4]], false)))]);
        let mut mask = Mask::new(MaskBackground::Black);
        mask.effects.push(Effect::new(
            project.alloc_id(),
            EffectKind::Fill { source: Source::Uniform([0.58; 3]), projection: Projection::default(), sampling: Sampling::SAVED_BEFORE },
        ));
        let mut effect = Effect::new(project.alloc_id(), EffectKind::Generator(generator));
        effect.blend = BlendMode::LinearDodge;
        effect.opacity = 0.83;
        mask.effects.push(effect);
        let mut subtract = Effect::new(
            project.alloc_id(),
            EffectKind::Fill { source: Source::Uniform([0.22; 3]), projection: Projection::default(), sampling: Sampling::SAVED_BEFORE },
        );
        subtract.blend = BlendMode::Subtract;
        mask.effects.push(subtract);
        mask.effects.push(Effect::new(project.alloc_id(), EffectKind::Filter(Filter::Blur { radius: 32.0, wrap: false })));
        layer.mask = Some(mask);
        project.insert_layer(0, layer, None, false).unwrap();
        let inputs = Inputs {
            project: &project,
            ts: 0,
            mesh: &mesh,
            gbuf: &gbuf,
            pixels: &pixels,
            baked: &baked,
            block_scales: project.texture_sets[0].block_scales(),
            preview: None,
            images: &images,
            bounds: mesh.bounds(),
        };
        let expected = mask_image(&inputs, owner, SIZE).unwrap();
        let mut program = CompositeProgram::try_compile_mask_preview(&project, &pixels, 0, owner, None, None).unwrap();
        program.set_surface_inputs(&mesh, &gbuf, None).unwrap();
        program.set_tile_images(&images);
        assert_eq!(program.filters.stages[0].cell, 8);
        gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[((SIZE, SIZE), 0)], 1);
        gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &program).unwrap();
        let texture = gpu.renderer.aux_texture(0).unwrap();
        let (_, _, actual) = Readback::blocking(&gpu.device, &gpu.queue, texture).unwrap();
        for (index, (&expected, pixel)) in expected.iter().zip(actual.as_chunks::<4>().0).enumerate() {
            assert!(pixel[0].abs_diff(expected) <= 2, "generator mask texel {index}: {} instead of {expected}", pixel[0]);
        }
    }

    #[test]
    fn content_material_and_sparse_sublayers_match_cpu_before_and_during_a_stroke() {
        use texturecraft_compose::{Composite, ImageRes, Inputs, PaintTarget, StrokePreview, composite_tiles, tile_bytes};
        use texturecraft_core::Decal;
        use texturecraft_texel::to_u16_signed;

        let Ok(mut gpu) = Headless::new() else { return };
        const SIZE: u32 = TILE;
        let size = (SIZE, SIZE);
        let channels = [Channel::BaseColor, Channel::Height];
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let gbuf = Arc::new(UvGBuffer::new(&mesh, 0, SIZE, SIZE).unwrap());
        let mut project = Project::new("Content effects", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, SIZE));
        let owner = project.alloc_id();
        let mut layer = Layer::new(owner, "Empty paint layer with content", LayerKind::Paint, &channels);
        layer.channels.get_mut(&Channel::BaseColor).unwrap().mode = BlendMode::Replace;
        let material = Fill {
            sources: BTreeMap::from([(Channel::BaseColor, Source::image("Decal")), (Channel::Height, Source::Uniform([-0.29; 3]))]),
            projection: Projection::decal(Decal {
                center: [-0.14, 0.0, 0.13],
                normal: [0.0, 1.0, 0.0],
                up: [0.0, 0.0, 1.0],
                size: [0.55, 0.63],
                rotation: 13.0,
                offset: [0.01, 0.0],
                depth: 0.08,
                symmetry: None,
                flip: [false, true],
            }),
            sampling: Sampling::SAVED_BEFORE,
            ..Fill::default()
        };
        let mut material = Effect::new(project.alloc_id(), EffectKind::Material(material));
        material.opacity = 0.73;
        let mut paint = Effect::new(project.alloc_id(), EffectKind::Paint);
        paint.opacity = 0.78;
        paint.blend = BlendMode::Screen;
        let paint_id = paint.id;
        let blur = Effect::new(project.alloc_id(), EffectKind::Filter(Filter::Blur { radius: 96.0, wrap: false }));
        let mut path = Effect::new(project.alloc_id(), EffectKind::Path(Vec::new()));
        path.opacity = 0.48;
        path.blend = BlendMode::Subtract;
        let path_id = path.id;
        layer.content_effects = vec![material, paint, blur, path];
        project.insert_layer(0, layer, None, false).unwrap();

        let mut pixels = PixelStore::default();
        let color = pixels.layer_mut(paint_id, Channel::BaseColor, size);
        for y in 13..42 {
            for x in 24..47 {
                color.set(x, y, &[to_u16(0.24), to_u16(0.08), to_u16(0.11), to_u16(0.45)]);
            }
        }
        let height = pixels.layer_mut(path_id, Channel::Height, size);
        for y in 24..49 {
            for x in 8..37 {
                height.set(x, y, &[to_u16_signed(0.3), to_u16(0.63)]);
            }
        }
        let images = ImageStore::from([(
            "Decal".into(),
            Arc::new(ImageRes::new(2, 2, vec![[0.18, 0.26, 0.63, 0.14], [0.36, 0.8, 0.16, 0.82], [0.72; 4], [0.39; 4]], true)),
        )]);
        let alpha = input_texture(&gpu.device, "test content stroke", size, 1, wgpu::TextureFormat::R16Uint);
        let mut preview = StrokePreview {
            target: PaintTarget::Layer(paint_id),
            alpha: TileImage::new(SIZE, SIZE, 1),
            opacity: 0.8,
            erase: false,
            values: BTreeMap::from([(Channel::BaseColor, [0.11, 0.46, 0.22]), (Channel::Height, [0.42; 3])]),
            mask_gray: texturecraft_compose::MaskGray::Value(1.0),
            stencil: None,
            carried: BTreeMap::new(),
            carried_alpha: BTreeMap::new(),
            carried_mask: None,
        };
        let mut dense_alpha = vec![0; (SIZE * SIZE) as usize];
        for y in 29..53 {
            for x in 36..59 {
                let value = to_u16(0.62);
                preview.alpha.set(x, y, &[value]);
                dense_alpha[(y * SIZE + x) as usize] = value;
            }
        }
        write_input(&gpu.queue, &alpha, size, (0, 0), &dense_alpha);
        gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[(size, 0)], 1);
        let baked = BakedMaps::default();
        for live in [false, true] {
            let inputs = Inputs {
                project: &project,
                ts: 0,
                mesh: &mesh,
                gbuf: &gbuf,
                pixels: &pixels,
                baked: &baked,
                block_scales: project.texture_sets[0].block_scales(),
                preview: live.then_some(&preview),
                images: &images,
                bounds: mesh.bounds(),
            };
            let mut cpu = Composite::new(&channels, SIZE);
            composite_tiles(&inputs, &mut cpu, &[(0, 0)]);
            let live_brush = live.then(|| LiveBrush {
                target: LiveBrushTarget::Layer { layer: paint_id, values: preview.values.clone() },
                opacity: preview.opacity,
                erase: false,
                alpha: alpha.create_view(&Default::default()),
                stencil: None,
                carried: Default::default(),
            });
            let mut program = CompositeProgram::try_compile_with_brush(&project, &pixels, 0, None, live_brush).unwrap();
            assert_eq!(program.filters.stages.len(), channels.len());
            program.set_surface_inputs(&mesh, &gbuf, None).unwrap();
            program.set_tile_images(&images);
            gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &program).unwrap();
            for kind in [DisplayKind::BaseColor, DisplayKind::Height] {
                let expected = tile_bytes(&cpu, &baked, texturecraft_core::AoMixing::Multiply, kind, 0, 0);
                let texture = gpu.renderer.display_textures()[0][kind as usize];
                let (_, _, actual) = Readback::blocking_level(&gpu.device, &gpu.queue, texture, 0).unwrap();
                assert_eq!(actual.len(), expected.len());
                if kind == DisplayKind::Height {
                    for (actual, expected) in actual.as_chunks::<2>().0.iter().zip(expected.as_chunks::<2>().0) {
                        let actual = half::f16::from_le_bytes(*actual).to_f32();
                        let expected = half::f16::from_le_bytes(*expected).to_f32();
                        assert!((actual - expected).abs() <= 0.003, "stroke={live}: GPU height {actual}, CPU {expected}");
                    }
                } else {
                    assert!(actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 2), "stroke={live}: GPU color differs from CPU");
                }
            }
        }
    }

    #[test]
    fn neighbourhood_filter_chains_match_cpu_on_paint_and_masks() {
        use texturecraft_compose::eval::{Composite, Inputs, composite_tiles, mask_image};
        use texturecraft_compose::tile_bytes;

        let Ok(mut gpu) = Headless::new() else { return };
        const SIZE: u32 = 128;
        let size = (SIZE, SIZE);
        let tiles = [(0, 0), (1, 0), (0, 1), (1, 1)];
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let gbuf = Arc::new(UvGBuffer::new(&mesh, 0, SIZE, SIZE).unwrap());
        let baked = BakedMaps::default();
        let images = ImageStore::default();
        let channels = [Channel::BaseColor];
        gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[(size, 0)], 1);

        let filters = [
            Filter::Blur { radius: 64.0, wrap: false },
            Filter::Sharpen { amount: 0.85 },
            Filter::HighPass { radius: 64.0, space: HighpassSpace::Working, alpha: false },
            Filter::Bevel { width: 128.0, wrap: false },
            Filter::Glow { radius: 64.0, amount: 0.65 },
            Filter::DirectionalBlur { radius: 64.0, angle: 34.0 },
            Filter::Warp { intensity: 64.0, scale: 6.0, seed: 11, divider: 1 },
            Filter::Warp { intensity: 640.0, scale: 6.0, seed: 11, divider: 10 },
            Filter::DirectionalWarp { intensity: 64.0, angle: 40.0, scale: 6.0, seed: 11, divider: 1 },
            Filter::EdgeDetect { width: 52.0 },
            Filter::SlopeBlur { radius: 64.0, scale: 6.0, seed: 11, divider: 1 },
            Filter::Mosaic { size: 64.0, alpha: true },
        ];

        // A filter set to Disable leaves content alone; a mask filter applies whatever its blend
        let cases = filters.into_iter().map(|filter| (filter, BlendMode::Normal, BlendMode::Normal)).chain([
            (Filter::Blur { radius: 64.0, wrap: false }, BlendMode::Replace, BlendMode::Normal),
            (Filter::Blur { radius: 64.0, wrap: false }, BlendMode::Normal, BlendMode::Disable),
        ]);
        for (filter, blend, effect_blend) in cases {
            let mut project = Project::new("Neighbourhood filters", "builtin:plane");
            project.texture_sets.push(TextureSet::new("Plane", 0, SIZE));
            let owner = project.alloc_id();
            let mut layer = Layer::new(owner, "Paint", LayerKind::Paint, &channels);
            layer.channels.get_mut(&Channel::BaseColor).unwrap().mode = blend;
            let mut mask = Mask::new(MaskBackground::Black);
            let mask_paint = project.alloc_id();
            mask.effects.push(Effect::new(mask_paint, EffectKind::Paint));
            for stack in [&mut layer.content_effects, &mut mask.effects] {
                let mut effect = Effect::new(project.alloc_id(), EffectKind::Filter(filter.clone()));
                effect.opacity = 0.8;
                effect.blend = effect_blend;
                stack.push(effect);
                stack.push(Effect::new(project.alloc_id(), EffectKind::Filter(Filter::Clamp { min: 0.18, max: 0.86 })));
                stack.push(Effect::new(project.alloc_id(), EffectKind::Filter(Filter::Blur { radius: 24.0, wrap: false })));
            }
            layer.mask = Some(mask);
            project.insert_layer(0, layer, None, false).unwrap();
            let mut pixels = PixelStore::default();
            let mut mask_image_pixels = TileImage::new(SIZE, SIZE, 2);
            let layer_paint = pixels.layer_mut(owner, Channel::BaseColor, size);
            for y in 22..103 {
                for x in 23..98 {
                    let gain = if x >= 63 { 1.0 } else { 0.65 };
                    layer_paint.set(x, y, &[to_u16(0.7 * gain), to_u16(0.2 * gain), to_u16(0.3 * gain), to_u16(gain)]);
                    mask_image_pixels.set(x, y, &[to_u16(if y <= 64 { 0.8 } else { 0.4 }), u16::MAX]);
                }
            }
            pixels.masks.insert(mask_paint, mask_image_pixels);

            let inputs = Inputs {
                project: &project,
                ts: 0,
                mesh: &mesh,
                gbuf: &gbuf,
                pixels: &pixels,
                baked: &baked,
                block_scales: project.texture_sets[0].block_scales(),
                preview: None,
                images: &images,
                bounds: mesh.bounds(),
            };
            let mut oracle = Composite::new(&channels, SIZE);
            composite_tiles(&inputs, &mut oracle, &tiles);
            let mut program = CompositeProgram::try_compile_region(&project, &pixels, 0, None).unwrap();
            program.set_surface_inputs(&mesh, &gbuf, None).unwrap();

            // A disabled content filter is no stage
            assert_eq!(program.filters.stages.len(), if effect_blend == BlendMode::Disable { 3 } else { 4 });
            gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &program).unwrap();
            let texture = gpu.renderer.display_textures()[0][DisplayKind::BaseColor as usize];
            let (_, _, full) = Readback::blocking(&gpu.device, &gpu.queue, texture).unwrap();
            for (tx, ty) in tiles {
                let expected = tile_bytes(&oracle, &baked, texturecraft_core::AoMixing::Multiply, DisplayKind::BaseColor, tx, ty);
                for (y, row) in expected.as_chunks::<{ (TILE * 4) as usize }>().0.iter().enumerate() {
                    let start = ((ty * TILE + y as u32) * SIZE * 4 + tx * TILE * 4) as usize;
                    let actual = &full[start..start + row.len()];
                    for (x, (gpu, cpu)) in actual.as_chunks::<4>().0.iter().zip(row.as_chunks::<4>().0).enumerate() {
                        let largest = gpu.iter().zip(cpu).map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0);
                        assert!(largest <= 2, "{filter:?} material ({}, {}): GPU {gpu:?}, CPU {cpu:?}", tx * TILE + x as u32, ty * TILE + y as u32);
                    }
                }
            }
            program.region = Some(CompositeRegion { min: [61, 57], max: [75, 73] });
            gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &program).unwrap();
            let texture = gpu.renderer.display_textures()[0][DisplayKind::BaseColor as usize];
            let (_, _, partial) = Readback::blocking(&gpu.device, &gpu.queue, texture).unwrap();
            assert!(partial.iter().zip(&full).all(|(a, b)| a.abs_diff(*b) <= 1), "{filter:?} partial update changed the result");

            let expected = mask_image(&inputs, owner, SIZE).unwrap();
            let mut mask = CompositeProgram::try_compile_mask_preview(&project, &pixels, 0, owner, None, None).unwrap();
            mask.set_surface_inputs(&mesh, &gbuf, None).unwrap();
            gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &mask).unwrap();
            let texture = gpu.renderer.aux_texture(0).unwrap();
            let (_, _, actual) = Readback::blocking(&gpu.device, &gpu.queue, texture).unwrap();
            for (index, (&expected, pixel)) in expected.iter().zip(actual.as_chunks::<4>().0).enumerate() {
                assert!(pixel[0].abs_diff(expected) <= 2, "{filter:?} mask texel {index}: {} instead of {expected}", pixel[0]);
            }
        }
    }

    /// A generator on the earlier model (with Micro Details too, a micro height read from an anchor
    /// point among them, beside the bake's own detail sizes), new wear, section and light generators
    /// (also with a section blur before a global blur) and the kinds P3a and P3b port compose on
    /// the GPU
    #[test]
    fn generators_beyond_the_earlier_model_compose_on_the_cpu() {
        use texturecraft_core::{MicroDetails, SectionParameters};

        let (mut inputs, mut patterns) = (ProceduralInputs::new(64), TilePatterns::default());
        let mut gpu = |generator: &Generator| generator_operation(generator, &mut inputs, &mut patterns).is_some();
        assert!(gpu(&oracle::earlier_generator(GeneratorKind::Dirt)));
        for kind in [GeneratorKind::Curvature, GeneratorKind::AmbientOcclusion, GeneratorKind::Position, GeneratorKind::Direction] {
            assert!(gpu(&Generator::new(kind)), "{kind:?}: the section and light controls");
        }
        for kind in [GeneratorKind::EdgeWear, GeneratorKind::Dirt, GeneratorKind::FiberGlassEdgeWear] {
            assert!(gpu(&Generator::new(kind)), "{kind:?}: the wear controls with their grunge");
        }
        let section = SectionParameters { blur: 16.0, ..SectionParameters::defaults(GeneratorKind::AmbientOcclusion).unwrap() };
        let mut twice_blurred = Generator { section: Some(section), ..Generator::new(GeneratorKind::AmbientOcclusion) };
        twice_blurred.global.blur = 0.5;
        assert!(gpu(&twice_blurred), "a section blur before a global blur");
        for kind in [
            GeneratorKind::ThreeDDistance,
            GeneratorKind::ThreeDLinearGradient,
            GeneratorKind::GrayscaleConversion,
            GeneratorKind::WorldSpaceNormals,
            GeneratorKind::UvBorderDistance,
            GeneratorKind::DrippingRust,
            GeneratorKind::UvRandomColor,
            GeneratorKind::UvChecker,
        ] {
            assert!(gpu(&Generator::new(kind)), "{kind:?} (P3a, P3b)");
        }
        let micro = MicroDetails { enabled: true, ..MicroDetails::defaults(GeneratorKind::Curvature).unwrap() };
        let curvature = Generator { micro: Some(Box::new(micro.clone())), ..oracle::earlier_generator(GeneratorKind::Curvature) };
        assert!(gpu(&curvature), "Micro Details");
        let anchored = MicroDetails { height_source: Some(Source::Anchor { anchor: LayerId(7), channel: Channel::Height, ramp: Vec::new() }), ..micro };
        assert!(gpu(&Generator { micro: Some(Box::new(anchored)), ..curvature.clone() }), "a micro height from an anchor point");
        assert!(gpu(&oracle::earlier_generator(GeneratorKind::Curvature)), "the bake's own detail sizes after micro curvature's");
    }

    /// A costly fill splits into narrower bands and more submissions at any update size; only a
    /// single texel beyond a band's budget is refused.
    #[test]
    fn costly_fills_split_into_bands_instead_of_leaving_the_gpu() {
        use texturecraft_core::{TileGenerator, TileSizeMode};

        let mut patterns = TilePatterns::default();
        let normal = TileGenerator { amount: [64, 64], ..TileGenerator::default() };
        let overlapping = TileGenerator { size_mode: TileSizeMode::Absolute, size_absolute: [1.0; 2], ..normal.clone() };
        let normal = patterns.register(normal, 0);
        let overlapping_index = patterns.register(overlapping.clone(), 0);
        let regular_work = patterns.work_per_sample(normal).unwrap();
        let overlapping_work = patterns.work_per_sample(overlapping_index).unwrap();

        assert_eq!(check_texel_work(regular_work), Ok(()));
        assert_eq!(composite_band_size(8192, regular_work), (8192, ROWS));
        assert_eq!(check_texel_work(overlapping_work * 12), Ok(()), "an update of any size splits");
        assert!(check_texel_work(MAX_TILE_WORK_PER_BAND + 1).is_err());
        let (width, rows) = composite_band_size(256, overlapping_work);
        assert!(rows < ROWS);
        assert!(u64::from(width) * u64::from(rows) * overlapping_work <= MAX_TILE_WORK_PER_BAND);

        let mut project = Project::new("Tile Generator budget", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, 8192));
        let pattern = Procedural {
            resolution: OutputResolution { factor: -1, ..Default::default() },
            tile: Some(Box::new(overlapping)),
            seed: 0,
            ..Procedural::new(ProceduralKind::TileGenerator)
        };
        let source = Source::Procedural { pattern, low: [0.0; 3], high: [1.0; 3], ramp: Vec::new() };
        let fill = Fill {
            sources: BTreeMap::from([(Channel::BaseColor, source)]),
            projection: Projection::Triplanar { scale: 1.0, sharpness: 6.0, offset: [0.0; 3], uv: Default::default(), projector: Default::default() },
            ..Default::default()
        };
        let layer = Layer::new(project.alloc_id(), "Overlapping tiles", LayerKind::Fill(fill), &[Channel::BaseColor]);
        project.insert_layer(0, layer, None, false).unwrap();
        let program = CompositeProgram::compile(&project, &PixelStore::default(), 0).unwrap();
        assert_eq!(program.tile_work_per_pixel().unwrap(), overlapping_work * 12, "the three planes each need four samples");
    }

    /// A 2K fill at 2304 placements per texel exceeds the old whole-update cap and must still
    /// composite in bands across multiple submissions.
    #[test]
    fn a_fill_over_the_old_update_cap_composites_on_the_gpu() {
        use texturecraft_core::{TileGenerator, TileSizeMode};

        let Ok(mut gpu) = Headless::new() else { return };

        // This workload requires hardware even when software rendering is explicitly requested.
        if gpu.device.adapter_info().device_type == wgpu::DeviceType::Cpu {
            return;
        }

        const SIZE: u32 = 2048;
        let overlapping = TileGenerator { amount: [12, 8], size_mode: TileSizeMode::Absolute, size_absolute: [1.0; 2], ..TileGenerator::default() };
        let mut project = Project::new("Costly fill", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, SIZE));
        let pattern = Procedural { tile: Some(Box::new(overlapping)), seed: 0, ..Procedural::new(ProceduralKind::TileGenerator) };
        let source = Source::Procedural { pattern, low: [0.0; 3], high: [1.0; 3], ramp: Vec::new() };
        let fill = Fill {
            sources: BTreeMap::from([(Channel::BaseColor, source.clone()), (Channel::Roughness, source)]),
            projection: Projection::Triplanar { scale: 1.0, sharpness: 6.0, offset: [0.0; 3], uv: Default::default(), projector: Default::default() },
            ..Default::default()
        };
        let layer = Layer::new(project.alloc_id(), "Overlapping tiles", LayerKind::Fill(fill), &[Channel::BaseColor, Channel::Roughness]);
        project.insert_layer(0, layer, None, false).unwrap();
        let mut program = CompositeProgram::compile(&project, &PixelStore::default(), 0).unwrap();
        let work = program.tile_work_per_pixel().unwrap();
        assert!(u64::from(SIZE) * u64::from(SIZE) * work > 8 << 30, "{work} per texel");
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let gbuf = Arc::new(UvGBuffer::new(&mesh, 0, SIZE, SIZE).unwrap());
        program.set_surface_inputs(&mesh, &gbuf, None).unwrap();
        program.set_tile_images(&ImageStore::default());
        gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[((SIZE, SIZE), 0)], 1);
        gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &program).unwrap();
        gpu.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None }).unwrap();
    }

    // Per-package fallback tests complement the rendering assertions in gpu_composite_packages

    #[test]
    fn point_filters_match_cpu_for_material_channels_and_mask_preview() {
        use texturecraft_compose::display::tile_bytes;
        use texturecraft_compose::eval::{Composite, Inputs, composite_tiles, mask_image};

        let Ok(mut gpu) = Headless::new() else { return };
        const SIZE: u32 = TILE;
        let mut mesh = primitives::plane(1.0, 1);
        for (normal, position) in mesh.normals.iter_mut().zip(&mesh.positions) {
            if position.x > 0.0 {
                *normal = Vec3::Z;
            }
        }
        let mesh = Arc::new(mesh);
        let gbuf = Arc::new(UvGBuffer::new(&mesh, 0, SIZE, SIZE).unwrap());
        let baked = BakedMaps { resolution: 2, maps: BTreeMap::from([(BakedMap::AmbientOcclusion, Arc::new(vec![0.25, 0.7, 0.9, 0.45]))]) };
        let images = ImageStore::default();
        let pixels = PixelStore::default();
        let channels = [Channel::BaseColor, Channel::Roughness, Channel::Height, Channel::Normal];
        let sources = BTreeMap::from([
            (Channel::BaseColor, Source::Uniform([0.47, 0.3, 0.58])),
            (Channel::Roughness, Source::Uniform([0.41; 3])),
            (Channel::Height, Source::Uniform([-0.34; 3])),
            (Channel::Normal, Source::Uniform([0.37, 0.68, 0.89])),
        ]);
        let filters = [
            Filter::ColorBalance { shadows: [0.27, 0.06, -0.13], midtones: [-0.11, 0.23, 0.09], highlights: [0.08, 0.21, -0.08] },
            Filter::even_gradient(vec![[0.04, 0.13, 0.7], [0.85, 0.56, 0.22], [0.76, 0.11, 0.34]]),
            Filter::even_gradient(Vec::new()),
            Filter::ReplaceColor { from: [0.2, 0.43, 0.72], to: [0.62, 0.35, 0.33], tolerance: 0.09, softness: 0.28 },
            Filter::BakedLighting { azimuth: 30.0, elevation: 60.0, light: 0.6, ambient: 0.35, occlusion: 0.72, stylized: None },
            Filter::Threshold { level: 0.4, mode: ThresholdMode::GreaterOrEqual },
            // Each mode at the roughness and the mask's exact values, where the modes part
            Filter::Threshold { level: 0.41, mode: ThresholdMode::GreaterOrEqual },
            Filter::Threshold { level: 0.41, mode: ThresholdMode::Greater },
            Filter::Threshold { level: 0.41, mode: ThresholdMode::Lower },
            Filter::Threshold { level: 0.41, mode: ThresholdMode::LowerOrEqual },
            Filter::Threshold { level: 0.36, mode: ThresholdMode::GreaterOrEqual },
            Filter::Threshold { level: 0.36, mode: ThresholdMode::Greater },
            Filter::Threshold { level: 0.36, mode: ThresholdMode::Lower },
            Filter::Threshold { level: 0.36, mode: ThresholdMode::LowerOrEqual },
            Filter::Posterize { levels: 4.0, alpha: false },
            Filter::Hsl { hue: 0.2, saturation: 0.3, lightness: -0.1, perceptive: false },
            Filter::HistogramScan { position: 0.45, contrast: 0.6, invert_position: false },
            Filter::InvertOff,
            Filter::Empty,
        ];

        // Levels from older saves clamp; new ones keep values outside the input range on the line through it
        let levels = |clamp| Levels { in_low: 0.38, in_high: 0.52, gamma: 1.6, out_low: 0.1, out_high: 0.85, clamp, ..Levels::default() };
        let kinds = filters.into_iter().map(EffectKind::Filter).chain([EffectKind::Levels(levels(true)), EffectKind::Levels(levels(false))]);
        gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[((SIZE, SIZE), 0)], 1);

        // Each once more set to Disable: content filters then change nothing, mask filters apply anyway
        for (filter, disabled) in kinds.flat_map(|kind| [(kind.clone(), false), (kind, true)]) {
            let mut project = Project::new("Point filters", "builtin:plane");
            project.texture_sets.push(TextureSet::new("Plane", 0, SIZE));
            let owner = project.alloc_id();
            let fill = Fill { sources: sources.clone(), ..Default::default() };
            let mut layer = Layer::new(owner, "Surface", LayerKind::Fill(fill), &channels);
            let mut effect = Effect::new(project.alloc_id(), filter.clone());
            effect.opacity = 0.77;
            if disabled {
                effect.blend = BlendMode::Disable;
            }
            layer.content_effects.push(effect);
            let mut mask = Mask::new(MaskBackground::Black);
            mask.effects.push(Effect::new(
                project.alloc_id(),
                EffectKind::Fill { source: Source::Uniform([0.36; 3]), projection: Projection::default(), sampling: Sampling::SAVED_BEFORE },
            ));
            let mut effect = Effect::new(project.alloc_id(), filter.clone());
            effect.opacity = 0.63;
            effect.blend = if disabled { BlendMode::Disable } else { BlendMode::Multiply };
            mask.effects.push(effect);
            layer.mask = Some(mask);
            project.insert_layer(0, layer, None, false).unwrap();

            let inputs = Inputs {
                project: &project,
                ts: 0,
                mesh: &mesh,
                gbuf: &gbuf,
                pixels: &pixels,
                baked: &baked,
                block_scales: project.texture_sets[0].block_scales(),
                preview: None,
                images: &images,
                bounds: mesh.bounds(),
            };
            let mut oracle = Composite::new(&channels, SIZE);
            composite_tiles(&inputs, &mut oracle, &[(0, 0)]);
            let mut material = CompositeProgram::try_compile_region(&project, &pixels, 0, None).unwrap();
            material.set_surface_inputs(&mesh, &gbuf, Some(&baked)).unwrap();
            gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &material).unwrap();
            for kind in [DisplayKind::BaseColor, DisplayKind::Orm, DisplayKind::Height, DisplayKind::Normal] {
                let expected = tile_bytes(&oracle, &baked, texturecraft_core::AoMixing::Multiply, kind, 0, 0);
                let texture = gpu.renderer.display_textures()[0][kind as usize];
                let (_, _, actual) = Readback::blocking_level(&gpu.device, &gpu.queue, texture, 0).unwrap();
                assert_eq!(actual.len(), expected.len());
                if kind.bytes_per_texel() == 8 {
                    for (actual, expected) in actual.as_chunks::<2>().0.iter().zip(expected.as_chunks::<2>().0) {
                        let actual = half::f16::from_le_bytes(*actual).to_f32();
                        let expected = half::f16::from_le_bytes(*expected).to_f32();
                        assert!((actual - expected).abs() <= 0.001, "{filter:?} disabled {disabled} {kind:?}: GPU {actual} vs CPU {expected}");
                    }
                } else {
                    assert!(actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 1), "{filter:?} disabled {disabled} {kind:?}");
                }
            }

            let expected = mask_image(&inputs, owner, SIZE).unwrap();
            let mut mask = CompositeProgram::try_compile_mask_preview(&project, &pixels, 0, owner, None, None).unwrap();
            mask.set_surface_inputs(&mesh, &gbuf, Some(&baked)).unwrap();
            gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &mask).unwrap();
            let texture = gpu.renderer.aux_texture(0).unwrap();
            let (_, _, rgba) = Readback::blocking(&gpu.device, &gpu.queue, texture).unwrap();
            assert_eq!(rgba.len(), expected.len() * 4);
            for (&expected, &[r, g, b, a]) in expected.iter().zip(rgba.as_chunks::<4>().0) {
                assert!(r.abs_diff(expected) <= 1 && r == g && r == b && a == 255, "{filter:?} disabled {disabled} mask: GPU {r} vs CPU {expected}");
            }
        }
    }

    #[test]
    fn color_selection_matches_raw_rgb_in_material_and_mask_views() {
        use texturecraft_compose::eval::{Composite, Inputs, composite_tiles, mask_image};
        use texturecraft_compose::tile_bytes;

        let Ok(mut gpu) = Headless::new() else { return };
        const SIZE: u32 = TILE;
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let gbuf = Arc::new(UvGBuffer::new(&mesh, 0, SIZE, SIZE).unwrap());
        let mut project = Project::new("ID color selection", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, SIZE));
        let owner = project.alloc_id();
        let color = Channel::BaseColor;
        let fill = Fill { sources: BTreeMap::from([(color, Source::Uniform([0.89, 0.19, 0.04]))]), ..Default::default() };
        let mut layer = Layer::new(owner, "Surface", LayerKind::Fill(fill), &[color]);
        let mut mask = Mask::new(MaskBackground::Black);
        mask.effects.push(Effect::new(
            project.alloc_id(),
            EffectKind::Fill { source: Source::Uniform([0.75; 3]), projection: Projection::default(), sampling: Sampling::SAVED_BEFORE },
        ));
        let raw = [0.40101, 0.69217, 0.05289];
        let within = [0.375; 3];
        let exact = [0.21875, 0.78125, 0.09375];
        let effect_kind = |tolerance| EffectKind::ColorSelection(ColorSelection::new(vec![raw, within, exact], tolerance));
        let mut select = Effect::new(project.alloc_id(), effect_kind(1.0 / 64.0));
        select.blend = BlendMode::Multiply;
        select.opacity = 0.75;
        mask.effects.push(select);
        layer.mask = Some(mask);
        project.insert_layer(0, layer, None, false).unwrap();

        let colors = [raw, [0.390625; 3], [0.390626, 0.375, 0.375], exact, [0.1, 0.9, 0.2], raw, [0.8, 0.1, 0.9], [0.359375; 3], [0.0; 3]];
        let make_bake =
            |colors: [[f32; 3]; 9]| BakedMaps { resolution: 3, maps: BTreeMap::from([(BakedMap::Id, Arc::new(colors.into_iter().flatten().collect()))]) };
        let bake = make_bake(colors);
        let mut changed = colors;
        changed[0] = [0.0; 3];
        let changed = make_bake(changed);
        let empty = BakedMaps::default();
        let pixels = PixelStore::default();
        let images = ImageStore::default();
        gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[((SIZE, SIZE), 0)], 1);
        for (baked, tolerance) in [(&bake, 1.0 / 64.0), (&bake, 0.0), (&changed, 0.0), (&empty, 0.0)] {
            project.layer_mut(owner).unwrap().mask.as_mut().unwrap().effects[1].kind = effect_kind(tolerance);
            let inputs = Inputs {
                project: &project,
                ts: 0,
                mesh: &mesh,
                gbuf: &gbuf,
                pixels: &pixels,
                baked,
                block_scales: project.texture_sets[0].block_scales(),
                preview: None,
                images: &images,
                bounds: mesh.bounds(),
            };
            let mut oracle = Composite::new(&[color], SIZE);
            composite_tiles(&inputs, &mut oracle, &[(0, 0)]);
            let expected = tile_bytes(&oracle, baked, texturecraft_core::AoMixing::Multiply, DisplayKind::BaseColor, 0, 0);
            let mut program = CompositeProgram::try_compile_region(&project, &pixels, 0, None).unwrap();
            program.set_surface_inputs(&mesh, &gbuf, Some(baked)).unwrap();
            gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &program).unwrap();
            let (_, _, actual) = Readback::blocking(&gpu.device, &gpu.queue, gpu.renderer.display_textures()[0][0]).unwrap();
            assert_eq!(actual.len(), expected.len());
            assert!(actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 1));

            let expected = mask_image(&inputs, owner, SIZE).unwrap();
            let mut mask = CompositeProgram::try_compile_mask_preview(&project, &pixels, 0, owner, None, None).unwrap();
            mask.set_surface_inputs(&mesh, &gbuf, Some(baked)).unwrap();
            gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &mask).unwrap();
            let (_, _, actual) = Readback::blocking(&gpu.device, &gpu.queue, gpu.renderer.aux_texture(0).unwrap()).unwrap();
            assert_eq!(actual.len(), expected.len() * 4);
            for (expected, &[r, g, b, a]) in expected.into_iter().zip(actual.as_chunks::<4>().0) {
                assert!(r.abs_diff(expected) <= 1 && r == g && r == b && a == 255);
            }
            let gray = |x: u32, y: u32| actual[((y * SIZE + x) * 4) as usize];
            assert_eq!(gray(SIZE / 2, SIZE / 6) > gray(5 * SIZE / 6, SIZE / 6), tolerance > 0.0);
            assert_eq!(gray(SIZE / 6, SIZE / 6) > gray(5 * SIZE / 6, SIZE / 6), std::ptr::eq(baked, &bake));
        }
    }

    #[test]
    fn linked_paint_resamples_the_source_and_uses_the_instance_mask_override() {
        use texturecraft_compose::eval::{Composite, Inputs, all_tiles, composite_tiles, mask_image};
        use texturecraft_compose::tile_bytes;
        use texturecraft_texel::to_u16_signed;

        let Ok(mut gpu) = Headless::new() else { return };
        const SOURCE: u32 = 128;
        const SIZE: u32 = 256;
        let channels = [Channel::BaseColor, Channel::Height];
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let gbuf = Arc::new(UvGBuffer::new(&mesh, 0, SIZE, SIZE).unwrap());
        let mut project = Project::new("Linked paint", "builtin:plane");
        project.texture_sets.extend([TextureSet::new("Source", 0, SOURCE), TextureSet::new("Instance", 1, SIZE)]);
        let source = project.alloc_id();
        let source_mask = project.alloc_id();
        let owner = project.alloc_id();
        let override_mask = project.alloc_id();
        let mut layer = Layer::new(source, "Source layer", LayerKind::Paint, &channels);
        layer.visible = false;
        layer.geometry_mask = Some(Vec::new());
        let mut inherited = Mask::new(MaskBackground::Black);
        inherited.effects.push(Effect::new(source_mask, EffectKind::Paint));
        layer.mask = Some(inherited);
        project.insert_layer(0, layer, None, false).unwrap();
        let instance = Layer::new(owner, "Linked layer", LayerKind::Instance { source }, &[]);
        project.insert_layer(1, instance, None, false).unwrap();

        let mut pixels = PixelStore::default();
        for y in 55..74 {
            for x in 59..69 {
                pixels.layer_mut(source, Channel::BaseColor, (SOURCE, SOURCE)).set(x, y, &[38_000, 3_000, 2_000, 45_000]);
                pixels.layer_mut(source, Channel::Height, (SOURCE, SOURCE)).set(x, y, &[to_u16_signed(-0.36), 45_000]);
                if x < 64 {
                    pixels.mask_mut(source_mask, (SOURCE, SOURCE)).set(x, y, &[51_000, 62_000]);
                }
            }
        }
        for y in 114..144 {
            for x in 117..125 {
                pixels.mask_mut(override_mask, (SIZE, SIZE)).set(x, y, &[0, 65_535]);
            }
        }
        let mut own = Mask::new(MaskBackground::White);
        own.effects.push(Effect::new(override_mask, EffectKind::Paint));
        let mut disabled = own.clone();
        disabled.enabled = false;

        let baked = BakedMaps::default();
        let images = ImageStore::default();
        let tiles = all_tiles(SIZE, SIZE);
        gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[((SOURCE, SOURCE), 0), ((SIZE, SIZE), 1)], 2);
        for (case, mask) in [None, Some(own), Some(disabled)].into_iter().enumerate() {
            project.layer_mut(owner).unwrap().mask = mask;
            let inputs = Inputs {
                project: &project,
                ts: 1,
                mesh: &mesh,
                gbuf: &gbuf,
                pixels: &pixels,
                baked: &baked,
                block_scales: project.texture_sets[1].block_scales(),
                preview: None,
                images: &images,
                bounds: mesh.bounds(),
            };
            let mut oracle = Composite::new(&channels, SIZE);
            composite_tiles(&inputs, &mut oracle, &tiles);
            let mut program = CompositeProgram::try_compile_region(&project, &pixels, 1, None).unwrap();
            program.set_surface_inputs(&mesh, &gbuf, None).unwrap();
            gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 1, &program).unwrap();
            for kind in [DisplayKind::BaseColor, DisplayKind::Height] {
                let texture = gpu.renderer.display_textures()[1][kind as usize];
                let (_, _, actual) = Readback::blocking(&gpu.device, &gpu.queue, texture).unwrap();
                let bytes = kind.bytes_per_texel();
                for &(x, y) in &tiles {
                    let expected = tile_bytes(&oracle, &baked, texturecraft_core::AoMixing::Multiply, kind, x, y);
                    for (row, expected) in expected.chunks_exact(TILE as usize * bytes).enumerate() {
                        let offset = ((y * TILE + row as u32) * SIZE + x * TILE) as usize * bytes;
                        let actual = &actual[offset..offset + expected.len()];
                        if bytes == 8 {
                            for (actual, expected) in actual.as_chunks::<2>().0.iter().zip(expected.as_chunks::<2>().0) {
                                let actual = half::f16::from_le_bytes(*actual).to_f32();
                                let expected = half::f16::from_le_bytes(*expected).to_f32();
                                assert!((actual - expected).abs() < 0.001, "linked height case {case}: GPU {actual} vs CPU {expected}");
                            }
                        } else {
                            assert!(actual.iter().zip(expected).all(|(a, b)| a.abs_diff(*b) <= 1), "linked base color case {case} tile ({x}, {y}) row {row}");
                        }
                    }
                }
                if kind == DisplayKind::BaseColor {
                    let red = |x, y| actual[((y * SIZE + x) * 4) as usize];
                    assert_eq!(red(122, 128).cmp(&red(134, 128)), [std::cmp::Ordering::Greater, std::cmp::Ordering::Less, std::cmp::Ordering::Equal][case]);
                }
            }
            let mask = CompositeProgram::try_compile_mask_preview(&project, &pixels, 1, owner, None, None);
            if let Some(expected) = mask_image(&inputs, owner, SIZE) {
                let mut mask = mask.unwrap();
                mask.set_surface_inputs(&mesh, &gbuf, None).unwrap();
                gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 1, &mask).unwrap();
                let (_, _, actual) = Readback::blocking(&gpu.device, &gpu.queue, gpu.renderer.aux_texture(1).unwrap()).unwrap();
                assert_eq!(actual.len(), expected.len() * 4);
                for (expected, &[r, g, b, a]) in expected.into_iter().zip(actual.as_chunks::<4>().0) {
                    assert!(r.abs_diff(expected) <= 1 && r == g && r == b && a == 255, "linked mask case {case}");
                }
            } else {
                assert!(mask.is_err());
            }
        }
    }

    #[test]
    fn geometry_and_height_masks_with_compare_match_cpu() {
        use texturecraft_compose::display::tile_bytes;
        use texturecraft_compose::eval::{Composite, Inputs, composite_tiles, mask_image};
        use texturecraft_core::HeightMask;
        use texturecraft_geom::{SubMesh, glam::Vec2};

        let Ok(mut gpu) = Headless::new() else { return };
        const SIZE: u32 = TILE;
        let channels = [Channel::BaseColor, Channel::Height];
        let mut mesh = primitives::plane(1.0, 2);
        for uv in &mut mesh.uvs {
            *uv = *uv * 0.75 + Vec2::splat(0.125);
        }
        let original = mesh.submeshes[0].clone();
        mesh.submeshes = [("Shared part", 0, 3), ("Folder only", 3, 3), ("Layer only", 6, original.count - 6)]
            .into_iter()
            .map(|(name, start, count)| SubMesh { name: name.into(), start, count, ..original.clone() })
            .collect();
        let mesh = Arc::new(mesh);
        let gbuf = Arc::new(UvGBuffer::new(&mesh, 0, SIZE, SIZE).unwrap());
        let [shared, folder_only, layer_only, uncovered] = [0, 1, 2, NO_TRI].map(|id| gbuf.tri.iter().position(|&tri| tri == id).unwrap());

        let mut project = Project::new("Layer mask constraints", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, SIZE));
        let folder_id = project.alloc_id();
        let mut folder = Layer::new(folder_id, "Folder", LayerKind::folder(), &project.texture_sets[0].channel_list());
        for blend in folder.channels.values_mut() {
            blend.mode = BlendMode::Passthrough;
        }
        folder.geometry_mask = Some(vec!["Shared part".into(), "Folder only".into()]);
        project.insert_layer(0, folder, None, false).unwrap();

        let owner = project.alloc_id();
        let comparison = project.alloc_id();
        let fill = Fill {
            sources: BTreeMap::from([(Channel::BaseColor, Source::Uniform([0.8, 0.45, 0.1])), (Channel::Height, Source::Uniform([0.35; 3]))]),
            ..Default::default()
        };
        let mut layer = Layer::new(owner, "Surface", LayerKind::Fill(fill), &channels);
        layer.height_mask = HeightMask { enabled: true, contrast: 0.9, offset: 0.1 };
        layer.geometry_mask = Some(vec!["Shared part".into(), "Layer only".into()]);
        layer.content_effects.push(Effect::new(project.alloc_id(), EffectKind::Filter(Filter::Invert)));
        let mut mask = Mask::new(MaskBackground::Black);
        mask.effects.push(Effect::new(
            project.alloc_id(),
            EffectKind::Fill { source: Source::Uniform([0.375; 3]), projection: Projection::default(), sampling: Sampling::SAVED_BEFORE },
        ));
        let mut compare = Effect::new(
            comparison,
            EffectKind::Compare {
                op: CompareOp::LesserThan,
                value: 0.5,
                tolerance: 0.0,
                left: CompareSource::ThisMask,
                right: CompareSource::Constant,
                channel: Channel::Height,
                hardness: 1.0,
            },
        );
        compare.opacity = 0.5;
        compare.blend = BlendMode::Multiply;
        mask.effects.push(compare);
        layer.mask = Some(mask);
        project.insert_layer(0, layer, Some(folder_id), true).unwrap();

        let pixels = PixelStore::default();
        let baked = BakedMaps::default();
        let images = ImageStore::default();
        let cases = [
            (CompareOp::LesserThan, 0.5, 0.0, true, true),
            (CompareOp::LesserThan, 0.375, 0.0, false, true),
            (CompareOp::GreaterThan, 0.25, 0.0, true, true),
            (CompareOp::GreaterThan, 0.375, 0.0, false, true),
            (CompareOp::WithinTolerance, 0.25, 0.125, true, true),
            (CompareOp::WithinTolerance, 0.25, 0.0625, false, true),
            (CompareOp::WithinTolerance, 0.25, 0.125, true, false),
        ];
        gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[((SIZE, SIZE), 0)], 1);
        let mut red_with_height = 0;
        for (op, value, tolerance, passes, height_enabled) in cases {
            let layer = project.layer_mut(owner).unwrap();
            layer.channels.get_mut(&Channel::Height).unwrap().mode = if height_enabled { BlendMode::Normal } else { BlendMode::Disable };
            layer.mask.as_mut().unwrap().effects[1].kind = EffectKind::Compare {
                op,
                value,
                tolerance,
                left: CompareSource::ThisMask,
                right: CompareSource::Constant,
                channel: Channel::Height,
                hardness: 1.0,
            };
            let inputs = Inputs {
                project: &project,
                ts: 0,
                mesh: &mesh,
                gbuf: &gbuf,
                pixels: &pixels,
                baked: &baked,
                block_scales: project.texture_sets[0].block_scales(),
                preview: None,
                images: &images,
                bounds: mesh.bounds(),
            };
            let mut oracle = Composite::new(&channels, SIZE);
            composite_tiles(&inputs, &mut oracle, &[(0, 0)]);
            let expected = tile_bytes(&oracle, &baked, texturecraft_core::AoMixing::Multiply, DisplayKind::BaseColor, 0, 0);
            let mut program = CompositeProgram::try_compile_region(&project, &pixels, 0, None).unwrap();
            program.set_surface_inputs(&mesh, &gbuf, None).unwrap();
            gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &program).unwrap();
            let texture = gpu.renderer.display_textures()[0][DisplayKind::BaseColor as usize];
            let (_, _, actual) = Readback::blocking(&gpu.device, &gpu.queue, texture).unwrap();
            assert_eq!(actual.len(), expected.len());
            assert!(actual.iter().zip(&expected).all(|(a, b)| a.abs_diff(*b) <= 1), "material: {op:?} {value} ± {tolerance}, height {height_enabled}");
            let red = |index| actual[index * 4];
            assert_eq!(red(folder_only), red(uncovered));
            assert_eq!(red(layer_only), red(uncovered));
            assert!(red(shared) < red(uncovered));
            if passes && height_enabled {
                red_with_height = red(shared);
            }
            if !height_enabled {
                assert!(red(shared) < red_with_height, "signed height after Invert reduces the mask's effect on red");
            }

            let expected = mask_image(&inputs, owner, SIZE).unwrap();
            let mut mask = CompositeProgram::try_compile_mask_preview(&project, &pixels, 0, owner, None, None).unwrap();
            mask.set_surface_inputs(&mesh, &gbuf, None).unwrap();
            gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &mask).unwrap();
            let (_, _, actual) = Readback::blocking(&gpu.device, &gpu.queue, gpu.renderer.aux_texture(0).unwrap()).unwrap();
            assert_eq!(actual.len(), expected.len() * 4);
            for (&expected, &[r, g, b, a]) in expected.iter().zip(actual.as_chunks::<4>().0) {
                assert!(r.abs_diff(expected) <= 1 && r == g && r == b && a == 255, "mask: {op:?} {value} ± {tolerance}");
            }

            // The comparison multiplies: a pass keeps the fill's 0.375, a fail halves it at opacity 0.5
            assert_eq!(expected[shared], if passes { 96 } else { 48 });
            assert_eq!(expected[shared], expected[layer_only]);
            assert_eq!(expected[uncovered], 0);
        }
    }

    #[test]
    fn nested_group_masks_blend_children_over_the_incoming_material() {
        use texturecraft_compose::display::tile_bytes;
        use texturecraft_compose::eval::{Composite, Inputs, composite_tiles};
        use texturecraft_core::HeightMask;

        let Ok(mut gpu) = Headless::new() else { return };
        const SIZE: u32 = TILE;
        let channels = [Channel::BaseColor, Channel::Roughness, Channel::Normal, Channel::Height];
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let gbuf = Arc::new(UvGBuffer::new(&mesh, 0, SIZE, SIZE).unwrap());
        let mut project = Project::new("Nested material folders", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, SIZE));
        let below = project.alloc_id();
        let below_sources = BTreeMap::from([
            (Channel::BaseColor, Source::Uniform([0.28, 0.47, 0.63])),
            (Channel::Roughness, Source::Uniform([0.26; 3])),
            (Channel::Height, Source::Uniform([0.32; 3])),
        ]);
        let fill = |id, name, sources| Layer::new(id, name, LayerKind::Fill(Fill { sources, ..Fill::default() }), &channels);
        project.insert_layer(0, fill(below, "Under the folders", below_sources), None, false).unwrap();

        let outer = project.alloc_id();
        let inner = project.alloc_id();
        let group = |id, name| Layer::new(id, name, LayerKind::folder(), &channels);
        let mut folder = group(outer, "Masked folder");
        for blend in folder.channels.values_mut() {
            // Apply group opacity once to the completed inner stack
            blend.mode = BlendMode::Screen;
            blend.opacity = 0.68;
        }
        folder.channels.get_mut(&Channel::Roughness).unwrap().mode = BlendMode::Disable;
        folder.height_mask = HeightMask { enabled: true, contrast: 0.4, offset: 0.1 };
        folder.geometry_mask = Some(vec![mesh.submeshes[0].name.clone()]);
        let mut mask = Mask::new(MaskBackground::Black);
        let position = Generator { direction: [1.0, 0.0, 0.0], softness: 0.18, ..crate::gpu_composite::oracle::earlier_generator(GeneratorKind::Position) };
        mask.effects.push(Effect::new(project.alloc_id(), EffectKind::Generator(position)));
        mask.effects.push(Effect::new(project.alloc_id(), EffectKind::Filter(Filter::Blur { radius: 32.0, wrap: false })));
        folder.mask = Some(mask);
        project.insert_layer(0, folder, None, false).unwrap();

        let mut folder = group(inner, "Translucent inner folder");
        for blend in folder.channels.values_mut() {
            blend.mode = BlendMode::Passthrough;
            blend.opacity = 0.54;
        }
        project.insert_layer(0, folder, Some(outer), true).unwrap();

        let child = project.alloc_id();
        let child_sources = BTreeMap::from([
            (Channel::BaseColor, Source::Uniform([0.35, 0.72, 0.48])),
            (Channel::Roughness, Source::Uniform([0.84; 3])),
            (Channel::Normal, Source::Uniform([0.66, 0.5, 0.97])),
            (Channel::Height, Source::Uniform([-0.52; 3])),
        ]);
        let mut child = fill(child, "Multiply over the material below", child_sources);
        child.channels.get_mut(&Channel::BaseColor).unwrap().mode = BlendMode::Multiply;
        project.insert_layer(0, child, Some(inner), true).unwrap();

        let pixels = PixelStore::default();
        let baked = BakedMaps::default();
        let images = ImageStore::default();
        let inputs = Inputs {
            project: &project,
            ts: 0,
            mesh: &mesh,
            gbuf: &gbuf,
            pixels: &pixels,
            baked: &baked,
            block_scales: project.texture_sets[0].block_scales(),
            preview: None,
            images: &images,
            bounds: mesh.bounds(),
        };
        let mut oracle = Composite::new(&channels, SIZE);
        composite_tiles(&inputs, &mut oracle, &[(0, 0)]);
        let mut program = CompositeProgram::try_compile_region(&project, &pixels, 0, None).unwrap();
        assert_eq!(program.groups.depth, 2);
        program.set_surface_inputs(&mesh, &gbuf, Some(&baked)).unwrap();
        gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[((SIZE, SIZE), 0)], 1);
        gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &program).unwrap();
        for kind in [DisplayKind::BaseColor, DisplayKind::Orm, DisplayKind::Normal, DisplayKind::Height] {
            let expected = tile_bytes(&oracle, &baked, texturecraft_core::AoMixing::Multiply, kind, 0, 0);
            let texture = gpu.renderer.display_textures()[0][kind as usize];
            let (_, _, actual) = Readback::blocking_level(&gpu.device, &gpu.queue, texture, 0).unwrap();
            assert_eq!(actual.len(), expected.len());
            if kind.bytes_per_texel() == 8 {
                for (a, b) in actual.as_chunks::<2>().0.iter().zip(expected.as_chunks::<2>().0) {
                    let a = half::f16::from_le_bytes(*a).to_f32();
                    let b = half::f16::from_le_bytes(*b).to_f32();
                    assert!((a - b).abs() <= 0.001, "{kind:?} GPU {a}, CPU {b}");
                }
            } else {
                for (index, (a, b)) in actual.iter().zip(&expected).enumerate() {
                    assert!(a.abs_diff(*b) <= 1, "{kind:?} at byte {index}: GPU {a}, CPU {b}");
                }
            }
        }
        assert!(oracle.value(Channel::BaseColor, SIZE - 2, SIZE / 2)[0] < oracle.value(Channel::BaseColor, 1, SIZE / 2)[0]);
        assert!((oracle.value(Channel::Roughness, SIZE - 2, SIZE / 2)[0] - 0.26).abs() < 1e-4);
    }

    #[test]
    fn baked_lighting_uses_the_covered_padding_source_with_or_without_ao() {
        use texturecraft_compose::eval::{Composite, Inputs, composite_tiles, pad_tiles};
        use texturecraft_compose::tile_bytes;
        use texturecraft_geom::glam::Vec2;
        use texturecraft_texel::DilationMap;

        let Ok(mut gpu) = Headless::new() else { return };
        const SIZE: u32 = TILE;
        const PADDING: u32 = 4;
        let mut mesh = primitives::plane(1.0, 1);
        mesh.normals.fill(Vec3::Z);
        for uv in &mut mesh.uvs {
            *uv = *uv * 0.5 + Vec2::splat(0.25);
        }
        let mesh = Arc::new(mesh);
        let gbuf = Arc::new(UvGBuffer::new(&mesh, 0, SIZE, SIZE).unwrap());
        let padding = DilationMap::new(&gbuf.coverage_mask(), SIZE, SIZE, Some(PADDING));
        let gutter = ((SIZE / 2) * SIZE + SIZE / 4 - 1) as usize;
        assert!(!gbuf.covered(gutter) && padding.source(SIZE / 4 - 1, SIZE / 2).is_some());

        let mut project = Project::new("Padded baked lighting", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, SIZE));
        let channels = [Channel::BaseColor];
        let owner = project.alloc_id();
        let fill = Fill { sources: BTreeMap::from([(Channel::BaseColor, Source::Uniform([0.8, 0.45, 0.1]))]), ..Default::default() };
        let mut layer = Layer::new(owner, "Lit surface", LayerKind::Fill(fill), &channels);
        let filter = Filter::BakedLighting { azimuth: 0.0, elevation: 20.0, light: 0.45, ambient: 0.45, occlusion: 1.0, stylized: None };
        layer.content_effects.push(Effect::new(project.alloc_id(), EffectKind::Filter(filter)));
        project.insert_layer(0, layer, None, false).unwrap();

        // The gutter is in a different baked AO cell from its covered source
        let ao = BakedMaps { resolution: 4, maps: BTreeMap::from([(BakedMap::AmbientOcclusion, Arc::new([0.05, 0.6, 0.4, 0.2].repeat(4)))]) };
        let empty = BakedMaps::default();
        let pixels = PixelStore::default();
        let images = ImageStore::default();
        gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[((SIZE, SIZE), 0)], 1);
        let mut reds = [0; 2];
        for (i, baked) in [None, Some(&ao)].into_iter().enumerate() {
            let inputs = Inputs {
                project: &project,
                ts: 0,
                mesh: &mesh,
                gbuf: &gbuf,
                pixels: &pixels,
                baked: baked.unwrap_or(&empty),
                block_scales: project.texture_sets[0].block_scales(),
                preview: None,
                images: &images,
                bounds: mesh.bounds(),
            };
            let mut oracle = Composite::new(&channels, SIZE);
            composite_tiles(&inputs, &mut oracle, &[(0, 0)]);
            pad_tiles(&mut oracle, &texturecraft_compose::PaddingMaps::from_flat(padding.clone()), &[(0, 0)]);
            let expected = tile_bytes(&oracle, inputs.baked, texturecraft_core::AoMixing::Multiply, DisplayKind::BaseColor, 0, 0);

            let mut program = CompositeProgram::try_compile_region(&project, &pixels, 0, None).unwrap();
            program.set_surface_inputs(&mesh, &gbuf, baked).unwrap();
            program.set_coverage(gbuf.clone(), PADDING);
            gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &program).unwrap();
            let texture = gpu.renderer.display_textures()[0][DisplayKind::BaseColor as usize];
            let (_, _, actual) = Readback::blocking(&gpu.device, &gpu.queue, texture).unwrap();
            assert_eq!(actual.len(), expected.len());
            assert!(actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 1), "covered and padded lighting must match the CPU, AO={}", baked.is_some());
            reds[i] = actual[gutter * 4];
        }
        assert!(reds[0] > reds[1], "missing AO leaves the ambient light at full strength in the gutter");
    }

    /// The ball's second material has texels just past its seams at this size
    const SEAM_SIZE: u32 = 512;
    const SEAM_MATERIAL: usize = 1;
    const SEAM_PADDING: u32 = 8;

    /// The ball with the second material's padding across UV seams, and a padding texel that
    /// continues from far across a seam
    fn ball_padded_across_seams() -> Result<(Arc<texturecraft_geom::Mesh>, texturecraft_compose::PaddingMaps, u32), String> {
        use texturecraft_compose::{PaddingMaps, SeamPaddingInput};
        use texturecraft_core::UvPaddingMode;
        use texturecraft_geom::UvSeam;

        let mesh = Arc::new(primitives::material_ball().map_err(|error| error.to_string())?);
        let gbuf = UvGBuffer::new(&mesh, SEAM_MATERIAL, SEAM_SIZE, SEAM_SIZE).map_err(|error| error.to_string())?;
        let seams = UvSeam::of_material(&mesh, SEAM_MATERIAL);
        let input = SeamPaddingInput::with_material_seams(&mesh, SEAM_MATERIAL, &gbuf.tri, &seams);
        let covered = gbuf.coverage_mask();
        let padding = |mode| PaddingMaps::new(mode, &covered, (SEAM_SIZE, SEAM_SIZE), Some(SEAM_PADDING), (SEAM_SIZE, SEAM_SIZE), Some(&input));
        let (across, flat) = (padding(UvPaddingMode::Space3d), padding(UvPaddingMode::Space2d));

        // A display halved twice shows it: its texel is a multiple of four across and down
        let far_across = across.crossed.iter().find(|&&(texel, source)| {
            let (x, y) = (texel % SEAM_SIZE, texel / SEAM_SIZE);
            x % 4 == 0
                && y % 4 == 0
                && flat.source(false, x, y).is_some_and(|(flat_x, flat_y)| flat_x.abs_diff(source % SEAM_SIZE) + flat_y.abs_diff(source / SEAM_SIZE) > TILE)
        });
        let &(texel, _) = far_across.ok_or("no padding texel continues from far across a seam")?;
        Ok((mesh, across, texel))
    }

    /// The ball's second material painted with values that change at every texel, so the two sides of a seam differ
    fn ball_painted_for_seams(occlusion: bool) -> Result<(Project, PixelStore), String> {
        let mut channels = vec![Channel::BaseColor, Channel::Roughness, Channel::Normal, Channel::Height];
        channels.extend(occlusion.then_some(Channel::AmbientOcclusion));
        let mut project = Project::new("Seam padding", "builtin:material_ball");
        let mut set = TextureSet::new("Ball", SEAM_MATERIAL, SEAM_SIZE);
        set.channels.retain(|(channel, _)| channels.contains(channel));
        set.channels.extend(occlusion.then(|| (Channel::AmbientOcclusion, texturecraft_core::ChannelFormat::default_for(Channel::AmbientOcclusion))));
        project.texture_sets.push(set);
        let paint = project.alloc_id();
        project.insert_layer(0, Layer::new(paint, "Paint", LayerKind::Paint, &channels), None, false).map_err(|error| error.to_string())?;
        let mut pixels = PixelStore::default();
        let size = (SEAM_SIZE, SEAM_SIZE);
        for y in 0..SEAM_SIZE {
            for x in 0..SEAM_SIZE {
                let (u, v) = (x as f32 / SEAM_SIZE as f32, y as f32 / SEAM_SIZE as f32);
                pixels.layer_mut(paint, Channel::BaseColor, size).set(x, y, &[to_u16(u), to_u16(v), to_u16(0.3), u16::MAX]);
                pixels.layer_mut(paint, Channel::Roughness, size).set(x, y, &[to_u16(v), u16::MAX]);
                pixels.layer_mut(paint, Channel::Normal, size).set(x, y, &[to_u16(0.3 + 0.4 * u), to_u16(0.7 - 0.4 * v), to_u16(0.9), u16::MAX]);
                pixels.layer_mut(paint, Channel::Height, size).set(x, y, &[to_u16(u * v), u16::MAX]);
                if occlusion {
                    pixels.layer_mut(paint, Channel::AmbientOcclusion, size).set(x, y, &[to_u16(0.2 + 0.7 * v), u16::MAX]);
                }
            }
        }
        Ok((project, pixels))
    }

    /// A baked occlusion that changes across the atlas per texel: the padding texel's own shows in the Orm map
    fn baked_occlusion_for_seams() -> BakedMaps {
        let occlusion = (0..SEAM_SIZE * SEAM_SIZE).map(|index| 0.3 + 0.6 * (index % SEAM_SIZE) as f32 / SEAM_SIZE as f32).collect();
        BakedMaps { resolution: SEAM_SIZE, maps: BTreeMap::from([(BakedMap::AmbientOcclusion, Arc::new(occlusion))]) }
    }

    /// Padding past a UV seam continues from the seam's other side as on the CPU, tangent-space
    /// normals from their own island, an occlusion channel times the padding texel's own bake,
    /// also where a partial update draws that padding or its source again and on a display halved
    /// once and twice, whose sources are composited at full resolution
    #[test]
    fn padding_continues_across_uv_seams_as_on_the_cpu() {
        use super::oracle::{OracleCase, Tolerance, assert_matches_cpu};

        let Some(mut gpu) = Headless::for_required_tests() else { return };
        let (mesh, across, texel) = ball_padded_across_seams().expect("some padding continues from far across a seam");
        let &(_, source) = across.crossed.iter().find(|&&(target, _)| target == texel).expect("the padding texel is listed");
        let (unbaked, occluded, images) = (BakedMaps::default(), baked_occlusion_for_seams(), ImageStore::default());

        // Whether the partial update is of the padding texel's tile or of its source's, which the padding then copies from again
        let cases = [
            (false, &unbaked, 0, texel, "padding across UV seams"),
            (false, &occluded, 0, texel, "padding across UV seams over baked occlusion"),
            (true, &occluded, 0, texel, "padding an occlusion channel across UV seams over baked occlusion"),
            (false, &unbaked, 1, source, "padding across UV seams on a halved display"),
            (true, &occluded, 1, texel, "padding an occlusion channel across UV seams over baked occlusion on a halved display"),
            (true, &occluded, 2, source, "padding an occlusion channel across UV seams over baked occlusion on a display halved twice"),
        ];
        for (occlusion, baked, shift, changed, label) in cases {
            let (project, pixels) = ball_painted_for_seams(occlusion).unwrap();
            let mut case = OracleCase::new(&project, &pixels, baked, &images, &mesh);
            case.padding = Some((&across, SEAM_PADDING));
            case.shift = shift;
            case.region = CompositeRegion::from_tiles([(changed % SEAM_SIZE / TILE, changed / SEAM_SIZE / TILE)]);

            assert_matches_cpu(&mut gpu, &case, Tolerance::POINT, label);
        }
    }

    #[test]
    fn editing_a_seam_source_updates_padding_outside_the_dirty_tile() {
        use texturecraft_compose::eval::{Composite, Inputs, composite_tiles, pad_tiles};
        use texturecraft_compose::tile_bytes;
        use texturecraft_core::AoMixing;

        let Some(mut gpu) = Headless::for_required_tests() else { return };
        let (mesh, padding, target) = ball_padded_across_seams().expect("some padding continues from far across a seam");
        let &(_, source) = padding.crossed.iter().find(|&&(texel, _)| texel == target).unwrap();
        let coords = |texel| (texel % SEAM_SIZE, texel / SEAM_SIZE);
        let tile = |(x, y)| (x / TILE, y / TILE);
        let (source_xy, target_xy) = (coords(source), coords(target));
        assert_ne!(tile(source_xy), tile(target_xy), "the padding must be outside the edited tile");

        let (project, mut pixels) = ball_painted_for_seams(false).unwrap();
        let set = &project.texture_sets[0];
        let paint = set.stack[0];
        let gbuf = Arc::new(UvGBuffer::new(&mesh, SEAM_MATERIAL, SEAM_SIZE, SEAM_SIZE).unwrap());
        assert!(gbuf.covered(source as usize));
        let (baked, images) = (BakedMaps::default(), ImageStore::default());
        let size = (SEAM_SIZE, SEAM_SIZE);
        let kind = DisplayKind::BaseColor;
        let bytes_per_texel = kind.bytes_per_texel();
        let offset = target as usize * bytes_per_texel;
        let read_padding = |gpu: &Headless| {
            let texture = gpu.renderer.display_textures()[0][kind as usize];
            let (_, _, bytes) = Readback::blocking(&gpu.device, &gpu.queue, texture).unwrap();
            bytes[offset..offset + bytes_per_texel].to_vec()
        };
        let program = |pixels: &PixelStore, region| {
            let mut program = CompositeProgram::try_compile_region(&project, pixels, 0, region).unwrap();
            program.set_surface_inputs(&mesh, &gbuf, Some(&baked)).unwrap();
            program.set_coverage(gbuf.clone(), SEAM_PADDING);
            program.set_seam_crossings(padding.crossed.clone(), size);
            program
        };
        gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[(size, SEAM_MATERIAL)], SEAM_MATERIAL + 1);
        gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &program(&pixels, None)).unwrap();
        let before = read_padding(&gpu);

        pixels.layer_mut(paint, Channel::BaseColor, size).set(source_xy.0, source_xy.1, &[u16::MAX, 0, u16::MAX, u16::MAX]);
        let dirty = CompositeRegion::from_tiles([tile(source_xy)]).unwrap();
        gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &program(&pixels, Some(dirty))).unwrap();
        let actual = read_padding(&gpu);

        let inputs = Inputs {
            project: &project,
            ts: 0,
            mesh: &mesh,
            gbuf: &gbuf,
            pixels: &pixels,
            baked: &baked,
            block_scales: set.block_scales(),
            preview: None,
            images: &images,
            bounds: mesh.bounds(),
        };
        let tiles: Vec<_> = (0..SEAM_SIZE / TILE).flat_map(|y| (0..SEAM_SIZE / TILE).map(move |x| (x, y))).collect();
        let mut cpu = Composite { block_scales: set.block_scales(), ..Composite::new(&[Channel::BaseColor], SEAM_SIZE) };
        composite_tiles(&inputs, &mut cpu, &tiles);
        pad_tiles(&mut cpu, &padding, &tiles);
        let (tile_x, tile_y) = tile(target_xy);
        let expected = tile_bytes(&cpu, &baked, AoMixing::Multiply, kind, tile_x, tile_y);
        let tile_offset = ((target_xy.1 % TILE) * TILE + target_xy.0 % TILE) as usize * bytes_per_texel;
        let expected = &expected[tile_offset..tile_offset + bytes_per_texel];

        assert!(before.iter().zip(expected).any(|(gpu, cpu)| gpu.abs_diff(*cpu) > 1), "the edit must change the expected padding beyond rounding");
        assert!(actual.iter().zip(expected).all(|(gpu, cpu)| gpu.abs_diff(*cpu) <= 1), "distant padding is {actual:?}, CPU result is {expected:?}");
    }

    /// A composite that runs out of GPU memory and is retried still pads across seams as on the
    /// CPU, also on a halved display
    #[test]
    fn padding_continues_across_uv_seams_after_a_retried_composite() {
        use super::oracle::{OracleCase, Tolerance, assert_matches_cpu};

        let Some(mut gpu) = Headless::for_required_tests() else { return };
        let (mesh, across, _) = ball_padded_across_seams().expect("some padding continues from far across a seam");
        let (project, pixels) = ball_painted_for_seams(true).unwrap();
        let (occluded, images) = (baked_occlusion_for_seams(), ImageStore::default());
        for shift in [0, 1] {
            let mut case = OracleCase::new(&project, &pixels, &occluded, &images, &mesh);
            case.padding = Some((&across, SEAM_PADDING));
            case.shift = shift;

            gpu.renderer.fail_next_gpu_attempts(1);
            assert_matches_cpu(&mut gpu, &case, Tolerance::POINT, "padding across UV seams after a retried composite");
        }
    }

    #[test]
    fn coverage_upload_rejects_an_incomplete_final_row() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        let mesh = primitives::plane(1.0, 1);
        let mut grid = UvGBuffer::new(&mesh, 0, 33, 2).unwrap();
        grid.tri.pop();
        let mut compositor = GpuCompositor::new(&gpu.device);

        let result = compositor.coverage_buffer(&gpu.device, Some(&Arc::new(grid)));

        assert!(result.is_err());
    }

    /// A composite that fails for one texture set (here a program that asks for UV surface
    /// inputs it was never given) must not discard the compositor every set shares: its
    /// pipelines, the other sets' uploaded inputs and its working buffer stay for the next update.
    #[test]
    fn a_failed_composite_keeps_the_shared_compositor() {
        let Some(mut gpu) = Headless::for_required_tests() else { return };
        const SIDE: u32 = 64;
        let mut project = Project::new("Failure isolation", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, SIDE));
        let id = project.alloc_id();
        let sources = BTreeMap::from([(Channel::BaseColor, Source::Uniform([0.8, 0.2, 0.1]))]);
        project.insert_layer(0, Layer::new(id, "Color", LayerKind::Fill(Fill { sources, ..Fill::default() }), &[Channel::BaseColor]), None, false).unwrap();
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let gbuf = Arc::new(UvGBuffer::new(&mesh, 0, SIDE, SIDE).unwrap());
        let baked = BakedMaps { resolution: SIDE, maps: BTreeMap::from([(BakedMap::AmbientOcclusion, Arc::new(vec![0.5; (SIDE * SIDE) as usize]))]) };
        let mut good = CompositeProgram::try_compile_region(&project, &PixelStore::default(), 0, None).unwrap();
        good.set_surface_inputs(&mesh, &gbuf, Some(&baked)).unwrap();
        let mut bad = CompositeProgram::try_compile_region(&project, &PixelStore::default(), 0, None).unwrap();
        bad.needs_surface = true;
        gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[((SIDE, SIDE), 0), ((SIDE, SIDE), 0)], 1);
        gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &good).unwrap();
        let before = gpu.renderer.composite_update_bytes();
        assert_ne!(before, [0; 2], "the compositor holds set 0's working buffer");

        let failed = gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 1, &bad);

        assert!(failed.is_err(), "the program without its surface inputs must fail");
        assert_eq!(gpu.renderer.composite_update_bytes(), before, "one set's failure discarded the compositor every set shares");
    }

    #[test]
    fn dropping_sets_and_curvature_readers_releases_gpu_inputs() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        let (device, queue) = (&gpu.device, &gpu.queue);
        let mut compositor = GpuCompositor::new(device);
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let grids = [128, 256].map(|side| Arc::new(UvGBuffer::new(&mesh, 0, side, side).unwrap()));
        for grid in &grids {
            compositor.coverage_buffer(device, Some(grid)).unwrap();
        }

        let coverage_bytes = |compositor: &GpuCompositor| compositor.coverage.iter().map(|(_, buffer)| buffer.size()).sum::<u64>();
        let coverage_before = coverage_bytes(&compositor);
        drop(grids);
        compositor.retain_texture_sets(0);
        let coverage_after = coverage_bytes(&compositor);

        const BAKE_SIDE: u32 = 512;
        let baked = BakedMaps { resolution: BAKE_SIDE, maps: BTreeMap::from([(BakedMap::Curvature, Arc::new(vec![0.5; (BAKE_SIDE * BAKE_SIDE) as usize]))]) };
        let mut project = Project::new("Curvature ownership", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, 128));
        let mut programs = [128, 256].map(|side| {
            let mut program = CompositeProgram::try_compile_region(&project, &PixelStore::default(), 0, None).unwrap();
            let grid = Arc::new(UvGBuffer::new(&mesh, 0, side, side).unwrap());
            program.needs_surface = true;
            program.curvature_sizes.fill(true);
            program.set_surface_inputs(&mesh, &grid, Some(&baked)).unwrap();
            program
        });
        for (set, program) in programs.iter().enumerate() {
            let view = compositor.baked_input(device, queue, set, program.baked.as_ref()).unwrap();
            compositor.curvature_inputs(device, queue, set, program, &view).unwrap();
        }

        let curvature_bytes = |compositor: &GpuCompositor| {
            compositor
                .curvature
                .as_ref()
                .unwrap()
                .cache
                .values()
                .map(|cache| {
                    let texture = cache.levels.image.texture();
                    u64::from(texture.width()) * u64::from(texture.height()) * size_of::<u32>() as u64 + cache.levels.layout.size()
                })
                .sum::<u64>()
        };
        let curvature_before = curvature_bytes(&compositor);
        for (set, program) in programs.iter_mut().enumerate() {
            program.curvature_sizes.fill(false);
            let view = compositor.baked_input(device, queue, set, program.baked.as_ref()).unwrap();
            compositor.curvature_inputs(device, queue, set, program, &view).unwrap();
        }

        let curvature_after = curvature_bytes(&compositor);
        eprintln!(
            "GPU adapter {:?}, retained coverage buffer bytes {coverage_before} -> {coverage_after}, derived curvature bytes {curvature_before} -> {curvature_after}",
            device.adapter_info()
        );
        assert!(coverage_before > 0 && curvature_before > 0);
        assert_eq!((coverage_after, curvature_after), (0, 0), "unused GPU buffer and texture owners must be released");
    }

    #[test]
    fn narrow_gpu_generator_ramp_preserves_baked_scalar_precision() {
        use texturecraft_compose::eval::{Inputs, mask_image};

        let Ok(mut gpu) = Headless::new() else { return };
        const SIZE: u32 = 64;
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let gbuf = Arc::new(UvGBuffer::new(&mesh, 0, SIZE, SIZE).unwrap());
        let mut project = Project::new("Narrow mask ramp", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, SIZE));
        let owner = project.alloc_id();
        let mut layer = Layer::new(owner, "AO mask", LayerKind::Fill(Fill::default()), &[Channel::BaseColor]);
        let mut mask = Mask::new(MaskBackground::Black);
        let generator = Generator { softness: Generator::MIN_SOFTNESS, ..crate::gpu_composite::oracle::earlier_generator(GeneratorKind::AmbientOcclusion) };
        mask.effects.push(Effect::new(project.alloc_id(), EffectKind::Generator(generator)));
        layer.mask = Some(mask);
        project.insert_layer(0, layer, None, false).unwrap();
        let baked = BakedMaps { resolution: 1, maps: BTreeMap::from([(BakedMap::AmbientOcclusion, Arc::new(vec![0.5002]))]) };
        let pixels = PixelStore::default();
        let inputs = Inputs {
            project: &project,
            ts: 0,
            mesh: &mesh,
            gbuf: &gbuf,
            pixels: &pixels,
            baked: &baked,
            block_scales: project.texture_sets[0].block_scales(),
            preview: None,
            images: &ImageStore::default(),
            bounds: mesh.bounds(),
        };
        let expected = mask_image(&inputs, owner, SIZE).unwrap();
        let mut program = CompositeProgram::try_compile_mask_preview(&project, &pixels, 0, owner, None, None).unwrap();
        program.set_surface_inputs(&mesh, &gbuf, Some(&baked)).unwrap();

        gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[((SIZE, SIZE), 0)], 1);
        gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &program).unwrap();
        let texture = gpu.renderer.aux_texture(0).unwrap();
        let (_, _, rgba) = Readback::blocking(&gpu.device, &gpu.queue, texture).unwrap();
        assert!(expected.iter().any(|&value| value > 150), "fixture distinguishes f32 from half-rounded 0.5");
        for (&cpu, texel) in expected.iter().zip(rgba.as_chunks::<4>().0) {
            assert!(texel[0].abs_diff(cpu) <= 1, "GPU mask {} differs from CPU {cpu}", texel[0]);
        }
    }

    #[test]
    fn curvature_detail_modes_match_cpu_with_scaled_uv_coverage_and_missing_bake() {
        use texturecraft_compose::eval::{Inputs, mask_image};

        let Ok(mut gpu) = Headless::new() else { return };
        const SIZE: u32 = 64;
        const BAKE_SIZE: u32 = 256;
        let mut mesh = primitives::plane(1.0, 1);
        for uv in &mut mesh.uvs {
            *uv = *uv * 0.75 + texturecraft_geom::glam::Vec2::splat(0.125);
        }
        let mesh = Arc::new(mesh);
        let gbuf = Arc::new(UvGBuffer::new(&mesh, 0, SIZE, SIZE).unwrap());
        let curvature = (0..BAKE_SIZE * BAKE_SIZE)
            .map(|i| {
                let x = i % BAKE_SIZE;
                let y = i / BAKE_SIZE;
                if !(32..224).contains(&x) || !(32..224).contains(&y) {
                    1.0
                } else {
                    let phase = (x as f32 - 128.0) * 0.065 + y as f32 * 0.017;
                    0.5 + 0.03 * phase.sin()
                }
            })
            .collect();
        let baked = BakedMaps { resolution: BAKE_SIZE, maps: BTreeMap::from([(BakedMap::Curvature, Arc::new(curvature))]) };
        let absent = BakedMaps::default();
        let pixels = PixelStore::default();
        let images = ImageStore::default();
        gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[((SIZE, SIZE), 0)], 1);

        // Removing a shared bake must also retire its cached curvature
        for bake in [&baked, &absent] {
            for kind in [GeneratorKind::Curvature, GeneratorKind::EdgeWear] {
                let mut mode_checks = Vec::new();
                for mode in CurvatureMode::ALL {
                    let mut project = Project::new("Curvature details", "builtin:plane");
                    project.texture_sets.push(TextureSet::new("Plane", 0, SIZE));
                    let owner = project.alloc_id();
                    let mut layer = Layer::new(owner, "Curvature mask", LayerKind::Fill(Fill::default()), &[Channel::BaseColor]);
                    let mut mask = Mask::new(MaskBackground::Black);
                    let generator = Generator {
                        detail: Some(CurvatureDetail { mode, weights: [0.16, 0.03, 0.16, 0.1, 0.28, 0.36, 0.46] }),
                        level: 0.74,
                        softness: 0.4,
                        noise_amount: 0.43,
                        noise_scale: 0.85,
                        seed: 27,
                        ..crate::gpu_composite::oracle::earlier_generator(kind)
                    };
                    mask.effects.push(Effect::new(project.alloc_id(), EffectKind::Generator(generator)));
                    layer.mask = Some(mask);
                    project.insert_layer(0, layer, None, false).unwrap();
                    let mut program = CompositeProgram::try_compile_mask_preview(&project, &pixels, 0, owner, None, None).unwrap();
                    let inputs = Inputs {
                        project: &project,
                        ts: 0,
                        mesh: &mesh,
                        gbuf: &gbuf,
                        pixels: &pixels,
                        baked: bake,
                        block_scales: project.texture_sets[0].block_scales(),
                        preview: None,
                        images: &images,
                        bounds: mesh.bounds(),
                    };
                    let expected = mask_image(&inputs, owner, SIZE).unwrap();
                    program.set_surface_inputs(&mesh, &gbuf, Some(bake)).unwrap();
                    gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &program).unwrap();
                    let texture = gpu.renderer.aux_texture(0).unwrap();
                    let (_, _, rgba) = Readback::blocking(&gpu.device, &gpu.queue, texture).unwrap();
                    assert_eq!(rgba.len(), expected.len() * 4);
                    for (index, (&cpu, texel)) in expected.iter().zip(rgba.as_chunks::<4>().0).enumerate() {
                        assert!(texel[0].abs_diff(cpu) <= 2, "{kind:?} {mode:?} curvature at {index}, bake {}: GPU {}, CPU {cpu}", bake.resolution, texel[0]);
                    }
                    if bake.resolution == BAKE_SIZE {
                        mode_checks.push(expected);
                    }
                }
                for (index, mode) in mode_checks.iter().enumerate() {
                    assert!(mode_checks[..index].iter().all(|prior| prior != mode));
                }
            }
        }
    }

    #[test]
    fn steep_baked_normal_keeps_its_direction_with_painted_detail() {
        let Ok(mut gpu) = Headless::new() else { return };
        const SIZE: u32 = 64;
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let gbuf = Arc::new(UvGBuffer::new(&mesh, 0, SIZE, SIZE).unwrap());
        let mut project = Project::new("Steep baked normal", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, SIZE));
        let owner = project.alloc_id();
        let detail = [0.75, 0.5, 0.9330127];
        let fill = Fill { sources: BTreeMap::from([(Channel::Normal, Source::Uniform(detail))]), ..Default::default() };
        let layer = Layer::new(owner, "Surface detail", LayerKind::Fill(fill), &[Channel::Normal]);
        project.insert_layer(0, layer, None, false).unwrap();
        let steep = [0.5158094, 0.5, 0.00025];
        let baked = BakedMaps { resolution: 1, maps: BTreeMap::from([(BakedMap::Normal, Arc::new(steep.to_vec()))]) };
        let pixels = PixelStore::default();
        let mut program = CompositeProgram::compile(&project, &pixels, 0).unwrap();
        program.set_surface_inputs(&mesh, &gbuf, Some(&baked)).unwrap();

        gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[((SIZE, SIZE), 0)], 1);
        gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &program).unwrap();
        let texture = gpu.renderer.display_textures()[0][DisplayKind::Normal as usize];
        let (width, _, bytes) = Readback::blocking_level(&gpu.device, &gpu.queue, texture, 0).unwrap();
        let center = (width * (SIZE / 2) + SIZE / 2) as usize * DisplayKind::Normal.bytes_per_texel();
        let actual = Vec3::from_array([0, 2, 4].map(|offset| half::f16::from_le_bytes(bytes[center + offset..][..2].try_into().unwrap()).to_f32()));
        let expected = Vec3::from_array(texturecraft_core::blend::rnm(steep, detail)) * 2.0 - Vec3::ONE;
        assert!(actual.dot(expected) > 0.99, "GPU {actual} vs CPU {expected}");
    }

    #[test]
    fn material_patterns_match_cpu_as_fills_and_masks() {
        use ProceduralKind::*;
        const SIZE: u32 = 128;
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let gbuf = Arc::new(UvGBuffer::new(&mesh, 0, SIZE, SIZE).unwrap());
        let (lo, hi) = mesh.bounds();
        let mut gpu = Headless::new().ok();
        if let Some(gpu) = &mut gpu {
            gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[((SIZE, SIZE), 0)], 1);
        }
        let uv = Projection::Uv { scale: [1.15, 0.76], rotation: 13.0, offset: [-0.51, 0.12] };
        let triplanar =
            Projection::Triplanar { scale: 0.65, sharpness: 6.0, offset: [-0.23, 0.12, 0.43], uv: Default::default(), projector: Default::default() };
        let cases = ProceduralKind::ALL
            .iter()
            .copied()
            .map(|kind| Procedural { scale: 9.7, seed: 73, contrast: 1.1, balance: -0.03, invert: true, ..Procedural::new(kind) })
            .flat_map(|pattern| [(pattern.clone(), uv.clone(), false, Vec::new()), (pattern, triplanar.clone(), true, Vec::new())]);
        let ramp = vec![[0.01, 0.42, 0.13], [0.73, 0.05, 0.38], [0.4, 0.71, 0.85]];
        let reduced_pattern =
            Procedural { scale: 3.2, seed: 11, resolution: OutputResolution { factor: -2, ..OutputResolution::default() }, ..Procedural::new(Clouds) };
        let reduced = [
            uv.clone(),
            triplanar.clone(),
            Projection::Planar { scale: 0.8, axis: 1, offset: [0.03, 0.0, 0.34], uv: Default::default(), projector: Default::default(), placed: None },
            Projection::Spherical { scale: 0.9, uv: Default::default(), projector: Default::default(), offset: [0.0; 3] },
            Projection::Cylindrical { scale: 0.7, axis: 2, uv: Default::default(), projector: Default::default(), offset: [0.0; 3], angle: 360.0 },
        ]
        .into_iter()
        .flat_map(|projection| [(reduced_pattern.clone(), projection.clone(), false, ramp.clone()), (reduced_pattern.clone(), projection, true, ramp.clone())]);
        for (pattern, projection, in_mask, ramp) in cases.chain(reduced) {
            let kind = pattern.kind;
            let context = PatternContext { pixels: pattern_pixels(&pattern, SIZE, SIZE), images: None };
            let source = Source::Procedural { pattern: pattern.clone(), low: [0.0; 3], high: [1.0; 3], ramp: ramp.clone() };
            let mut project = Project::new("Procedural material", "builtin:plane");
            project.texture_sets.push(TextureSet::new("Plane", 0, SIZE));
            let fill = Fill {
                sources: BTreeMap::from([(Channel::BaseColor, if in_mask { Source::Uniform([0.9; 3]) } else { source.clone() })]),
                projection: projection.clone(),
                ..Fill::default()
            };
            let mut layer = Layer::new(project.alloc_id(), "Procedural fill", LayerKind::Fill(fill), &[Channel::BaseColor]);
            if in_mask {
                let mut mask = Mask::new(MaskBackground::Black);
                mask.effects
                    .push(Effect::new(project.alloc_id(), EffectKind::Fill { source, projection: projection.clone(), sampling: Sampling::SAVED_BEFORE }));
                layer.mask = Some(mask);
            }
            project.insert_layer(0, layer, None, false).unwrap();
            let mut program = CompositeProgram::try_compile_region(&project, &PixelStore::default(), 0, None).unwrap();
            if let Some(gpu) = &mut gpu {
                program.set_surface_inputs(&mesh, &gbuf, None).unwrap();
                gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &program).unwrap();
                let (_, _, rgba) = Readback::blocking(&gpu.device, &gpu.queue, gpu.renderer.display_textures()[0][0]).unwrap();
                for index in (0..rgba.len() / 4).step_by(37) {
                    let surface = gbuf.surface(&mesh, index).unwrap();
                    let coords = Coords { uv: surface.uv, pos: (surface.pos - (lo + hi) * 0.5) / ((hi - lo).length() * 0.5), nrm: surface.nrm };
                    let value = procedural_in(&pattern, &projection, &coords, &context);
                    let linear = if in_mask { [0.5 + (0.9 - 0.5) * value; 3] } else { texturecraft_core::gradient(&ramp, value).unwrap_or([value; 3]) };
                    let expected = linear.map(|linear| srgb_lut()[usize::from(to_u16(linear) >> 4)]);
                    for (channel, expected) in expected.into_iter().enumerate() {
                        let actual = rgba[index * 4 + channel];
                        assert!(
                            actual.abs_diff(expected) <= 3,
                            "{kind:?}, {projection:?}, mask={in_mask}, texel {index}, channel {channel}, expected {expected} got {actual}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn tile_generator_matches_cpu_with_shaped_and_authored_tiles() {
        use texturecraft_compose::{ImageRes, ImageStore, PatternContext, pattern::procedural_in};
        use texturecraft_core::{TileBlending, TileGenerator, TileInputDistribution, TileShape, TileSizeMode};

        const SIZE: u32 = 128;
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let gbuf = Arc::new(UvGBuffer::new(&mesh, 0, SIZE, SIZE).unwrap());
        let (lo, hi) = mesh.bounds();
        let image = |rgba| Arc::new(ImageRes::new(2, 2, rgba, false));
        let images = ImageStore::from([
            ("tile".into(), image(vec![[1.0, 0.0, 0.0, 1.0], [1.0; 4], [0.0; 4], [0.4; 4]])),
            ("another".into(), image(vec![[0.3; 4], [0.6; 4], [0.2; 4], [0.9; 4]])),
            ("background".into(), image(vec![[0.1; 4], [0.2; 4], [0.4; 4], [0.3; 4]])),
        ]);
        let context = PatternContext { images: Some(&images), ..Default::default() };
        let mut gpu = Headless::new().ok();
        if let Some(gpu) = &mut gpu {
            gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[((SIZE, SIZE), 0)], 1);
        }
        for (index, shape) in TileShape::ALL.into_iter().enumerate() {
            let in_mask = index % 2 != 0;
            let projection = if in_mask {
                Projection::Triplanar { scale: 0.65, sharpness: 6.0, offset: [-0.23, 0.12, 0.43], uv: Default::default(), projector: Default::default() }
            } else {
                Projection::Uv { scale: [1.15, 0.76], rotation: 13.0, offset: [-0.51, 0.12] }
            };
            let tile = TileGenerator {
                shape,
                amount: [5, 3],
                shape_angle: 13.0,
                shape_scale: 0.93,
                shape_size: [0.81, 0.93],
                shape_tiling: (index % 2 + 1) as u32,
                shape_diagonal: index % 3 == 0,
                inputs: vec!["tile".into(), "absent".into(), "another".into()],
                background_image: Some("background".into()),
                input_distribution: [TileInputDistribution::ByNumber, TileInputDistribution::Random][index % 2],
                size_mode: TileSizeMode::ALL[index % TileSizeMode::ALL.len()],
                middle_size: [0.42, 0.6],
                interstice: [0.11, 0.32],
                size_pixel: [429.0, 700.0],
                size_absolute: [0.3, 0.39],
                size_random: [0.12, 0.31],
                position_random: [0.14, 0.38],
                global_offset: [0.1, 0.35],
                scale: 1.3,
                scale_random: 0.37,
                offset: 0.31,
                offset_random: 0.4,
                vertical_offset: index % 3 != 0,
                quarter_turns: 1,
                quarter_turn_random: 0.4,
                quincunx_flip: true,
                symmetry_random: 0.76,
                rotation: 13.0,
                rotation_random: 0.29,
                luminance_by_scale: true,
                luminance_random: 0.13,
                color: 0.87,
                opacity: 0.93,
                reverse_order: index % 2 != 0,
                random_mask: 0.13,
                blending: TileBlending::ALL[index % TileBlending::ALL.len()],
                position: 0.56,
                contrast: 0.15,
                ..Default::default()
            };
            let pattern = Procedural { tile: Some(Box::new(tile)), seed: 73, ..Procedural::new(ProceduralKind::TileGenerator) };
            let source = Source::Procedural { pattern: pattern.clone(), low: [0.0; 3], high: [1.0; 3], ramp: Vec::new() };
            let mut project = Project::new("Tile Generator", "builtin:plane");
            project.texture_sets.push(TextureSet::new("Plane", 0, SIZE));
            let fill = Fill {
                sources: BTreeMap::from([(Channel::BaseColor, if in_mask { Source::Uniform([0.9; 3]) } else { source.clone() })]),
                projection: projection.clone(),
                ..Fill::default()
            };
            let mut layer = Layer::new(project.alloc_id(), "Tile Generator", LayerKind::Fill(fill), &[Channel::BaseColor]);
            if in_mask {
                let mut mask = Mask::new(MaskBackground::Black);
                mask.effects
                    .push(Effect::new(project.alloc_id(), EffectKind::Fill { source, projection: projection.clone(), sampling: Sampling::SAVED_BEFORE }));
                layer.mask = Some(mask);
            }
            project.insert_layer(0, layer, None, false).unwrap();
            let mut program = CompositeProgram::try_compile_region(&project, &PixelStore::default(), 0, None).unwrap();
            program.set_tile_images(&images);
            if let Some(gpu) = &mut gpu {
                program.set_surface_inputs(&mesh, &gbuf, None).unwrap();
                gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &program).unwrap();
                let (_, _, rgba) = Readback::blocking(&gpu.device, &gpu.queue, gpu.renderer.display_textures()[0][0]).unwrap();
                for index in (0..rgba.len() / 4).step_by(37) {
                    let surface = gbuf.surface(&mesh, index).unwrap();
                    let coords = Coords { uv: surface.uv, pos: (surface.pos - (lo + hi) * 0.5) / ((hi - lo).length() * 0.5), nrm: surface.nrm };
                    let value = procedural_in(&pattern, &projection, &coords, &context);
                    let linear = if in_mask { 0.5 + (0.9 - 0.5) * value } else { value };
                    let expected = srgb_lut()[usize::from(to_u16(linear) >> 4)];
                    let actual = rgba[index * 4];
                    assert!(actual.abs_diff(expected) <= 3, "{shape:?}, mask={in_mask}, texel {index}: {actual} instead of {expected}");
                }
            }
        }
    }

    #[test]
    fn authored_material_images_match_cpu_projections_and_decal_coverage() {
        use texturecraft_compose::{
            BakedMaps, ImageRes,
            display::tile_bytes,
            eval::{Composite, Inputs, composite_tiles, mask_image},
        };
        use texturecraft_core::{Decal, DecalFlip, DecalSymmetry};

        const SIZE: u32 = TILE;
        let Ok(mut gpu) = Headless::new() else { return };
        gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[((SIZE, SIZE), 0)], 1);
        let mut mesh = primitives::plane(1.0, 1);
        mesh.normals.fill(Vec3::new(0.3, 0.9, -0.2).normalize());
        let mesh = Arc::new(mesh);
        let gbuf = Arc::new(UvGBuffer::new(&mesh, 0, SIZE, SIZE).unwrap());
        let image = |rgba, srgb| Arc::new(ImageRes::new(2, 2, rgba, srgb));
        let bytes = [[18, 206, 44, 17], [191, 51, 20, 237], [44, 12, 99, 0], [213, 221, 40, 110]].map(|pixel| pixel.map(|v| v as f32 / 255.0));
        let shorts = [[15324, 60403, 21177, 65535], [33499, 2177, 5828, 0], [21643, 8005, 11999, 9001], [57132, 39801, 6021, 32777]]
            .map(|pixel| pixel.map(|v| v as f32 / 65535.0));
        let floats = [[0.1321, 0.223, 0.13, 1.0], [1.34, 0.11, 0.15, 0.7], [-0.051, 0.41, 0.622, 0.12], [0.09, 0.221, 0.94, 0.0]];
        let images = ImageStore::from([
            ("color".into(), image(bytes.to_vec(), true)),
            ("normal".into(), image(shorts.to_vec(), true)),
            ("float".into(), image(floats.to_vec(), false)),
        ]);
        let decal = Decal {
            center: [0.26, -0.06, 0.06],
            normal: [0.0, 1.0, 0.0],
            up: [0.0, 0.0, 1.0],
            size: [0.51, 0.71],
            rotation: 12.0,
            offset: [0.018, 0.021],
            depth: 0.073,
            symmetry: Some(DecalSymmetry { axis: 0, flip: DecalFlip::V, offset: 0.014 }),
            flip: [true, false],
        };
        let projections = [
            Projection::Uv { scale: [1.21, -0.78], rotation: 39.0, offset: [-0.54, 0.16] },
            Projection::Triplanar { scale: 0.63, sharpness: 2.1, offset: [0.14, -0.27, 0.31], uv: Default::default(), projector: Default::default() },
            Projection::Planar { scale: 1.4, axis: 0, offset: [0.04, 0.23, 0.18], uv: Default::default(), projector: Default::default(), placed: None },
            Projection::Planar { scale: 0.9, axis: 1, offset: [-0.18, -0.34, 1.03], uv: Default::default(), projector: Default::default(), placed: None },
            Projection::Planar { scale: 1.1, axis: 2, offset: [0.65, -0.26, -0.31], uv: Default::default(), projector: Default::default(), placed: None },
            Projection::Spherical { scale: 1.09, uv: Default::default(), projector: Default::default(), offset: [0.0; 3] },
            Projection::Cylindrical { scale: 1.21, axis: 0, uv: Default::default(), projector: Default::default(), offset: [0.0; 3], angle: 360.0 },
            Projection::Cylindrical { scale: 2.19, axis: 1, uv: Default::default(), projector: Default::default(), offset: [0.0; 3], angle: 360.0 },
            Projection::Cylindrical { scale: 0.87, axis: 2, uv: Default::default(), projector: Default::default(), offset: [0.0; 3], angle: 360.0 },
            Projection::decal(decal),
        ];
        let channels = [Channel::BaseColor, Channel::Roughness, Channel::Height, Channel::Normal];
        for projection in projections {
            let mut project = Project::new("Image source parity", "builtin:plane");
            project.texture_sets.push(TextureSet::new("Plane", 0, SIZE));
            let fill = Fill {
                sources: BTreeMap::from([
                    (Channel::BaseColor, Source::image("color")),
                    (Channel::Roughness, Source::image("float")),
                    (Channel::Height, Source::image("float")),
                    (Channel::Normal, Source::Image { name: "normal".into(), normal_format: NormalFormat::DirectX }),
                ]),
                projection: projection.clone(),
                sampling: Sampling::SAVED_BEFORE,
                ..Fill::default()
            };
            let owner = project.alloc_id();
            let mut layer = Layer::new(owner, "Material images", LayerKind::Fill(fill), &channels);
            let mut mask = Mask::new(MaskBackground::Black);
            let mask_source = Source::image("normal");
            mask.effects.push(Effect::new(
                project.alloc_id(),
                EffectKind::Fill { source: mask_source, projection: projection.clone(), sampling: Sampling::SAVED_BEFORE },
            ));
            layer.mask = Some(mask);
            project.insert_layer(0, layer, None, false).unwrap();
            let pixels = PixelStore::default();
            let baked = BakedMaps::default();
            let inputs = Inputs {
                project: &project,
                ts: 0,
                mesh: &mesh,
                gbuf: &gbuf,
                pixels: &pixels,
                baked: &baked,
                block_scales: project.texture_sets[0].block_scales(),
                preview: None,
                images: &images,
                bounds: mesh.bounds(),
            };
            let mut cpu = Composite::new(&channels, SIZE);
            composite_tiles(&inputs, &mut cpu, &[(0, 0)]);
            let mut program = CompositeProgram::try_compile_region(&project, &pixels, 0, None).unwrap();
            program.set_tile_images(&images);
            program.set_surface_inputs(&mesh, &gbuf, Some(&baked)).unwrap();
            gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &program).unwrap();
            for kind in [DisplayKind::BaseColor, DisplayKind::Orm, DisplayKind::Height, DisplayKind::Normal] {
                let expected = tile_bytes(&cpu, &baked, texturecraft_core::AoMixing::Multiply, kind, 0, 0);
                let texture = gpu.renderer.display_textures()[0][kind as usize];
                let (_, _, actual) = Readback::blocking_level(&gpu.device, &gpu.queue, texture, 0).unwrap();
                assert_eq!(actual.len(), expected.len());
                if kind.bytes_per_texel() == 8 {
                    for (actual, expected) in actual.as_chunks::<2>().0.iter().zip(expected.as_chunks::<2>().0) {
                        let actual = half::f16::from_le_bytes(*actual).to_f32();
                        let expected = half::f16::from_le_bytes(*expected).to_f32();
                        assert!((actual - expected).abs() <= 0.003, "{projection:?} {kind:?}: GPU {actual} vs CPU {expected}");
                    }
                } else {
                    assert!(actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 2), "{projection:?} {kind:?}");
                }
            }
            let expected = mask_image(&inputs, owner, SIZE).unwrap();
            let mut mask = CompositeProgram::try_compile_mask_preview(&project, &pixels, 0, owner, None, None).unwrap();
            mask.set_tile_images(&images);
            mask.set_surface_inputs(&mesh, &gbuf, Some(&baked)).unwrap();
            gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &mask).unwrap();
            let texture = gpu.renderer.aux_texture(0).unwrap();
            let (_, _, actual) = Readback::blocking(&gpu.device, &gpu.queue, texture).unwrap();
            assert_eq!(actual.len(), expected.len() * 4);
            for (expected, &[r, g, b, a]) in expected.into_iter().zip(actual.as_chunks::<4>().0) {
                assert!(r.abs_diff(expected) <= 2 && r == g && r == b && a == 255, "{projection:?} mask: GPU {r} vs CPU {expected}");
            }
        }
    }
}

#[cfg(test)]
mod paint_window_tests {
    use super::*;

    /// A program of one paint image and nothing else
    fn program_of(paint: TileImage) -> CompositeProgram {
        CompositeProgram {
            retry_identity: Default::default(),
            underlay: None,
            below_cache: None,
            cached_suffix: None,
            filters: FilterPlan::default(),
            groups: GroupPlan::default(),
            geometry: GeometryMasks::default(),
            operations: Vec::new(),
            layer_count: 0,
            paint: vec![paint],
            ramp_words: Vec::new(),
            curvature_sizes: [false; gpu_curvature::SIZES],
            tile_patterns: TilePatterns::default(),
            material_images: MaterialImages::default(),
            brush_alpha: None,
            brush_stencil: None,
            brush_carried: None,
            separate_regions: None,
            region: None,
            coverage: None,
            surface: None,
            needs_surface: false,
            baked: None,
            id_bake: None,
            display_outputs: 0,
            glossiness: false,
            mix_baked_ao: false,
            ambient_occlusion: false,
            seam_crossings: None,
            mask_preview: false,
            mask_layer: 0,
            mask_layers: Vec::new(),
            thumb: [0; 4],
            image_words: Vec::new(),
            environment: None,
            bake_rows: false,
            udim: 0,
            udim_layout: None,
            p3b_fields: p3b::FieldPlan::default(),
            micro: generator_p2::MicroPlan::default(),
            capture: None,
            draws: Vec::new(),
        }
    }

    /// An update window holds as much paint as the device binds (here the whole 4K set's 128 MB
    /// in one upload), not a fixed working size
    #[test]
    fn an_update_window_holds_what_the_device_binds() {
        let mut paint = TileImage::new(4096, 4096, 4);
        let pixels = Arc::new(vec![65535; (TILE * TILE * 4) as usize]);
        for y in 0..4096 / TILE {
            for x in 0..4096 / TILE {
                paint.set_tile(x, y, Some(pixels.clone()));
            }
        }
        let program = program_of(paint);
        let region = CompositeRegion { min: [0, 0], max: [4096, 4096] };
        let limits = wgpu::Limits { max_storage_buffer_binding_size: 1 << 30, max_buffer_size: 1 << 30, ..wgpu::Limits::default() };

        let windows = paint_windows(&program, &[region], (4096, 4096), (0, false), 0, max_paint_words(&limits), &|_| true).unwrap();

        assert_eq!(windows.len(), 1, "the whole set's paint fits one upload");
        assert!(windows[0].2 * 4 > 64 << 20, "the window holds more than 64 MB");
    }

    /// A composite reading every 8th or every 128th texel uploads only those texels, packed where
    /// the shader's sampled lookup finds them
    #[test]
    fn a_reduced_composite_uploads_only_its_sampled_paint() {
        let mut paint = TileImage::new(256, 256, 4);
        for y in 0..256 {
            for x in 0..256 {
                paint.set(x, y, &[x as u16, y as u16, 7, 9]);
            }
        }
        let program = program_of(paint);
        let region = CompositeRegion { min: [0, 0], max: [32, 32] };
        let full = paint_windows(&program, &[region], (256, 256), (3, false), 0, usize::MAX, &|_| true).unwrap();
        let sampled = paint_windows(&program, &[region], (256, 256), (3, true), 0, usize::MAX, &|_| true).unwrap();
        assert!(sampled[0].2 * 32 < full[0].2, "{} of {} words", sampled[0].2, full[0].2);

        // The shader's lookup (composite.wgsl stored_sample) of a sampled texel, as packed
        for (step, region) in [(8u32, region), (128, CompositeRegion { min: [0, 0], max: [2, 2] })] {
            let shift = step.ilog2();
            let windows = paint_windows(&program, &[region], (256, 256), (shift, true), 0, usize::MAX, &|_| true).unwrap();
            let (_, window, words) = &windows[0];
            let [origin_x, origin_y, columns, _] = window.params();
            assert_ne!(columns & (1 << 31), 0, "the window is flagged sampled");
            let columns = columns & !(1 << 31);
            let mut packed = Vec::new();
            window.pack(&program.paint, *words, &mut packed);
            assert_eq!(packed.len(), *words);
            for (x, y) in [(0, 0), (1, 1), (region.max[0] - 1, 0), (region.max[0] - 1, region.max[1] - 1)] {
                let pixel = [x * step, y * step];
                let tile = [pixel[0] / TILE - origin_x, pixel[1] / TILE - origin_y];
                let offset = packed[(packed[0] + tile[1] * columns + tile[0]) as usize];
                let sub = step.min(TILE);
                let local = [pixel[0] % TILE, pixel[1] % TILE];
                let at = (local[1] / sub) * (TILE / sub) + local[0] / sub;
                let texel = (offset + at * 2) as usize;
                assert_eq!([packed[texel], packed[texel + 1]], [pixel[0] | (pixel[1] << 16), 7 | (9 << 16)], "texel {pixel:?} at step {step}");
            }
        }
    }

    #[test]
    fn a_wide_histogram_step_packs_the_tile_containing_the_block_center() {
        let mut paint = TileImage::new(256, 256, 4);
        let step = 2 * TILE;
        let center = step + step / 2;
        paint.set(step, step, &[3, 0, 0, 0]);
        paint.set(center, center, &[7, 0, 0, 0]);
        let mut program = program_of(paint);
        program.thumb[0] = 1;
        program.set_histogram_output();
        let region = CompositeRegion { min: [1, 1], max: [2, 2] };

        let windows = paint_windows(&program, &[region], (256, 256), (step.ilog2(), true), 0, usize::MAX, &|_| true).unwrap();
        let (_, window, words) = &windows[0];
        let [origin_x, origin_y, columns, _] = window.params();
        let columns = columns & !(1 << 31);
        let mut packed = Vec::new();
        window.pack(&program.paint, *words, &mut packed);

        let tile_index = (center / TILE - origin_y) * columns + center / TILE - origin_x;
        let offset = packed[(packed[0] + tile_index) as usize] as usize;
        assert_eq!(packed.len(), *words);
        assert!(offset > 0, "the sampled tile must be the tile containing the centre");
        assert_eq!(packed[offset], 7);
    }

    #[test]
    fn a_small_paint_budget_splits_the_output_without_losing_padding_sources() {
        let mut paint = TileImage::new(256, 256, 4);
        let pixels = Arc::new(vec![65535; 64 * 64 * 4]);
        for y in 0..4 {
            for x in 0..4 {
                paint.set_tile(x, y, Some(pixels.clone()));
            }
        }
        let program = program_of(paint);
        let region = CompositeRegion { min: [0, 0], max: [128, 128] };
        let limit = 6 * 64 * 64 * 2 + 32;
        let windows = paint_windows(&program, &[region], (256, 256), (1, false), 8, limit, &|_| true).unwrap();
        assert!(windows.len() > 1);
        let mut coverage = vec![0; 128 * 128];
        for (chunk, window, words) in windows {
            assert!(words <= limit);
            let [origin_x, origin_y, columns, rows] = window.params();
            let mut packed = Vec::new();
            window.pack(&program.paint, words, &mut packed);
            assert_eq!(packed.len(), words);
            for y in chunk.min[1]..chunk.max[1] {
                for x in chunk.min[0]..chunk.max[0] {
                    coverage[(y * 128 + x) as usize] += 1;
                    for sy in [y.saturating_mul(2).saturating_sub(8), (2 * y + 8).min(255)] {
                        for sx in [x.saturating_mul(2).saturating_sub(8), (2 * x + 8).min(255)] {
                            assert!(sx / 64 >= origin_x && sy / 64 >= origin_y);
                            let (tx, ty) = (sx / 64 - origin_x, sy / 64 - origin_y);
                            assert!(tx < columns && ty < rows);
                            let slot = (ty * columns + tx) as usize;
                            assert_ne!(packed[packed[0] as usize + slot], 0);
                        }
                    }
                }
            }
        }
        assert!(coverage.into_iter().all(|count| count == 1));
    }
}
