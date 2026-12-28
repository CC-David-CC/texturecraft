use std::collections::BTreeMap;
use std::sync::Arc;

use texturecraft_compose::{DisplayKind, PixelStore};
use texturecraft_core::{
    Channel, Effect, EffectKind, Fill, Layer, LayerKind, Mask, MaskBackground, Procedural, ProceduralKind, Project, Projection, Sampling, Source, TextureSet,
};
use texturecraft_geom::{UvGBuffer, primitives};
use texturecraft_texel::TILE;

use crate::gpu_composite::{CompositeProgram, GPU_SURFACE_PENDING};
use crate::gpu_memory::{GpuMemoryBudget, StagingBudget};
use crate::headless::Headless;
use crate::readback::Readback;

// Each full surface is 18 MiB, so a viewport needs three 8 MiB staging opportunities
const SIZE: u32 = 1536;
const DISPLAY_SHIFT: u32 = 3;

fn projected_programs(size: u32, color: [f32; 3]) -> Result<[CompositeProgram; 2], String> {
    let mut project = Project::new("Viewport surface", "builtin:plane");
    project.texture_sets.push(TextureSet::new("Plane", 0, size));
    let checker = |low, high| Source::Procedural { pattern: Procedural::new(ProceduralKind::Checker), low, high, ramp: Vec::new() };
    let projection = Projection::Triplanar { scale: 1.0, sharpness: 6.0, offset: [0.0; 3], uv: Default::default(), projector: Default::default() };
    let fill =
        Fill { sources: BTreeMap::from([(Channel::BaseColor, checker(color.map(|v| v * 0.7), color))]), projection: projection.clone(), ..Fill::default() };
    let owner = project.alloc_id();
    let mut layer = Layer::new(owner, "Projected fill", LayerKind::Fill(fill), &[Channel::BaseColor]);
    let mut mask = Mask::new(MaskBackground::Black);
    let projected = EffectKind::Fill { source: checker([0.55; 3], [0.8; 3]), projection, sampling: Sampling::SAVED_BEFORE };
    mask.effects.push(Effect::new(project.alloc_id(), projected));
    let paint = project.alloc_id();
    mask.effects.push(Effect::new(paint, EffectKind::Paint));
    layer.mask = Some(mask);
    project.insert_layer(0, layer, None, false).map_err(|err| err.to_string())?;

    let mut pixels = PixelStore::default();
    let image = pixels.mask_mut(paint, (size, size));
    for x in (0..size).step_by(TILE as usize) {
        image.set(x, 0, &[16_384, u16::MAX]);
    }
    let mesh = Arc::new(primitives::plane(1.0, 1));
    let grid = Arc::new(UvGBuffer::new(&mesh, 0, size, size).map_err(|error| error.to_string())?);
    let mut programs = [
        CompositeProgram::try_compile_region(&project, &pixels, 0, None)?,
        CompositeProgram::try_compile_mask_preview(&project, &pixels, 0, owner, None, None)?,
    ];
    for program in &mut programs {
        program.set_surface_inputs(&mesh, &grid, None)?;
    }
    Ok(programs)
}

fn draw(gpu: &mut Headless, set: usize, program: &CompositeProgram) -> Result<(), String> {
    gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, set, program)
}

fn pixels(gpu: &Headless, set: usize, program: &CompositeProgram) -> Option<Vec<u8>> {
    let texture =
        if program.is_mask_preview() { gpu.renderer.aux_texture(set)? } else { gpu.renderer.display_textures()[set][DisplayKind::BaseColor as usize] };
    Readback::blocking(&gpu.device, &gpu.queue, texture).map(|(_, _, bytes)| bytes)
}

fn upload_slices(size: u32) -> usize {
    let rows = StagingBudget::BYTES / (size as usize * 8);
    (size as usize).div_ceil(rows)
}

fn finish_upload(gpu: &mut Headless, set: usize, program: &CompositeProgram, size: u32, mut result: Result<(), String>) -> Result<(), String> {
    for _ in 0..upload_slices(size) {
        if result.as_ref().err().map(String::as_str) != Some(GPU_SURFACE_PENDING) {
            break;
        }

        gpu.device.poll(wgpu::PollType::wait_indefinitely()).map_err(|error| error.to_string())?;
        result = draw(gpu, set, program);
    }
    result
}

#[test]
fn competing_viewport_surfaces_finish_with_a_budget_smaller_than_one_surface() {
    let Some(mut gpu) = Headless::for_required_tests() else { return };
    let size = 4096;
    let [red, _] = projected_programs(size, [0.9, 0.1, 0.1]).unwrap();
    let [blue, _] = projected_programs(size, [0.1, 0.1, 0.9]).unwrap();
    let jobs = [red, blue];
    gpu.renderer.set_display_shift(DISPLAY_SHIFT);
    gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[((size, size), 0), ((size, size), 1)], 2);

    // Compile the pipelines and obtain the pixels each set produces in isolation
    let expected = jobs.each_ref().map(|program| {
        draw(&mut gpu, 0, program).unwrap();
        pixels(&gpu, 0, program).unwrap()
    });
    assert_ne!(expected[0], expected[1]);
    gpu.renderer.release_all_composite_inputs();
    gpu.renderer.set_memory_budget(GpuMemoryBudget::from_megabytes(64));
    gpu.renderer.set_asynchronous_compile(true);

    let mut finished = [None; 2];
    for frame in 1..=jobs.len() * (upload_slices(size) + 1) {
        gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        for (set, (program, done)) in jobs.iter().zip(&mut finished).enumerate() {
            if done.is_some() {
                continue;
            }

            match draw(&mut gpu, set, program) {
                Ok(()) => *done = Some(frame),
                Err(reason) => assert_eq!(reason, GPU_SURFACE_PENDING),
            }
        }
        if finished.iter().all(Option::is_some) {
            break;
        }
    }

    eprintln!("{}: competing {size}² sets finished on updates {finished:?}", gpu.adapter_name);
    assert!(finished.iter().all(Option::is_some), "the competing sets kept restarting their surface uploads");
    for (set, program) in jobs.iter().enumerate() {
        assert!(pixels(&gpu, set, program).unwrap() == expected[set], "set {set} did not publish its complete composite");
    }

    // Switching away from the admitted set must give its waiting neighbour the budget
    gpu.renderer.release_all_composite_inputs();
    assert_eq!(draw(&mut gpu, 0, &jobs[0]).unwrap_err(), GPU_SURFACE_PENDING);
    let waiting = draw(&mut gpu, 1, &jobs[1]);
    assert_eq!(waiting.as_ref().err().map(String::as_str), Some(GPU_SURFACE_PENDING));
    gpu.renderer.retain_pending_composites(std::iter::once((1, &jobs[1])));
    assert!(!gpu.renderer.advance_pending_surface(&gpu.device, &gpu.queue).unwrap(), "an idle frame uploaded a canceled composite");
    assert_eq!(finish_upload(&mut gpu, 1, &jobs[1], size, waiting), Ok(()), "a canceled composite held the budget");
}

#[test]
fn a_replacement_edit_gets_its_own_paint_retry_on_the_same_surface() {
    let Some(mut gpu) = Headless::for_required_tests() else { return };
    gpu.renderer.set_display_shift(DISPLAY_SHIFT);
    gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[((SIZE, SIZE), 0)], 1);
    let [first, _] = projected_programs(SIZE, [1.0, 0.0, 0.0]).unwrap();
    let [mut replacement, _] = projected_programs(SIZE, [0.0, 0.0, 1.0]).unwrap();
    replacement.set_surface_inputs(&Arc::new(primitives::plane(1.0, 1)), first.surface_grid().unwrap(), None).unwrap();
    draw(&mut gpu, 0, &replacement).unwrap();
    let expected = pixels(&gpu, 0, &replacement).unwrap();
    draw(&mut gpu, 0, &first).unwrap();
    assert!(pixels(&gpu, 0, &first).unwrap() != expected);

    gpu.renderer.set_asynchronous_compile(true);
    gpu.renderer.fail_next_gpu_attempts(1);
    assert_eq!(draw(&mut gpu, 0, &first).unwrap_err(), GPU_SURFACE_PENDING);
    gpu.renderer.retain_pending_composites(std::iter::once((0, &replacement)));
    gpu.renderer.fail_next_gpu_attempts(1);
    let result = draw(&mut gpu, 0, &replacement);

    finish_upload(&mut gpu, 0, &replacement, SIZE, result).unwrap();
    assert!(pixels(&gpu, 0, &replacement).unwrap() == expected);
}

#[test]
fn viewport_material_and_mask_keep_the_paint_retry_across_surface_uploads() {
    let Some(mut gpu) = Headless::for_required_tests() else { return };
    gpu.renderer.set_display_shift(DISPLAY_SHIFT);
    gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[((SIZE, SIZE), 0)], 1);
    let programs = projected_programs(SIZE, [0.9, 0.1, 0.1]).unwrap();
    for program in &programs {
        gpu.renderer.set_asynchronous_compile(false);
        draw(&mut gpu, 0, program).unwrap();
        let expected = pixels(&gpu, 0, program).unwrap();
        let whole = gpu.renderer.compositor.as_ref().unwrap().largest_paint_words;
        let original_texture = gpu.renderer.aux_texture(0).unwrap().clone();

        gpu.renderer.set_asynchronous_compile(true);
        gpu.renderer.fail_next_gpu_attempts(1);
        let result = draw(&mut gpu, 0, program);
        assert_eq!(result.as_ref().err().map(String::as_str), Some(GPU_SURFACE_PENDING), "recovering the evicted surface should span viewport calls");

        assert_eq!(finish_upload(&mut gpu, 0, program, SIZE, result), Ok(()));
        let reduced = gpu.renderer.compositor.as_ref().unwrap().largest_paint_words;
        let output = if program.is_mask_preview() { "mask" } else { "material" };
        eprintln!("{}: {output} paint window {whole} words, resumed {reduced} words", gpu.adapter_name);
        assert!(reduced > 0 && reduced <= whole / 2, "resumed paint used {reduced} words after {whole} failed");
        if program.is_mask_preview() {
            assert_ne!(gpu.renderer.aux_texture(0).unwrap(), &original_texture, "the retry reused the partially written mask");
        }
        assert!(pixels(&gpu, 0, program).unwrap() == expected, "the recovered output differs from the uninterrupted composite");

        draw(&mut gpu, 0, program).unwrap();
        assert_eq!(gpu.renderer.compositor.as_ref().unwrap().largest_paint_words, whole, "a fresh edit inherited the retry's budget");
    }

    // An independent mask can finish while the material is recovering its shared surface
    let [material, mask] = &programs;
    let mask_words = gpu.renderer.compositor.as_ref().unwrap().largest_paint_words;
    gpu.renderer.fail_next_gpu_attempts(1);
    assert_eq!(draw(&mut gpu, 0, material).unwrap_err(), GPU_SURFACE_PENDING);
    let result = draw(&mut gpu, 0, mask);
    assert_eq!(finish_upload(&mut gpu, 0, mask, SIZE, result), Ok(()));
    assert_eq!(gpu.renderer.compositor.as_ref().unwrap().largest_paint_words, mask_words, "the mask inherited the material's reduced window");

    // The material still reports a second allocation failure on the next frame
    gpu.renderer.fail_next_gpu_attempts(1);
    assert!(crate::gpu_memory::is_out_of_memory(&draw(&mut gpu, 0, material).unwrap_err()));
}
