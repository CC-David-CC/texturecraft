//! The CPU oracle for GPU compositor tests, shared by the GPU port packages (Package 0).
//!
//! [`assert_matches_cpu`] composites a project on the CPU (`compose::eval`, the reference the
//! export also uses) and on the GPU, and compares every display map the GPU program writes, the
//! mask preview of one layer, and optionally a partial update against the full one. Tolerances
//! follow plan section 6; never loosen them, investigate instead. [`compile_effects`] checks
//! which material and mask effects can compile on the GPU.
// Test support: failing loudly is the point, and the packages use the helpers as they port
#![allow(clippy::unwrap_used, clippy::panic, dead_code)]

use std::collections::BTreeMap;
use std::sync::Arc;

use texturecraft_compose::eval::{Composite, Inputs, composite_tiles, mask_image_sized, pad_tiles};
use texturecraft_compose::{BakedMaps, DisplayKind, ImageStore, PaddingMaps, PixelStore, display_tile_bytes};
use texturecraft_core::{Channel, ContentsOffset, Effect, EffectKind, Fill, Layer, LayerId, LayerKind, Mask, MaskBackground, Project, Source, TextureSet};
use texturecraft_geom::{Mesh, UvGBuffer};
use texturecraft_texel::TILE;

use super::{CompositeProgram, CompositeRegion};
use crate::headless::Headless;
use crate::readback::Readback;

/// A `kind` generator on the earlier model (no wear, section, light or kind controls), the one
/// the GPU composes; [`texturecraft_core::Generator::new`] gives the reference app's controls,
/// which compose on the CPU
pub(crate) fn earlier_generator(kind: texturecraft_core::GeneratorKind) -> texturecraft_core::Generator {
    texturecraft_core::Generator { wear: None, section: None, light: None, controls: None, ..texturecraft_core::Generator::new(kind) }
}

/// The GPU for an oracle test, with the same adapter requirement as the viewport tests.
pub(crate) fn headless() -> Option<Headless> {
    Headless::for_required_tests()
}

#[path = "gpu_composite_oracle/oracle_case.rs"]
mod oracle_case;
#[path = "gpu_composite_oracle/tolerance.rs"]
mod tolerance;

pub(crate) use oracle_case::OracleCase;
pub(crate) use tolerance::Tolerance;

/// Composite `case` on the CPU and the GPU and panic, naming `label`, where they differ beyond
/// `tolerance`: every display map the GPU program writes, then the mask preview and the partial
/// update when the case asks for them. The texture set's sides must be multiples of the tile.
pub(crate) fn assert_matches_cpu(gpu: &mut Headless, case: &OracleCase, tolerance: Tolerance, label: &str) {
    let set = &case.project.texture_sets[case.ts];
    let (width, height) = set.size();
    assert!(width.is_multiple_of(TILE) && height.is_multiple_of(TILE), "{label}: oracle sets are whole tiles");
    let gbuf = Arc::new(UvGBuffer::new(case.mesh, set.material, width, height).unwrap());
    let channels: Vec<Channel> = set.channels.iter().map(|&(channel, _)| channel).collect();
    let inputs = Inputs {
        project: case.project,
        ts: case.ts,
        mesh: case.mesh,
        gbuf: &gbuf,
        pixels: case.pixels,
        baked: case.baked,
        block_scales: set.block_scales(),
        preview: None,
        images: case.images,
        bounds: case.mesh.bounds(),
    };
    let tiles: Vec<(u32, u32)> = (0..height / TILE).flat_map(|ty| (0..width / TILE).map(move |tx| (tx, ty))).collect();

    // A UV tile atlas's displays read the bakes and tile scales per block, as the session's do
    let mut oracle = Composite { block_scales: set.block_scales(), ..Composite::with_size(&channels, width, height) };
    composite_tiles(&inputs, &mut oracle, &tiles);
    if let Some((padding, _)) = case.padding {
        pad_tiles(&mut oracle, padding, &tiles);
    }

    let sets: Vec<_> = case.project.texture_sets.iter().map(|set| (set.size(), set.material)).collect();
    let materials = case.project.texture_sets.iter().map(|set| set.material + 1).max().unwrap_or(1);
    gpu.renderer.set_display_shift(case.shift);
    gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &sets, materials);
    let mut program = CompositeProgram::try_compile_region(case.project, case.pixels, case.ts, None).unwrap_or_else(|reason| panic!("{label}: {reason}"));
    if let Some((_, radius)) = case.padding {
        program.set_coverage(gbuf.clone(), radius);
    }
    program.set_surface_inputs(case.mesh, &gbuf, Some(case.baked)).unwrap_or_else(|reason| panic!("{label}: {reason}"));
    if let Some((padding, _)) = case.padding.filter(|(padding, _)| !padding.crossed.is_empty()) {
        program.set_seam_crossings(padding.crossed.clone(), (width, height));
    }
    program.set_tile_images(case.images);
    gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, case.ts, &program).unwrap_or_else(|error| panic!("{label}: {error}"));
    let kinds: Vec<DisplayKind> = DisplayKind::ALL.into_iter().filter(|&kind| program.writes_display(kind)).collect();

    // The display shows each 2^shift-th texel, as the viewport's tiles do
    let (display_width, display_height, display_tile) = (width >> case.shift, height >> case.shift, TILE >> case.shift);
    let read = |gpu: &Headless, kind: DisplayKind| {
        let texture = gpu.renderer.display_textures()[case.ts][kind as usize];
        let (w, h, bytes) = Readback::blocking(&gpu.device, &gpu.queue, texture).unwrap_or_else(|| panic!("{label}: {kind:?} readback"));

        // A neutral program displays one texel
        if (w, h) == (1, 1) { bytes.repeat((display_width * display_height) as usize) } else { bytes }
    };
    let full: Vec<Vec<u8>> = kinds.iter().map(|&kind| read(&*gpu, kind)).collect();
    for (&kind, actual) in kinds.iter().zip(&full) {
        let bytes = kind.bytes_per_texel();
        let mut expected = vec![0; actual.len()];
        for &(tx, ty) in &tiles {
            let tile = display_tile_bytes(&oracle, case.baked, texturecraft_core::AoMixing::Multiply, kind, tx, ty, case.shift);
            for (y, row) in tile.chunks_exact(display_tile as usize * bytes).enumerate() {
                let start = ((ty * display_tile + y as u32) * display_width + tx * display_tile) as usize * bytes;
                expected[start..start + row.len()].copy_from_slice(row);
            }
        }
        compare(actual, &expected, kind, tolerance, &format!("{label} {kind:?}"));
    }

    if let Some(region) = case.region {
        program.region = Some(region);
        gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, case.ts, &program).unwrap_or_else(|error| panic!("{label}: {error}"));
        for (&kind, full) in kinds.iter().zip(&full) {
            let partial = read(&*gpu, kind);
            compare(&partial, full, kind, Tolerance { lsb: 1, flips: 0, ..tolerance }, &format!("{label} {kind:?} partial update"));
        }
    }

    if let Some(owner) = case.mask_owner {
        let extent = crate::aux_extent((width, height), 0);
        let expected = mask_image_sized(&inputs, owner, extent).unwrap_or_else(|| panic!("{label}: no CPU mask"));
        let mut mask = CompositeProgram::try_compile_mask_preview(case.project, case.pixels, case.ts, owner, None, None)
            .unwrap_or_else(|reason| panic!("{label}: {reason}"));
        mask.set_surface_inputs(case.mesh, &gbuf, Some(case.baked)).unwrap_or_else(|reason| panic!("{label}: {reason}"));
        mask.set_tile_images(case.images);
        gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, case.ts, &mask).unwrap_or_else(|error| panic!("{label}: {error}"));
        let texture = gpu.renderer.aux_texture(case.ts).unwrap_or_else(|| panic!("{label}: no mask texture"));
        let (_, _, rgba) = Readback::blocking(&gpu.device, &gpu.queue, texture).unwrap_or_else(|| panic!("{label}: mask readback"));
        assert_eq!(rgba.len(), expected.len() * 4, "{label} mask size");
        let mut mismatches = 0;
        for (index, (&expected, &[r, g, b, a])) in expected.iter().zip(rgba.as_chunks::<4>().0).enumerate() {
            if r.abs_diff(expected) > tolerance.lsb || r != g || r != b || a != 255 {
                mismatches += 1;
                assert!(mismatches <= tolerance.flips, "{label} mask exceeded its mismatch allowance at texel {index}: GPU {r} {g} {b} {a}, CPU {expected}");
            }
        }
    }
}

fn compare(actual: &[u8], expected: &[u8], kind: DisplayKind, tolerance: Tolerance, label: &str) {
    assert_eq!(actual.len(), expected.len(), "{label}: size");
    let bytes = kind.bytes_per_texel();
    let mut mismatches = 0;
    for (index, (gpu, cpu)) in actual.chunks_exact(bytes).zip(expected.chunks_exact(bytes)).enumerate() {
        let matches = if bytes == 8 {
            let decode = |texel: &[u8]| -> [f32; 4] { std::array::from_fn(|i| half::f16::from_le_bytes([texel[2 * i], texel[2 * i + 1]]).to_f32()) };
            let (gpu, cpu) = (decode(gpu), decode(cpu));
            match tolerance.normal_dot.filter(|_| kind == DisplayKind::Normal) {
                Some(limit) => {
                    let length = |v: &[f32; 4]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-6);
                    let dot = (gpu[0] * cpu[0] + gpu[1] * cpu[1] + gpu[2] * cpu[2]) / (length(&gpu) * length(&cpu));
                    dot > limit && (gpu[3] - cpu[3]).abs() <= tolerance.f16
                }
                None => gpu.iter().zip(&cpu).all(|(a, b)| (a - b).abs() <= tolerance.f16),
            }
        } else {
            gpu.iter().zip(cpu).all(|(a, b)| a.abs_diff(*b) <= tolerance.lsb)
        };
        if !matches {
            mismatches += 1;
            assert!(mismatches <= tolerance.flips, "{label} exceeded its mismatch allowance at texel {index}: GPU {gpu:?}, CPU {cpu:?}");
        }
    }
}

/// A content or mask effect for the compile probes.
pub(crate) fn effect(kind: EffectKind) -> Effect {
    Effect::new(LayerId(900), kind)
}

/// Compile a fill layer inside a folder with `folder`'s Scale and Rotation, carrying `content`
/// as a content effect and `mask` in a white mask: (material, mask preview), each Ok when the
/// GPU program evaluates it.
pub(crate) fn compile_effects(content: Option<Effect>, mask: Option<Effect>, folder: ContentsOffset) -> (Result<(), &'static str>, Result<(), &'static str>) {
    let channels = [Channel::BaseColor, Channel::Height];
    let mut project = Project::new("CPU effects", "builtin:plane");
    project.texture_sets.push(TextureSet::new("Plane", 0, 64));
    let folder_id = project.alloc_id();
    let mut group = Layer::new(folder_id, "Folder", LayerKind::folder(), &channels);
    if let LayerKind::Group { contents, .. } = &mut group.kind {
        *contents = folder;
    }
    project.insert_layer(0, group, None, false).unwrap();
    let owner = project.alloc_id();
    let fill = Fill { sources: BTreeMap::from([(Channel::BaseColor, Source::Uniform([0.6, 0.3, 0.2]))]), ..Default::default() };
    let mut layer = Layer::new(owner, "Surface", LayerKind::Fill(fill), &channels);
    layer.content_effects.extend(content);
    let mut layer_mask = Mask::new(MaskBackground::White);
    layer_mask.effects.extend(mask);
    layer.mask = Some(layer_mask);
    project.insert_layer(0, layer, Some(folder_id), true).unwrap();
    let pixels = PixelStore::default();
    let material = CompositeProgram::try_compile_region(&project, &pixels, 0, None).map(|_| ());
    let mask_preview = CompositeProgram::try_compile_mask_preview(&project, &pixels, 0, owner, None, None).map(|_| ());
    (material, mask_preview)
}
