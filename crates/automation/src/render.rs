//! Windowless renders of a session: the desktop app's per-frame GPU sync (`ui-egui/src/gpu.rs`)
//! and viewport shading (`ui-egui/src/viewport.rs`), done in one shot.

use std::collections::BTreeMap;
use std::sync::{Arc, Weak};

use rayon::prelude::*;
use texturecraft_engine::compose::{Composite, DisplayKind, ImageRes, all_tiles, tile_bytes};
use texturecraft_engine::core::AoMixing;
use texturecraft_engine::{Session, ViewMode};
use texturecraft_render::displace::trace_geometry;
use texturecraft_render::gpu_aux_view::AuxSource;
use texturecraft_render::gpu_composite::CompositeProgram;
use texturecraft_render::gpu_trace::GpuTracer;
use texturecraft_render::renderer::ViewportHeight;
use texturecraft_render::trace::{TraceDisplay, TraceScene, TraceSet, TraceSettings, Tracer};
use texturecraft_render::{Frame, Shade, ViewKind};

mod refused;

use refused::Refused;

/// A headless GPU device that remembers what it already holds of the session.
pub struct Gpu {
    h: texturecraft_render::headless::Headless,
    mesh_id: u64,
    sets: Vec<((u32, u32), usize)>,
    env: (String, Option<Weak<ImageRes>>),
    /// The GPU path tracer, created by the first [`Gpu::path_trace`].
    tracer: Option<GpuTracer>,
    /// Whether texture sets composite their layers on the GPU (the default); off, every set
    /// composites on the CPU
    gpu_compositing: bool,
    /// Per texture set, the material the GPU last composited or refused (None: neither yet)
    composited: Vec<Option<GpuComposite>>,
    /// Whether the GPU draws the mesh-map, image and ID-mask views: on a hardware adapter, also
    /// where its layer compositing is off (GL), unless compositing on the CPU was chosen
    gpu_views: bool,
}

mod gpu_composite;
use gpu_composite::GpuComposite;

impl Gpu {
    /// Errors when there is no GPU (or software) adapter.
    pub fn new() -> Result<Gpu, String> {
        let h = texturecraft_render::headless::Headless::new()?;

        // A software or GL adapter is no GPU to composite on: like the desktop app, the CPU does
        let info = h.device.adapter_info();
        let gpu_views = info.device_type != texturecraft_render::wgpu::DeviceType::Cpu;
        let gpu_compositing = gpu_views && info.backend != texturecraft_render::wgpu::Backend::Gl;
        Ok(Gpu { h, mesh_id: 0, sets: Vec::new(), env: Default::default(), tracer: None, gpu_compositing, composited: Vec::new(), gpu_views })
    }

    /// Composite layers on the GPU (the default on a hardware adapter) or on the CPU only.
    pub fn set_gpu_compositing(&mut self, on: bool) {
        self.gpu_views = on && self.h.device.adapter_info().device_type != texturecraft_render::wgpu::DeviceType::Cpu;
        if !self.gpu_views {
            self.h.renderer.release_aux_view_sources();
        }
        if on != self.gpu_compositing {
            self.gpu_compositing = on;
            self.composited.clear();
            self.sets.clear();
        }
    }

    #[cfg(test)]
    pub(super) fn fail_next_composite(&mut self) {
        self.set_gpu_compositing(true);
        self.h.renderer.fail_next_gpu_attempts(2);
    }

    pub fn adapter(&self) -> &str {
        &self.h.adapter_name
    }

    /// The widest texture side the device takes, in pixels: the largest render it can draw
    pub fn max_texture_side(&self) -> u32 {
        self.h.device.limits().max_texture_dimension_2d
    }

    /// Bring the GPU up to date with the session (mesh, texture sets, environment, dirty tiles).
    fn sync(&mut self, session: &mut Session) -> Result<(), String> {
        let headless = &mut self.h;
        let mut reupload = false;
        if self.mesh_id != session.mesh_id {
            headless.renderer.set_mesh_with_uv_view(&headless.device, &headless.queue, &session.mesh, session.mesh_id, session.uv_view_vertices().as_deref());
            self.mesh_id = session.mesh_id;
            self.sets.clear();
            reupload = true;
        }

        let sets: Vec<((u32, u32), usize)> = session.doc.project.texture_sets.iter().map(|set| (set.size(), set.material)).collect();
        if sets != self.sets {
            headless.renderer.set_texture_sets(&headless.device, &headless.queue, &sets, session.mesh.materials.len().max(1));
            self.sets = sets;
            reupload = true;
        }

        let display = &session.doc.project.display;
        let image = display.environment_resource().and_then(|name| session.images.get(name));
        if display.environment != self.env.0 || self.env.1.as_ref().map(Weak::as_ptr) != image.map(Arc::as_ptr) {
            headless.renderer.set_environment(&headless.device, &headless.queue, &display.environment, image.map(Arc::as_ref));
            self.env = (display.environment.clone(), image.map(Arc::downgrade));
        }

        // Uploaded view sources stay only while a view drawn from them is shown
        if !matches!(session.view, ViewMode::MeshMap(_) | ViewMode::Image) {
            headless.renderer.release_aux_view_sources();
        }

        // The GPU composites first, so the CPU never composites the tiles of a set it holds
        self.composited.resize(session.caches.len(), None);
        if reupload {
            self.composited.iter_mut().for_each(|composited| *composited = None);
        }
        let mut on_gpu = vec![false; session.caches.len()];
        for (ts, gpu) in on_gpu.iter_mut().enumerate() {
            let was_gpu = self.composited[ts].as_ref().is_some_and(|done| done.on_gpu);
            *gpu = self.gpu_compositing && composite_set(headless, session, ts, &mut self.composited[ts])?;
            if was_gpu && !*gpu {
                // Back on the CPU: every tile it has ready replaces the GPU's
                session.caches[ts].queue_ready_uploads();
            }
        }
        session.update_for_view_where(f64::INFINITY, || 0.0, Default::default(), |ts| !on_gpu.get(ts).copied().unwrap_or(false));

        for set_index in 0..session.caches.len() {
            let mut tiles = session.take_uploads(set_index);
            let Some(cache) = session.caches.get(set_index) else { continue };
            if reupload && !on_gpu[set_index] {
                tiles = all_tiles(cache.size.0, cache.size.1);
            }
            let empty = Default::default();
            let baked = session.doc.baked.get(&set_index).unwrap_or(&empty);
            let composite = &cache.composite;
            let ao_mixing = session.doc.project.texture_sets.get(set_index).map_or(AoMixing::Multiply, |set| set.ao_mixing);

            // Limit live converted pixels while retaining parallel conversion within each batch
            const UPLOAD_TILES_PER_BATCH: usize = 64;
            for batch in tiles.chunks(UPLOAD_TILES_PER_BATCH).filter(|_| !on_gpu[set_index]) {
                let bytes: Vec<_> = batch
                    .par_iter()
                    .flat_map_iter(|&(tile_x, tile_y)| DisplayKind::ALL.into_iter().map(move |kind| (kind, tile_x, tile_y)))
                    .map(|(kind, tile_x, tile_y)| (kind, tile_x, tile_y, tile_bytes(composite, baked, ao_mixing, kind, tile_x, tile_y)))
                    .collect();
                for (kind, tile_x, tile_y, pixels) in bytes {
                    headless.renderer.upload_tile(&headless.device, &headless.queue, set_index, kind, tile_x, tile_y, &pixels);
                }
            }

            // The aux texture behind the mesh-map and mask views (rebuilt every render)
            let shift = texturecraft_render::set_shift(cache.size, 0, headless.device.limits().max_texture_dimension_2d);
            let extent = texturecraft_render::aux_extent(cache.size, shift);
            let aux = match session.view {
                ViewMode::MeshMap(map) if self.gpu_views => {
                    let source = AuxSource::mesh_map(session.doc.baked.get(&set_index), map, &composite.block_scales);
                    headless.renderer.draw_aux_view(&headless.device, &headless.queue, set_index, &source)?;
                    None
                }
                ViewMode::MeshMap(map) => {
                    Some(texturecraft_render::mesh_maps::mesh_map_rgba(session.doc.baked.get(&set_index), map, extent, cache.size, &composite.block_scales))
                }
                ViewMode::Mask(id) if session.doc.project.locate(id).is_some_and(|(set, _, _)| set == set_index) => {
                    if self.gpu_compositing && composite_mask(headless, session, set_index, id)? { None } else { session.mask_view_rgba(id, extent) }
                }
                _ => None,
            };
            if let Some(rgba) = aux {
                headless.renderer.upload_aux(&headless.device, &headless.queue, set_index, extent, &rgba);
            }
        }
        Ok(())
    }

    /// Show the "Other..." view image on the sets this viewport draws: drawn on the GPU where
    /// layers composite there, else resampled on the CPU once per aux size.
    fn upload_view_image(&mut self, session: &Session, kind: ViewKind) -> Result<(), String> {
        let image = session.view_image.as_deref().and_then(|name| session.images.get(name));
        let mut sets_by_extent = BTreeMap::<(u32, u32), Vec<usize>>::new();
        let max_side = self.h.device.limits().max_texture_dimension_2d;
        for (index, set) in session.doc.project.texture_sets.iter().enumerate() {
            if set.visible && !matches!(kind, ViewKind::Uv { ts, .. } if ts != index) {
                if self.gpu_views {
                    if let Some(image) = image {
                        self.h.renderer.draw_aux_view(&self.h.device, &self.h.queue, index, &AuxSource::Image(image.clone()))?;
                    }
                    continue;
                }

                sets_by_extent
                    .entry(texturecraft_render::aux_extent(set.size(), texturecraft_render::set_shift(set.size(), 0, max_side)))
                    .or_default()
                    .push(index);
            }
        }

        for (extent, sets) in sets_by_extent {
            let Some(pixels) = session.image_view_rgba(extent) else { continue };
            for index in sets {
                self.h.renderer.upload_aux(&self.h.device, &self.h.queue, index, extent, &pixels);
            }
        }
        Ok(())
    }

    /// Render `s` with `kind` at `size` through `camera` on `background`; RGBA8 (sRGB) pixels.
    /// Errors when the GPU reports an error compositing or drawing a view (nothing is redone on
    /// the CPU).
    pub fn render(
        &mut self,
        s: &mut Session,
        kind: ViewKind,
        size: [u32; 2],
        camera: texturecraft_engine::geom::OrbitCamera,
        background: [[f32; 3]; 2],
    ) -> Result<(u32, u32, Vec<u8>), String> {
        self.sync(s)?;
        if s.view == ViewMode::Image {
            self.upload_view_image(s, kind)?;
        }

        let (view_shade, set_heights) = match kind {
            ViewKind::Scene => (shade_for_set(s, None), s.doc.project.texture_sets.iter().map(ViewportHeight::from).collect::<Vec<_>>()),
            ViewKind::Uv { .. } => (shade(s), Vec::new()),
        };
        let frame = Frame {
            view_id: 1,
            size,
            kind,
            camera,
            shade: Shade { background, ..view_shade },
            visible: s.doc.project.texture_sets.iter().map(|t| t.visible).collect(),
            overlay: Vec::new(),
        };

        self.h.renderer.submit_view_with_heights(&self.h.device, &self.h.queue, &frame, &set_heights);
        self.h.renderer.read_view(&self.h.device, &self.h.queue, frame.view_id).ok_or_else(|| "the GPU returned no image".to_string())
    }

    /// [`path_trace`] on the GPU (compute shaders); errors when the adapter or the scene does
    /// not allow it.
    pub fn path_trace(
        &mut self,
        s: &mut Session,
        size: [u32; 2],
        camera: texturecraft_engine::geom::OrbitCamera,
        samples: u32,
        settings: &TraceSettings,
        background: [[f32; 3]; 2],
    ) -> Result<(u32, u32, Vec<u8>), String> {
        self.sync(s)?;
        let (scene, display) = trace_inputs(s, background, false);
        let h = &self.h;
        let tracer = match &mut self.tracer {
            Some(t) => t,
            None => self.tracer.insert(GpuTracer::new(&h.device)?),
        };
        tracer.render(&h.device, &h.queue, &h.renderer, &scene, &camera, settings, &display, size, samples)
    }
}

/// The project the GPU compiles for the view: a soloed layer's isolated copy for the material,
/// the document's own for a mask (the desktop viewport's `view_project`)
fn view_project(session: &Session, mask_view: bool) -> std::borrow::Cow<'_, texturecraft_engine::core::Project> {
    let solo = session.solo.filter(|_| !mask_view);
    let soloed = solo.and_then(|solo| texturecraft_engine::compose::solo_project(&session.doc.project, solo.layer, solo.ignore_mask));
    soloed.map_or(std::borrow::Cow::Borrowed(&session.doc.project), std::borrow::Cow::Owned)
}

/// Composite texture set `ts` into its display textures on the GPU, as the desktop viewport does
/// (`SetCompositor::plan`), unless `composited` says they already hold this material. False when
/// the set composites on the CPU: padding across UV seams, no covered texels or a layer stack the
/// GPU compositor does not support. A GPU error (after the renderer's one retry when memory ran
/// out) is returned: the set is not composited on the CPU instead.
fn composite_set(h: &mut texturecraft_render::headless::Headless, session: &Session, ts: usize, composited: &mut Option<GpuComposite>) -> Result<bool, String> {
    let Some(cache) = session.caches.get(ts) else { return Ok(false) };
    let display = &session.doc.project.display;
    let image = display.environment_resource().and_then(|name| session.images.get(name)).map_or(0, |image| Arc::as_ptr(image) as usize);
    let current = |lit: bool, on_gpu: bool| GpuComposite {
        mesh: session.mesh_id,
        revision: cache.material_revision,
        size: cache.size,
        environment: lit.then(|| (display.environment.clone(), image, display.env_rotation)),
        on_gpu,
    };
    if let Some(done) = composited.as_ref().filter(|done| **done == current(done.environment.is_some(), done.on_gpu)) {
        return Ok(done.on_gpu);
    }

    match composite_program(h, session, ts) {
        Ok(lit) => {
            *composited = Some(current(lit, true));
            Ok(true)
        }
        Err(Refused::Cpu) => {
            *composited = Some(current(false, false));
            Ok(false)
        }
        Err(Refused::Device(error)) => {
            *composited = None;
            Err(format!("{error} (compositing layers for texture set {})", ts + 1))
        }
    }
}

/// Compile texture set `ts`'s layers for the GPU and composite them; whether the program reads
/// the environment, or why the GPU did not
fn composite_program(h: &mut texturecraft_render::headless::Headless, session: &Session, ts: usize) -> Result<bool, Refused> {
    let cache = session.caches.get(ts).ok_or(Refused::Cpu)?;
    let padding = cache.dilation.mixed_coverage();
    if cache.dilation.needs_seam_padding() || (!cache.dilation.fully_covered() && padding.is_none()) {
        return Err(Refused::Cpu);
    }

    let project = view_project(session, false);
    let mut program = CompositeProgram::try_compile_region(&project, &session.doc.pixels, ts, None).map_err(|_| Refused::Cpu)?;
    if let Some(padding) = padding {
        program.set_coverage(padding, texturecraft_engine::session::DISPLAY_PADDING);
    }
    program.set_surface_inputs(&session.mesh, &cache.gbuf, session.doc.baked.get(&ts)).map_err(|_| Refused::Cpu)?;
    program.set_tile_images(&session.images);
    h.renderer.composite_on_gpu(&h.device, &h.queue, ts, &program).map_err(Refused::of)?;
    Ok(program.environment().is_some())
}

/// Composite the mask view of `layer` on texture set `ts` into its aux texture on the GPU; false
/// when the mask composites on the CPU, the GPU's error when it reported one.
fn composite_mask(
    h: &mut texturecraft_render::headless::Headless,
    session: &Session,
    ts: usize,
    layer: texturecraft_engine::core::LayerId,
) -> Result<bool, String> {
    let Some(cache) = session.caches.get(ts) else { return Ok(false) };
    let project = view_project(session, true);
    let Ok(mut program) = CompositeProgram::try_compile_mask_preview(&project, &session.doc.pixels, ts, layer, None, None) else { return Ok(false) };
    if program.set_surface_inputs(&session.mesh, &cache.gbuf, session.doc.baked.get(&ts)).is_err() {
        return Ok(false);
    }

    program.set_tile_images(&session.images);
    match h.renderer.composite_on_gpu(&h.device, &h.queue, ts, &program).map_err(Refused::of) {
        Ok(()) => Ok(true),
        Err(Refused::Cpu) => Ok(false),
        Err(Refused::Device(error)) => Err(format!("{error} (drawing the mask view for texture set {})", ts + 1)),
    }
}

/// The session's 3D view as the path tracers see it, and how Rendering mode shows it (denoised, on `background`).
fn trace_inputs(session: &mut Session, background: [[f32; 3]; 2], cpu_shading: bool) -> (TraceScene, TraceDisplay) {
    // GPU shading samples the renderer's textures, but displacement reads host height tiles
    let needs_pixels = cpu_shading || session.doc.project.display.displacement;
    if needs_pixels {
        session.update();
    }

    let sets: Vec<TraceSet> = session
        .doc
        .project
        .texture_sets
        .iter()
        .zip(&session.caches)
        .map(|(texture_set, cache)| TraceSet {
            material: texture_set.material,
            composite: if needs_pixels { cache.composite.clone() } else { Composite::with_size(&[], cache.size.0, cache.size.1) },
            height_strength: texture_set.atlas_height_strength(),
            height_y_factor: texture_set.atlas_height_y_factor(),
            height_in_normal: texture_set.height_in_normal(),
            height_to_normal: texture_set.height_to_normal,
        })
        .collect();
    let display = &session.doc.project.display;
    let env_image = display.environment_resource().and_then(|n| session.images.get(n));
    let (mesh, bvh) = trace_geometry(&session.mesh, &session.bvh, &sets, display);
    let scene = TraceScene::for_display(mesh, bvh, sets, display, env_image.map(|i| i.as_ref()));
    (scene, TraceDisplay { denoise: true, background, ..TraceDisplay::from_display(display) })
}

/// A progressive CPU path trace of the session's 3D view (the app's Rendering mode), finished
/// after `samples` passes and denoised; RGBA8 (sRGB) pixels.
pub fn path_trace(
    s: &mut Session,
    size: [u32; 2],
    camera: texturecraft_engine::geom::OrbitCamera,
    samples: u32,
    settings: &TraceSettings,
    background: [[f32; 3]; 2],
) -> Result<(u32, u32, Vec<u8>), String> {
    let mut tracer = Tracer::try_new(size[0], size[1])?;
    let (scene, display) = trace_inputs(s, background, true);
    for _ in 0..samples {
        tracer.pass(&scene, &camera, settings);
    }

    drop(scene);
    let rgba = tracer.try_rgba8(&display).map_err(|error| format!("Not enough memory to resolve the CPU render: {error}"))?;

    Ok((tracer.width, tracer.height, rgba))
}

/// How the viewport shades the session (the app's `viewport::shade`).
pub fn shade(s: &Session) -> Shade {
    shade_for_set(s, Some(s.ts()))
}

fn shade_for_set(s: &Session, texture_set: Option<usize>) -> Shade {
    let (view_mode, channel) = match s.view {
        ViewMode::Material => (0, 0),
        ViewMode::Channel(c) => (1, c.index() as u32),
        ViewMode::MeshMap(_) | ViewMode::Mask(_) | ViewMode::Image => (2, 0),
        ViewMode::UvChecker => (3, 0),
        ViewMode::NormalHeightMesh => (4, 0),
    };
    let active_set = texture_set.and_then(|index| s.doc.project.texture_sets.get(index));

    Shade {
        height_strength: active_set.map_or(1.0, |t| t.atlas_height_strength()),
        height_y_factor: active_set.map_or(1.0, |t| t.atlas_height_y_factor()),
        height_in_normal: active_set.is_none_or(|t| t.height_in_normal()),
        height_to_normal: active_set.map_or_else(Default::default, |t| t.height_to_normal),
        view_mode,
        channel,

        // Only the 2D view uses this default
        wireframe: true,
        ..Shade::from_project(&s.doc.project)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use texturecraft_engine::execute;
    use texturecraft_render::headless::TestGpuTurn;

    /// A 64×32 Radiance `.hdr` (flat RGBE scanlines): a hot orange sky over a dim blue ground.
    fn sky_hdr() -> Vec<u8> {
        let rgbe = |c: [f32; 3]| {
            let e = c.iter().copied().fold(0.0f32, f32::max).log2().floor() as i32 + 1;
            let k = 256.0 / 2f32.powi(e);
            [(c[0] * k) as u8, (c[1] * k) as u8, (c[2] * k) as u8, (e + 128) as u8]
        };
        let mut out = b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 32 +X 64\n".to_vec();
        for y in 0..32 {
            let px = rgbe(if y < 16 { [12.0, 4.0, 1.0] } else { [0.02, 0.05, 0.2] });
            out.extend((0..64).flat_map(|_| px));
        }
        out
    }

    /// A headless render composites the layers on the GPU, leaving every CPU tile dirty, and
    /// shows what the CPU route shows
    #[test]
    fn headless_renders_composite_layers_on_the_gpu() {
        let mesh = texturecraft_engine::geom::primitives::material_ball().unwrap();
        let mut session = Session::new_project("Test", mesh, "builtin:material_ball", None, 128).unwrap();
        session.doc.project.display.taa = false;
        execute(&mut session, "layer.add.fill", &json!({"color": [0.75, 0.42, 0.23], "roughness": 0.3, "metallic": 0.4})).unwrap();
        let Some(headless) = texturecraft_render::headless::Headless::for_required_tests() else { return };
        let mut gpu = Gpu {
            h: headless,
            mesh_id: 0,
            sets: Vec::new(),
            env: Default::default(),
            tracer: None,
            gpu_compositing: true,
            composited: Vec::new(),
            gpu_views: true,
        };

        let camera = session.camera;
        let (_, _, on_gpu) = gpu.render(&mut session, ViewKind::Scene, [96, 64], camera, texturecraft_render::DEFAULT_BACKGROUND).unwrap();
        assert!(!session.caches[0].dirty.is_empty(), "the CPU composited no tile of the set");

        gpu.set_gpu_compositing(false);
        let (_, _, on_cpu) = gpu.render(&mut session, ViewKind::Scene, [96, 64], camera, texturecraft_render::DEFAULT_BACKGROUND).unwrap();
        assert!(session.caches[0].dirty.is_empty(), "the CPU route composites every tile");
        let worst = on_gpu.iter().zip(&on_cpu).map(|(gpu, cpu)| gpu.abs_diff(*cpu)).max().unwrap_or(0);
        assert!(worst <= 3, "the GPU render differs from the CPU's by {worst} levels");
        assert!(on_gpu.chunks(4).any(|pixel| pixel[0] > pixel[2] + 40), "the orange fill shows");
    }

    #[test]
    fn headless_scene_keeps_each_sets_height_when_selection_changes() {
        let Some(headless) = texturecraft_render::headless::Headless::for_required_tests() else { return };
        let mesh = texturecraft_engine::geom::primitives::material_ball().unwrap();
        let mut session = Session::new_project("Test", mesh, "builtin:material_ball", None, 128).unwrap();
        session.doc.project.display.taa = false;
        session.doc.project.display.displacement = true;
        execute(&mut session, "textureSet.select", &json!({"ts": 0})).unwrap();
        execute(&mut session, "layer.add.fill", &json!({"height": 0.5})).unwrap();
        execute(&mut session, "textureSet.settings", &json!({"ts": 0, "heightStrength": 1.0})).unwrap();
        execute(&mut session, "textureSet.settings", &json!({"ts": 1, "heightStrength": 0.0})).unwrap();
        let mut gpu = Gpu {
            h: headless,
            mesh_id: 0,
            sets: Vec::new(),
            env: Default::default(),
            tracer: None,
            gpu_compositing: false,
            composited: Vec::new(),
            gpu_views: false,
        };
        let camera = session.camera;
        let mut render = |session: &mut Session| gpu.render(session, ViewKind::Scene, [160, 120], camera, texturecraft_render::DEFAULT_BACKGROUND).unwrap().2;

        let first_selected = render(&mut session);
        execute(&mut session, "textureSet.select", &json!({"ts": 1})).unwrap();
        let second_selected = render(&mut session);

        let worst = first_selected.iter().zip(&second_selected).map(|(first, second)| first.abs_diff(*second)).max().unwrap();
        assert!(worst <= 1, "selecting the pedestal must not remove the ball's displacement, but pixels differ by {worst} levels");

        execute(&mut session, "textureSet.settings", &json!({"ts": 0, "heightStrength": 0.0})).unwrap();
        let flattened = render(&mut session);
        assert!(flattened.iter().zip(&second_selected).any(|(flat, raised)| flat.abs_diff(*raised) > 1), "editing the unselected ball changes the scene");
    }

    /// Tiling: a set whose UV coverage exceeds the device's storage binding composites on the
    /// GPU in row bands (no CPU tile), with the Base Color a device holding it whole composites
    #[test]
    fn a_set_larger_than_a_gpu_binding_renders_on_the_gpu_in_bands() {
        if texturecraft_render::headless::Headless::for_required_tests().is_none() {
            return;
        }

        // UVs inset in the tile, so the set has uncovered texels and composites with UV padding
        let mut mesh = texturecraft_engine::geom::primitives::plane(2.0, 1);
        for uv in &mut mesh.uvs {
            *uv = *uv * 0.5 + texturecraft_engine::geom::glam::Vec2::splat(0.25);
        }
        let mut session = Session::new_project("Test", mesh, "plane", None, 1024).unwrap();
        session.doc.project.display.taa = false;
        execute(&mut session, "layer.add.fill", &json!({"color": [0.75, 0.42, 0.23], "roughness": 0.3, "metallic": 0.4})).unwrap();

        // 1024 rows of 32 coverage words (128 KiB) on a device binding 40 KiB per storage buffer
        let mut render = |binding: Option<u64>| {
            let limits = |adapter: &texturecraft_render::wgpu::Adapter| {
                let limits = texturecraft_render::device_limits(adapter);
                texturecraft_render::wgpu::Limits { max_storage_buffer_binding_size: binding.unwrap_or(limits.max_storage_buffer_binding_size), ..limits }
            };
            let headless = texturecraft_render::headless::Headless::for_tests_with_limits(limits).expect("create the capped device on the available adapter");
            let mut gpu = Gpu {
                h: headless,
                mesh_id: 0,
                sets: Vec::new(),
                env: Default::default(),
                tracer: None,
                gpu_compositing: true,
                composited: Vec::new(),
                gpu_views: true,
            };
            let camera = session.camera;
            gpu.render(&mut session, ViewKind::Scene, [96, 64], camera, texturecraft_render::DEFAULT_BACKGROUND).unwrap();
            assert!(gpu.composited[0].as_ref().is_some_and(|done| done.on_gpu), "the GPU refused the set");
            assert!(!session.caches[0].dirty.is_empty(), "the CPU composited the set");
            let texture = gpu.h.renderer.display_textures()[0][0];
            texturecraft_render::readback::Readback::blocking(&gpu.h.device, &gpu.h.queue, texture).expect("read the composited texture").2
        };
        let banded = render(Some(40 << 10));
        let whole = render(None);

        assert!(banded.len() >= 1024 * 1024 * 4, "the set's Base Color was not composited");
        let differing = banded.iter().zip(&whole).filter(|(banded, whole)| banded != whole).count();
        assert_eq!(differing, 0, "the banded Base Color differs from the whole set's");
    }

    /// A GPU error that outlasts the renderer's one retry fails the render with that error; the
    /// CPU does not composite the set instead
    #[test]
    fn a_gpu_composite_error_fails_the_render_without_a_cpu_composite() {
        let mesh = texturecraft_engine::geom::primitives::plane(2.0, 1);
        let mut session = Session::new_project("Test", mesh, "plane", None, 128).unwrap();
        execute(&mut session, "layer.add.fill", &json!({"color": [0.75, 0.42, 0.23]})).unwrap();
        let Some(headless) = texturecraft_render::headless::Headless::for_required_tests() else { return };
        let mut gpu = Gpu {
            h: headless,
            mesh_id: 0,
            sets: Vec::new(),
            env: Default::default(),
            tracer: None,
            gpu_compositing: true,
            composited: Vec::new(),
            gpu_views: true,
        };
        gpu.h.renderer.fail_next_gpu_attempts(2);

        let camera = session.camera;
        let result = gpu.render(&mut session, ViewKind::Scene, [32, 32], camera, texturecraft_render::DEFAULT_BACKGROUND);

        let error = result.err().unwrap_or_default();
        assert!(error.contains("Not enough GPU memory"), "{error}");
        assert!(!session.caches[0].dirty.is_empty(), "the CPU composited no tile of the set");
    }

    /// The GPU draws the "Other..." image view and a color selection's ID mask image as the CPU
    /// resamples them (`Session::image_view_rgba`, `Session::id_mask_view_rgba`)
    #[test]
    fn the_gpu_draws_the_image_and_id_mask_views_as_the_cpu_resamples_them() {
        let mesh = texturecraft_engine::geom::primitives::plane(2.0, 1);
        let mut session = Session::new_project("Test", mesh, "plane", None, 128).unwrap();
        let Some(mut h) = texturecraft_render::headless::Headless::for_required_tests() else { return };
        let size = session.caches[0].size;
        h.renderer.set_texture_sets(&h.device, &h.queue, &[(size, 0)], 1);
        let extent = texturecraft_render::aux_extent(size, 0);

        // Odd sizes and HDR values, so bilinear weights and clamping both matter
        let texels = |width: u32, height: u32| (0..width * height).map(|i| [(i % 5) as f32 * 0.4, (i % 3) as f32 * 0.35, (i % 7) as f32 / 7.0, 1.0]).collect();
        let image = Arc::new(ImageRes::new(5, 3, texels(5, 3), false));
        session.images.insert("view".into(), image.clone());
        session.view_image = Some("view".into());
        execute(&mut session, "layer.add.fill", &json!({"color": [0.9, 0.1, 0.1]})).unwrap();
        let effect =
            execute(&mut session, "mask.add.colorSelection", &json!({"color": [0.0, 0.0, 1.0], "tolerance": 0.05})).unwrap()["effect"].as_u64().unwrap();
        let effect = texturecraft_engine::core::LayerId(effect);
        let id = Arc::new(ImageRes::new(7, 5, texels(7, 5), false));
        session.images.insert("id".into(), id.clone());
        execute(&mut session, "effect.set", &json!({"effect": effect.0, "idMap": "id"})).unwrap();

        let views =
            [(AuxSource::Image(image), session.image_view_rgba(extent).unwrap()), (AuxSource::IdMask(id), session.id_mask_view_rgba(effect, extent).unwrap())];
        for (source, cpu) in views {
            h.renderer.draw_aux_view(&h.device, &h.queue, 0, &source).unwrap();
            let (width, height, gpu) = texturecraft_render::readback::Readback::blocking(&h.device, &h.queue, h.renderer.aux_texture(0).unwrap()).unwrap();

            assert_eq!((width, height), extent);
            let worst = gpu.iter().zip(&cpu).map(|(gpu, cpu)| gpu.abs_diff(*cpu)).max().unwrap_or(0);
            assert!(worst <= 1, "{source:?}: GPU and CPU views differ by {worst} levels");
        }
    }

    #[test]
    fn renders_with_an_imported_hdr_environment() {
        let mesh = texturecraft_engine::geom::primitives::material_ball().unwrap();
        let mut s = Session::new_project("t", mesh, "builtin:material_ball", None, 256).unwrap();
        let name = s.import_resource_bytes("sky.hdr", sky_hdr()).unwrap();

        assert!(s.images[&name].rgba[0][0] > 10.0, "the decoder keeps HDR values");
        let _turn = TestGpuTurn::take();
        let Ok(mut gpu) = Gpu::new() else {
            eprintln!("skipping: no GPU adapter");
            return;
        };

        let cam = s.camera;
        let (_, _, base) = gpu.render(&mut s, ViewKind::Scene, [160, 120], cam, texturecraft_render::DEFAULT_BACKGROUND).unwrap();
        execute(&mut s, "display.set", &json!({"environment": format!("resource:{name}"), "specGloss": true, "parallax": true})).unwrap();
        let (_, _, lit) = gpu.render(&mut s, ViewKind::Scene, [160, 120], cam, texturecraft_render::DEFAULT_BACKGROUND).unwrap();

        assert_ne!(base, lit, "the HDR environment changes the render");
        let warm = |px: &[u8]| px.chunks(4).map(|p| p[0] as f32 - p[2] as f32).sum::<f32>();

        assert!(warm(&lit) > warm(&base), "the orange sky warms the image");
    }

    #[test]
    fn removing_the_imported_environment_restores_the_builtin_lighting() {
        let mut session =
            Session::new_project("Test", texturecraft_engine::geom::primitives::material_ball().unwrap(), "builtin:material_ball", None, 128).unwrap();
        session.doc.project.display.taa = false;
        let name = session.import_resource_bytes("sky.hdr", sky_hdr()).unwrap();
        let _turn = TestGpuTurn::take();
        let Ok(mut gpu) = Gpu::new() else {
            eprintln!("skipping: no GPU adapter");
            return;
        };

        let camera = session.camera;
        let draw =
            |gpu: &mut Gpu, session: &mut Session| gpu.render(session, ViewKind::Scene, [96, 64], camera, texturecraft_render::DEFAULT_BACKGROUND).unwrap().2;
        let builtin = draw(&mut gpu, &mut session);
        execute(&mut session, "display.set", &json!({"environment": format!("resource:{name}")})).unwrap();
        let lit = draw(&mut gpu, &mut session);

        assert!(lit != builtin);

        execute(&mut session, "resource.remove", &json!({"name": name})).unwrap();

        assert!(draw(&mut gpu, &mut session) == builtin, "a missing resource uses the default studio");
        let restored = session.import_resource_bytes("sky.hdr", sky_hdr()).unwrap();

        assert_eq!(restored, name);
        assert!(draw(&mut gpu, &mut session) == lit, "the same name can acquire an image again");
    }

    #[test]
    fn the_uv_image_view_uploads_only_the_drawn_texture_set() {
        let mut mesh = texturecraft_engine::geom::primitives::plane(2.0, 1);
        mesh.append(&texturecraft_engine::geom::primitives::plane(2.0, 1)).unwrap();
        let mut session = Session::new_project("Test", mesh, "two-planes", None, 128).unwrap();

        assert_eq!(session.caches.len(), 2);

        session.images.insert("red".into(), Arc::new(ImageRes::new(1, 1, vec![[1.0, 0.0, 0.0, 1.0]], true)));
        execute(&mut session, "viewport.view", &json!({"mode": "image", "image": "red"})).unwrap();
        let camera = session.camera;
        let uv = |ts| ViewKind::Uv { ts, zoom: 1.0, pan: [0.0, 0.0], rotation: 0.0 };
        let _turn = TestGpuTurn::take();
        let Ok(mut gpu) = Gpu::new() else {
            eprintln!("skipping: no GPU adapter");
            return;
        };

        let (_, _, first) = gpu.render(&mut session, uv(0), [128, 128], camera, texturecraft_render::DEFAULT_BACKGROUND).unwrap();

        assert_eq!(gpu.h.renderer.aux_extent(0), Some((128, 128)));
        assert_eq!(gpu.h.renderer.aux_extent(1), Some((1, 1)), "the other set keeps its placeholder");

        assert!(first.as_chunks::<4>().0.iter().any(|pixel| pixel[0] > 200 && pixel[1] < 20));

        let (_, _, second) = gpu.render(&mut session, uv(1), [128, 128], camera, texturecraft_render::DEFAULT_BACKGROUND).unwrap();

        assert!(second.as_chunks::<4>().0.iter().any(|pixel| pixel[0] > 200 && pixel[1] < 20));
        assert_eq!(gpu.h.renderer.aux_extent(1), Some((128, 128)));
    }

    #[test]
    fn gpu_trace_only_composites_cpu_tiles_for_displacement() {
        let mesh = texturecraft_engine::geom::primitives::plane(1.0, 2);
        let mut session = Session::new_project("Trace", mesh, "builtin:plane", None, 256).unwrap();
        execute(&mut session, "layer.add.fill", &json!({"color": [0.9, 0.2, 0.1]})).unwrap();
        session.doc.project.display.displacement = false;
        let dirty = session.caches[0].dirty.len();
        assert!(dirty > 0);

        let (scene, _) = trace_inputs(&mut session, texturecraft_render::DEFAULT_BACKGROUND, false);
        let bytes: usize = scene.sets[0].composite.channels.values().map(|image| image.bytes()).sum();
        eprintln!("undisplaced trace: dirty tiles {dirty} -> {}, channel bytes in scene {bytes}", session.caches[0].dirty.len());

        assert_eq!(session.caches[0].dirty.len(), dirty);
        assert!(scene.sets[0].composite.channels.is_empty());
        assert!(Arc::ptr_eq(&scene.mesh, &session.mesh));

        session.doc.project.display.displacement = true;
        let (scene, _) = trace_inputs(&mut session, texturecraft_render::DEFAULT_BACKGROUND, false);

        assert!(session.caches[0].dirty.is_empty());
        assert!(!scene.sets[0].composite.channels.is_empty());
    }

    #[test]
    fn gpu_path_trace_matches_the_cpu_on_the_material_ball() {
        let mesh = texturecraft_engine::geom::primitives::material_ball().unwrap();
        let mut s = Session::new_project("t", mesh, "builtin:material_ball", None, 256).unwrap();
        execute(&mut s, "layer.add.fill", &json!({"color": [0.75, 0.42, 0.23], "roughness": 0.3, "metallic": 0.4})).unwrap();
        let _turn = TestGpuTurn::take();
        let Ok(mut gpu) = Gpu::new() else {
            eprintln!("skipping: no GPU adapter");
            return;
        };

        let (cam, settings, size) = (s.camera, TraceSettings { bounces: 4 }, [64, 48]);
        let g = match gpu.path_trace(&mut s, size, cam, 384, &settings, texturecraft_render::DEFAULT_BACKGROUND) {
            Ok((_, _, px)) => px,
            Err(e) => {
                eprintln!("skipping: {e}");
                return;
            }
        };
        let (_, _, c) = path_trace(&mut s, size, cam, 384, &settings, texturecraft_render::DEFAULT_BACKGROUND).unwrap();

        // Block averages absorb the expected variation between individual traced samples
        let lum = |img: &[u8], x: usize, y: usize| {
            let p = &img[(y * 64 + x) * 4..(y * 64 + x) * 4 + 3];
            0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32
        };
        let block = |img: &[u8], bx: usize, by: usize| (0..64).map(|i| lum(img, bx * 8 + i % 8, by * 8 + i / 8)).sum::<f32>() / 64.0;
        let worst = (0..6).flat_map(|by| (0..8).map(move |bx| (bx, by))).map(|(bx, by)| (block(&g, bx, by) - block(&c, bx, by)).abs()).fold(0.0, f32::max);

        assert!(worst < 4.0, "worst block differs by {worst} levels");
        assert!(g.chunks(4).any(|p| p[0] > p[2] + 40), "the orange fill shows");
    }

    #[test]
    fn uv_tile_atlas_renders_tiles_side_by_side() {
        let mesh = texturecraft_engine::geom::primitives::udim_plane().unwrap();
        let mut s = Session::new_project("t", mesh, "builtin:udim_plane", None, 128).unwrap();
        execute(&mut s, "tool.material", &json!({"channel": "baseColor", "color": [1.0, 0.0, 0.0]})).unwrap();
        execute(&mut s, "tool.brush", &json!({"size": 10, "hardness": 100})).unwrap();

        // Atlas UV 0.75 is the middle of tile 1002
        execute(&mut s, "tool.strokeUv", &json!({"points": [[0.75, 0.5]]})).unwrap();
        let _turn = TestGpuTurn::take();
        let Ok(mut gpu) = Gpu::new() else {
            eprintln!("skipping: no GPU adapter");
            return;
        };

        let cam = s.camera;

        // A 2:1 atlas fills a 2:1 view's middle 92%: tile 1001 left of center, 1002 right
        let (w, _, px) = gpu
            .render(&mut s, ViewKind::Uv { ts: 0, zoom: 1.0, pan: [0.0, 0.0], rotation: 0.0 }, [200, 100], cam, texturecraft_render::DEFAULT_BACKGROUND)
            .unwrap();
        let at = |x: u32, y: u32| px.get(((y * w + x) * 4) as usize..((y * w + x) * 4 + 3) as usize).unwrap().to_vec();
        let red = |p: &[u8]| i32::from(p[0]) - i32::from(p[1]) > 60;
        let (left, right) = (at(77, 50), at(123, 50));

        assert!(red(&right), "tile 1002 shows the stroke: {right:?}");
        assert!(!red(&left), "tile 1001 does not: {left:?}");
        let (_, _, scene) = gpu.render(&mut s, ViewKind::Scene, [160, 120], cam, texturecraft_render::DEFAULT_BACKGROUND).unwrap();

        assert!(scene.chunks(4).any(red), "the 3D view samples the atlas");
    }
}
