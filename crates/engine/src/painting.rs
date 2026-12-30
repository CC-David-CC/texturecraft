//! Interactive painting on the session: strokes (begin / continue / end / cancel), polygon fill
//! and the material picker. The UI, CLI and agents all go through these.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use texturecraft_compose::{MaskGray, PaintTarget};
use texturecraft_core::{BlendMode, Channel, Effect, EffectKind, LayerId, LayerKind, Mask, MaskBackground, Source};
use texturecraft_geom::glam::Vec2;
use texturecraft_paint::{
    CommitSource, PickCtx, Pickup, PickupMode, RasterCtx, Shape, Staging, Stamp, Stroke, StrokeCanvas, SurfaceHit, commit_layer, commit_mask, pick,
    pick_filtered,
};
use texturecraft_texel::{TILE, TILE_AREA};

use crate::brush_device::{BrushTiles, DeviceStroke, DeviceStrokePreview, ProjectedTiles};
use crate::path_tool::SurfaceSample;
use crate::session::{
    ActiveStroke, CloneFrom, DisplayStrokeEnd, QUICK_MASK_STROKE_LABEL, ReleasedDab, Session, StackTarget, Tool, history_label, next_mesh_id, stroke_template,
};
use crate::stroke_replay::{PaintPlacement, RecordedPaint, StrokeReplays, WorldPaint, record_sample, record_uv_dabs};
use crate::uv_stroke_state::UvStrokeState;
use crate::uv_symmetry::UvMirror;
use crate::{EngineError, Result};

mod released_paint;
pub use released_paint::{PreparePaint, PreparedPaint};

/// The brush size (as in `BrushSettings::size`) at which a brush material's pattern has its natural size; a smaller brush makes the pattern smaller in proportion
pub const BRUSH_PATTERN_SIZE: f32 = 0.1;

/// Limit CPU-side storage for projected color to one readback batch.
const PROJECTION_READBACK_BATCH: usize = 128;

fn clone_view_offset(layout: &texturecraft_core::BlockScales, source: [f32; 2], offset: [f32; 2]) -> [f32; 2] {
    let target = [source[0] - offset[0], source[1] - offset[1]];
    let source = layout.view_uv(source, source);
    let target = layout.view_uv(target, target);
    [source[0] - target[0], source[1] - target[1]]
}

impl Session {
    pub fn pick(&self, screen: Vec2, viewport: Vec2) -> Option<SurfaceHit> {
        let ctx = PickCtx { mesh: &self.mesh, bvh: &self.bvh, camera: &self.camera, viewport };
        let sets = &self.doc.project.texture_sets;
        if sets.iter().all(|set| set.visible) {
            pick(&ctx, screen)
        } else {
            pick_filtered(&ctx, screen, &|triangle| {
                let material = self.mesh.material_of(triangle as usize).unwrap_or(0);
                sets.iter().rfind(|set| set.material == material).is_none_or(|set| set.visible)
            })
        }
    }

    /// The texture set that paints mesh material `material` (a [`SurfaceHit::material`])
    pub fn texture_set_of_material(&self, material: usize) -> Option<usize> {
        self.doc.project.texture_sets.iter().rposition(|t| t.material == material)
    }

    /// The texture set of the surface under viewport pixel `screen`
    pub fn texture_set_at(&self, screen: Vec2, viewport: Vec2) -> Option<usize> {
        self.pick(screen, viewport).and_then(|hit| self.texture_set_of_material(hit.material))
    }

    /// Resolve what a stroke on the selected layer paints into, creating the mask paint effect
    /// when painting a mask. Must run inside the stroke's history snapshot.
    fn paint_target(&mut self) -> Result<PaintTarget> {
        let id = self.selected_layer().ok_or_else(|| EngineError::Other("select a layer to paint on".into()))?;

        // Painting an instance paints its source unless its own mask overrides the mask
        let p = &self.doc.project;
        let id = if self.target == StackTarget::Mask { p.mask_owner(id) } else { p.content_layer(id).map_or(id, |l| l.id) };
        match self.target {
            StackTarget::Content => {
                let l = self.doc.project.layer(id)?;
                if matches!(l.kind, LayerKind::Paint) {
                    Ok(PaintTarget::Layer(id))
                } else {
                    Err(EngineError::Other(format!("\"{}\" is a {} layer: paint on a paint layer or on its mask", l.name, l.kind.name())))
                }
            }
            StackTarget::Effect(e) => match self.doc.project.effect(e) {
                // Content paint effects hold channel pixels like a paint layer
                Some((owner, eff)) if matches!(eff.kind, EffectKind::Paint) => {
                    let content = self.doc.project.layer(owner)?.content_effects.iter().any(|x| x.id == e);
                    Ok(if content { PaintTarget::Layer(e) } else { PaintTarget::Mask(e) })
                }

                // Path sublayers are painted only from their stored paths
                Some((owner, eff)) if matches!(eff.kind, EffectKind::Path(_)) && self.painting_paths => {
                    let content = self.doc.project.layer(owner)?.content_effects.iter().any(|x| x.id == e);
                    Ok(if content { PaintTarget::Layer(e) } else { PaintTarget::Mask(e) })
                }
                Some((_, eff)) if matches!(eff.kind, EffectKind::Path(_)) => {
                    Err(EngineError::Other("a path sublayer holds paths only: edit them with the Path tool, or paint on a paint sublayer".into()))
                }

                // Paint below a selected non-paint effect so new paint passes through it
                Some((owner, _)) => self.paint_target_below(owner, e),
                None => Err(EngineError::Other("the selected effect is not a paint effect".into())),
            },
            StackTarget::Mask => {
                let project = &mut self.doc.project;
                if let Some(top) = project.layer(id)?.mask.as_ref().and_then(|mask| mask.effects.last()).filter(|e| matches!(e.kind, EffectKind::Paint)) {
                    return Ok(PaintTarget::Mask(top.id));
                }

                let eid = project.alloc_id();
                let mask = project.layer_mut(id)?.mask.get_or_insert_with(|| Mask::new(MaskBackground::Black));
                mask.effects.push(Effect::new(eid, EffectKind::Paint));
                Ok(PaintTarget::Mask(eid))
            }
        }
    }

    /// Whether the stroke the selection starts paints a mask (the layer's mask, or a paint or
    /// filter sublayer inside it).
    fn paints_mask(&self) -> bool {
        match self.target {
            StackTarget::Content => false,
            StackTarget::Mask => true,
            StackTarget::Effect(effect) => {
                let project = &self.doc.project;
                project.effect(effect).and_then(|(owner, _)| project.layers.get(&owner)).is_some_and(|l| !l.content_effects.iter().any(|e| e.id == effect))
            }
        }
    }

    /// What a stroke paints while non-paint effect `effect` of layer `owner` is selected: the
    /// nearest paint effect below it in the same stack, else the paint layer's own pixels (for
    /// content) or a new paint effect inserted just below it (for a mask).
    fn paint_target_below(&mut self, owner: LayerId, effect: LayerId) -> Result<PaintTarget> {
        let eid = self.doc.project.alloc_id();
        let layer = self.doc.project.layer_mut(owner)?;
        let below = |effects: &[Effect], at: usize| effects.get(..at).and_then(|b| b.iter().rev().find(|x| matches!(x.kind, EffectKind::Paint))).map(|x| x.id);
        if let Some(at) = layer.content_effects.iter().position(|x| x.id == effect) {
            if let Some(id) = below(&layer.content_effects, at) {
                return Ok(PaintTarget::Layer(id));
            }

            return if matches!(layer.kind, LayerKind::Paint) {
                Ok(PaintTarget::Layer(owner))
            } else {
                Err(EngineError::Other(format!(
                    "\"{}\" is a {} layer: paint on a paint layer or on its mask (a filter changes what lies below it)",
                    layer.name,
                    layer.kind.name()
                )))
            };
        }

        let mask = layer.mask.as_mut().ok_or_else(|| EngineError::Other("the selected effect is not a paint effect".into()))?;
        let at = mask.effects.iter().position(|x| x.id == effect).ok_or_else(|| EngineError::Other("the selected effect is not a paint effect".into()))?;
        if let Some(id) = below(&mask.effects, at) {
            return Ok(PaintTarget::Mask(id));
        }

        mask.effects.insert(at, Effect::new(eid, EffectKind::Paint));
        Ok(PaintTarget::Mask(eid))
    }

    /// The pattern of the brush's material (`tool.material`) as a pickup over the texture, for the
    /// channels in `values`: the material's fill, evaluated with the compose fill code tri-planar
    /// in world space, so it stays fixed to the surface and continuous across stamps and strokes.
    /// Its size follows the brush size ([`BRUSH_PATTERN_SIZE`] is the natural size). Channels the
    /// material lacks carry the tool's value. None without a brush material.
    fn brush_pattern(&self, values: &BTreeMap<Channel, [f32; 3]>) -> Option<Pickup> {
        let id = self.tool.material.clone()?;
        let mut sources = crate::materials::brush_sources(&id)?;
        sources.retain(|(channel, _)| values.contains_key(channel));
        for (channel, value) in values {
            if !sources.iter().any(|(set, _)| set == channel) {
                sources.push((*channel, Source::Uniform(*value)));
            }
        }
        let ts = self.ts();
        let set = self.doc.project.texture_sets.get(ts)?;
        let mut project = crate::material_lib::one_set_document(set, "Brush material").project;
        let layer_id = project.alloc_id();
        let scale = BRUSH_PATTERN_SIZE / self.tool.brush.size.max(crate::brush_ranges::MIN_BRUSH_SIZE);
        project.insert_layer(0, crate::materials::brush_fill(layer_id, sources, scale), None, false).ok()?;
        let snapshot = texturecraft_paint::pickup::PickupSnapshot {
            project,
            ts: 0,
            target: Some(PaintTarget::Layer(layer_id)),
            mesh: self.mesh.clone(),
            bounds: self.mesh.bounds(),
            pixels: Default::default(),
            baked: self.doc.baked.get(&ts).cloned().unwrap_or_default(),
            images: Default::default(),
        };
        Some(Pickup::from_snapshot(PickupMode::Clone { offset: [0; 2] }, snapshot, self.caches.get(ts)?.gbuf.clone(), values.keys().copied()))
    }

    /// What mask strokes paint: the tool's image while it is loaded, else its gray
    pub fn mask_gray(&self) -> MaskGray {
        let image = self.tool.mask_image.as_ref().and_then(|name| Some((name, self.images.get(name)?)));
        match image {
            Some((name, image)) => MaskGray::Image { name: name.clone(), image: image.clone() },
            None => MaskGray::Value(self.tool.mask_value),
        }
    }

    fn stroke_values(&self, target: PaintTarget) -> BTreeMap<Channel, [f32; 3]> {
        let ts = self.ts();
        let Ok(set) = self.doc.project.texture_set(ts) else { return BTreeMap::new() };
        let layer_channels = match target {
            // A content paint effect paints its owner layer's channels
            PaintTarget::Layer(id) => {
                let owner = self.doc.project.effect(id).map(|(owner, _)| owner).unwrap_or(id);
                self.doc.project.layer(owner).map(|l| l.channels.keys().copied().collect::<BTreeSet<_>>()).unwrap_or_default()
            }
            PaintTarget::Mask(_) => BTreeSet::new(),
        };
        self.tool
            .values
            .iter()
            .filter(|(c, _)| self.tool.enabled.contains(c) && set.has_channel(**c) && layer_channels.contains(c))
            .map(|(c, v)| (*c, *v))
            .collect()
    }

    /// Set up a stroke and use `first_uv` as the Clone tool's destination anchor.
    fn start_stroke(&mut self, viewport: Vec2, uv_mode: bool, first_uv: Option<Vec2>, ignore_stencil: bool) -> Result<()> {
        // Texture size a stroke paints at before the texture set has a cache
        const FALLBACK_TEXTURE_SIZE: (u32, u32) = (1024, 1024);

        self.refuse_while_baking()?;
        let tool = self.tool.tool;
        let erase = tool == Tool::Eraser;
        let quick_mask = self.quick_mask.editing;
        let ts = self.ts();
        let size = self.caches.get(ts).map_or(FALLBACK_TEXTURE_SIZE, |cache| cache.size);
        let pickup = if quick_mask { None } else { self.pickup_mode(first_uv)? };

        // Layer Clone reads the selected layer as it appears in isolation
        let layer_source = match self.selected_layer() {
            Some(id) if pickup.is_some() && tool == Tool::Clone && self.tool.clone_from == CloneFrom::Layer && !self.paints_mask() => Some(
                self.flatten(ts, id)?.ok_or_else(|| EngineError::Other("clone from a paint or fill layer (folders have no content of their own)".into()))?,
            ),
            _ => None,
        };

        let before = self.doc.clone();
        let target = if quick_mask {
            None
        } else {
            match self.paint_target() {
                Ok(target) => Some(target),
                Err(error) => {
                    self.doc = before;
                    return Err(error);
                }
            }
        };

        let values = target.map(|target| self.stroke_values(target)).unwrap_or_default();
        let smudge_target = match target {
            Some(PaintTarget::Layer(id)) if tool == Tool::Smudge && !self.smudge_reads_stack(id, &values) => Some(id),
            _ => None,
        };
        let composite_pickup = matches!(target, Some(PaintTarget::Layer(_))) && pickup.is_some() && layer_source.is_none() && smudge_target.is_none();

        // The GPU pickup's fixed texel shift cannot follow mixed 2D tile scales
        let tiled_pickup = uv_mode && pickup.is_some() && self.caches.get(ts).is_some_and(|cache| !cache.composite.block_scales.layout().2.is_empty());
        let device_pickup = matches!(tool, Tool::Smudge | Tool::Clone) && self.brush_device.is_some() && !tiled_pickup;

        if composite_pickup && self.solo.is_none() && !device_pickup {
            // CPU pickup needs the current composite before the stroke begins
            self.update();
        }

        // Clone and smudge on a mask read the mask as it was before the stroke
        let mask_owner = match target {
            Some(PaintTarget::Mask(effect)) if pickup.is_some() => self.doc.project.effect(effect).map(|(owner, _)| owner),
            _ => None,
        };

        // The 2D view doesn't show the stencil, so there it shapes only the Projection tool
        let stencil =
            if !ignore_stencil && !quick_mask && tool.uses_stencil() && (tool == Tool::Projection || !uv_mode) { self.capture_stencil(viewport) } else { None };
        let problem = if !erase && values.is_empty() && matches!(target, Some(PaintTarget::Layer(_))) {
            Some("no channel enabled to paint: enable channels in the tool's material")
        } else if tool == Tool::Projection && !quick_mask && stencil.is_none() && !uv_mode {
            Some("the Projection tool needs a stencil: pick an image in the tool properties (tool.stencil)")
        } else {
            None
        };

        if let Some(message) = problem {
            self.doc = before;
            return Err(EngineError::Other(message.into()));
        }

        let (bvh, depth) = if uv_mode {
            (self.bvh.clone(), None)
        } else {
            // A GPU depth error ends the stroke with that error; no software depth replaces it
            let (bvh, depth) = match self.stroke_visibility(viewport) {
                Ok(visibility) => visibility,
                Err(error) => {
                    self.doc = before;
                    return Err(EngineError::Other(error));
                }
            };

            (bvh, Some(depth))
        };
        let stroke = Stroke::new(&self.tool.brush, &self.mesh);
        let mut canvas = StrokeCanvas::new(size.0, size.1).with_stamp_blending(stroke.settings.stamp_blending);
        if !quick_mask {
            canvas.limit = self.stroke_limit(ts, size);
        }

        // Keep the selected clone source until a stroke actually starts
        let mut aligned_offset = None;
        if let Some((mode, offset)) = pickup
            && let Some(cache) = self.caches.get(ts)
        {
            let mode = match mode {
                PickupMode::Clone { .. } => {
                    let offset = if tiled_pickup && let Some(src) = self.tool.clone_source {
                        clone_view_offset(&cache.composite.block_scales, src.uv, offset)
                    } else {
                        offset
                    };
                    PickupMode::Clone { offset: [(offset[0] * size.0 as f32).round() as i64, (offset[1] * size.1 as f32).round() as i64] }
                }
                other_mode => other_mode,
            };
            let snapshot = |target| texturecraft_paint::pickup::PickupSnapshot {
                project: self.doc.project.clone(),
                ts,
                target,
                mesh: self.mesh.clone(),
                bounds: self.mesh.bounds(),
                pixels: before.pixels.clone(),
                baked: before.baked.get(&ts).cloned().unwrap_or_default(),
                images: self.images.clone(),
            };

            let mut pickup = match (&layer_source, mask_owner, smudge_target) {
                // On a mask the stroke reads the mask's own values
                (_, Some(owner), _) => Pickup::from_snapshot(mode, snapshot(Some(PaintTarget::Mask(owner))), cache.gbuf.clone(), []),
                (Some(flat), None, _) => Pickup::from_layer(mode, flat, size, cache.gbuf.clone(), values.keys().copied()),
                (None, None, Some(id)) => {
                    let pixels: BTreeMap<_, _> =
                        values.keys().filter_map(|&channel| before.pixels.layer(id, channel).map(|image| (channel, image.clone()))).collect();
                    Pickup::from_paint(mode, pixels, cache.gbuf.clone(), values.keys().copied())
                }
                (None, None, None) if device_pickup => Pickup::from_snapshot(mode, snapshot(None), cache.gbuf.clone(), values.keys().copied()),
                (None, None, None) => Pickup::new(
                    mode,
                    self.document_composite(ts, &cache.covered_tiles).ok_or_else(|| EngineError::Other("texture set not ready".into()))?.into_owned(),
                    cache.gbuf.clone(),
                    values.keys().copied(),
                ),
            };
            if tool == Tool::Smudge && stroke.settings.symmetry.any() {
                // Every mirrored copy of a smudge drags its own trail, in the 3D and the 2D view
                pickup.isolate_copies();
            }
            if tiled_pickup {
                pickup.set_uv_layout(cache.composite.block_scales.clone());
            }
            canvas.pickup = Some(pickup);
            if tool == Tool::Clone && self.tool.clone_aligned {
                aligned_offset = Some(offset);
            }
        }

        if canvas.pickup.is_none() && tool == Tool::Paint && matches!(target, Some(PaintTarget::Layer(_))) {
            canvas.pickup = self.brush_pattern(&values);
        }

        let label = if quick_mask {
            QUICK_MASK_STROKE_LABEL.to_string()
        } else {
            let on_mask = matches!(target, Some(PaintTarget::Mask(_)));
            history_label(stroke_template(tool, on_mask), &self.stroke_layer_name())
        };

        let settings = &stroke.settings;
        let image_alpha = settings.alpha_image.as_ref().and_then(|name| self.images.get(name)).cloned();

        // Resolved once: staging, both previews and the commit paint this gray
        let mask_gray = self.mask_gray();

        // A replay repaints one recorded gray, so a mask stroke painting a mask image is not recorded
        let can_record = matches!(tool, Tool::Paint | Tool::Eraser)
            && stencil.is_none()
            && canvas.limit.is_none()
            && canvas.pickup.is_none()
            && !settings.symmetry.any()
            && settings.alpha_image.is_none()
            && !matches!((target, &mask_gray), (Some(PaintTarget::Mask(_)), MaskGray::Image { .. }))
            && target.is_some_and(|target| StrokeReplays::can_record(&self.doc.project, target, ts));
        let replay = if !can_record {
            None
        } else if uv_mode {
            Some(PaintPlacement::Uv { samples: Vec::new(), dabs: Some(Vec::new()) })
        } else {
            self.stroke_visibility.as_ref().zip(self.doc.project.texture_sets.get(ts)).map(|(scene, set)| PaintPlacement::World {
                world: WorldPaint { view: Arc::new(scene.view.clone()), dabs: Vec::new(), material: set.material },
            })
        };

        // Paths rasterize their outlines through the brush backend
        let gpu_tool = matches!(tool, Tool::Paint | Tool::Eraser | Tool::Projection | Tool::Path | Tool::Clone | Tool::Smudge);

        // Read carried channels back together after the device finishes cloning or smudging
        let pickup = canvas.pickup.as_ref().filter(|_| self.brush_device.is_some() && !tiled_pickup);
        let clone = pickup.and_then(Pickup::clone_source);
        let smudge = pickup.filter(|_| clone.is_none()).and_then(Pickup::smudge_source);

        // A source with per-channel coverage keeps an alpha per channel on the device
        let mut channel_alphas = smudge.as_ref().is_some_and(|source| source.coverage.is_some());

        // Only the owner surface supplies the stencil sample on shared UVs
        let device = if gpu_tool
            && (canvas.pickup.is_none() || clone.is_some() || smudge.is_some())
            && let Some(backend) = &self.brush_device
            && let Some(cache) = self.caches.get(ts)
            && (uv_mode || !cache.gbuf.shared_surfaces || stencil.is_none())
            && backend.surface.ptr_eq(&std::sync::Arc::downgrade(&cache.gbuf))
        {
            let surface = crate::brush_device::BrushSurface {
                mesh: self.mesh.clone(),
                bvh: bvh.clone(),
                uv: cache.gbuf.clone(),
                material: self.doc.project.texture_set(ts)?.material,
                depth: depth.clone(),
                settings: settings.clone(),
                alpha_image: image_alpha.clone(),
                stencil: stencil.clone(),
                limit: canvas.limit.clone(),
                clone,
                smudge,
            };
            let brush = backend.device.clone();
            let composited = surface.smudge.as_ref().is_some_and(|source| source.composited.is_some())
                || surface.clone.as_ref().is_some_and(|source| source.composited.is_some());
            let mut started = brush.start_for_view(surface.clone(), uv_mode);

            // The GPU brush can still paint when the CPU supplies an unsupported pickup source
            if composited
                && let Err(crate::gpu_failure::GpuFailure::Refused(reason)) = &started
                && reason.starts_with(texturecraft_paint::PICKUP_SOURCE_REFUSED)
                && let Some(pickup) = canvas.pickup.as_mut()
            {
                self.log.performance(format!("GPU clone or smudge source composited on the CPU: {reason}"));
                self.read_whole_pickup_source(ts, pickup)?;
                pickup.evaluate_whole();
                let (smudge, clone) = (pickup.smudge_source(), pickup.clone_source());
                channel_alphas = smudge.as_ref().is_some_and(|source| source.coverage.is_some());
                started = if smudge.is_none() && clone.is_none() {
                    Err(crate::gpu_failure::GpuFailure::Refused("the evaluated source's channels differ in coverage".into()))
                } else {
                    brush.start_for_view(crate::brush_device::BrushSurface { smudge, clone, ..surface }, uv_mode)
                };
            }
            match started {
                Ok(device) => {
                    // Carried channels may share one stroke alpha or each have their own coverage
                    if let Some(pickup) = canvas.pickup.as_mut().filter(|_| !channel_alphas) {
                        pickup.use_stroke_alpha();
                    }
                    Some(device)
                }
                Err(crate::gpu_failure::GpuFailure::Refused(reason)) => {
                    self.log.performance(format!("GPU brush could not start: {reason}"));
                    None
                }

                // A device error must abort the stroke
                Err(crate::gpu_failure::GpuFailure::Device(error)) => {
                    self.doc = before;
                    return Err(self.fail_stroke(format!("GPU brush could not start: {error}")));
                }
            }
        } else {
            None
        };

        // A CPU clone or smudge reads the document's composite whole (the cache's, when it is current)
        if device.is_none()
            && let Some(pickup) = canvas.pickup.as_mut()
        {
            self.read_whole_pickup_source(ts, pickup)?;
        }

        // The device generates library tips itself: only a CPU stroke renders the CPU image
        let library_alpha = if device.is_none() && image_alpha.is_none() { settings.library_alpha_image() } else { None };
        if device.is_some() {
            let detail = if stencil.is_some() { "stroke coverage, stencil sampling and live paint" } else { "stroke coverage and live paint" };
            self.log.performance(format!("Brush: GPU ({detail})"));
        }
        if let Some(offset) = aligned_offset
            && let Some(clone_source) = self.tool.clone_source.as_mut()
        {
            clone_source.offset.get_or_insert(offset);
        }
        self.stroke = Some(ActiveStroke {
            releasing: false,
            display_id: next_mesh_id(),
            display_tiles: BTreeSet::new(),
            ts,
            target,
            stroke,
            image_alpha,
            library_alpha,
            canvas,
            bvh,
            depth,
            uv: uv_mode.then(UvStrokeState::default),
            camera: self.camera,
            viewport,
            values,
            mask_gray,
            erase,
            stencil,
            before,
            start_revision: self.revision,
            start_save_revision: self.save_revision,
            label,
            staging: Staging::default(),
            device,
            device_error: None,
            replay,
        });

        Ok(())
    }

    /// A clone or smudge evaluating the document's composite lazily reads it whole instead
    fn read_whole_pickup_source(&self, ts: usize, pickup: &mut Pickup) -> Result<()> {
        if pickup.composites_lazily() {
            let cache = self.caches.get(ts).ok_or_else(|| EngineError::Other("texture set not ready".into()))?;
            let whole = self.document_composite(ts, &cache.covered_tiles).ok_or_else(|| EngineError::Other("texture set not ready".into()))?;
            pickup.read_whole(whole.into_owned());
        }
        Ok(())
    }

    /// A Pass through paint layer can smear the stack without blending it twice.
    /// `id` is the resolved stroke target, including the source of an instance.
    fn smudge_reads_stack(&self, id: LayerId, values: &BTreeMap<Channel, [f32; 3]>) -> bool {
        !values.is_empty()
            && self
                .doc
                .project
                .layer(id)
                .is_ok_and(|layer| values.keys().all(|channel| layer.blend(*channel).is_some_and(|blend| blend.mode == BlendMode::Passthrough)))
    }

    /// The name of the layer a stroke paints on (the owner layer when an effect is selected)
    fn stroke_layer_name(&self) -> String {
        let p = &self.doc.project;
        let Some(id) = self.selected_layer() else { return String::new() };
        let owner = p.effect(id).map_or(id, |(owner, _)| owner);
        p.layer(owner).map(|l| l.name.clone()).unwrap_or_default()
    }

    /// Clone / smudge pickup for the current tool, with the clone offset (source minus
    /// destination) in texture coordinates.
    fn pickup_mode(&self, first_uv: Option<Vec2>) -> Result<Option<(PickupMode, [f32; 2])>> {
        match self.tool.tool {
            Tool::Smudge => Ok(Some((PickupMode::Smudge { strength: self.tool.smudge_strength }, [0.0; 2]))),
            Tool::Clone => {
                let src =
                    self.tool.clone_source.ok_or_else(|| EngineError::Other("set a clone source first: V + click on the mesh (tool.cloneSource)".into()))?;

                // Not aligned: every stroke measures the offset from its own first point
                let kept = if self.tool.clone_aligned { src.offset } else { None };
                let offset = match (kept, first_uv) {
                    (Some(o), _) => o,
                    (None, Some(p)) => [src.uv[0] - p.x, src.uv[1] - p.y],
                    (None, None) => return Err(EngineError::Other("start the clone stroke on the mesh".into())),
                };

                Ok(Some((PickupMode::Clone { offset: [0; 2] }, offset)))
            }
            _ => Ok(None),
        }
    }

    /// The stencil placed for the current camera and viewport
    fn capture_stencil(&self, viewport: Vec2) -> Option<texturecraft_compose::Stencil> {
        let stencil_state = self.tool.stencil.as_ref()?;
        let image = self.images.get(&stencil_state.image)?.clone();
        let aspect = viewport.x.max(1.0) / viewport.y.max(1.0);
        let (center, half, rotation) = stencil_state.placement(image.width as f32 / image.height.max(1) as f32, aspect);
        let colors = self.tool.tool == Tool::Projection;

        Some(texturecraft_compose::Stencil {
            image,
            view_proj: self.camera.view_proj(aspect),
            center,
            half,
            rotation,
            tile: stencil_state.tile,
            colors,
            surface_samples: None,
        })
    }

    /// Painting is paused while a bake preview shows the baked maps instead of the material.
    pub(crate) fn refuse_while_baking(&self) -> Result<()> {
        match self.painting_blocked() {
            Some(why) => Err(EngineError::Other(why.into())),
            None => Ok(()),
        }
    }

    fn prepare_stroke_start(&mut self) -> Result<()> {
        self.check_stroke_release()?;
        self.refuse_while_baking()?;
        self.cancel_stroke();
        Ok(())
    }

    fn check_stroke_release(&self) -> Result<()> {
        if self.releasing_stroke().is_some() {
            return Err(EngineError::Other("The released paint stroke is still being recorded.".into()));
        }

        Ok(())
    }

    /// Start a stroke at `screen` (viewport pixels). Returns false when the cursor misses the
    /// mesh (the stroke starts anyway and resumes when the cursor enters the mesh).
    pub fn begin_stroke(&mut self, screen: Vec2, viewport: Vec2, pressure: f32) -> Result<bool> {
        self.begin_brush_stroke(screen, viewport, pressure, false)
    }

    /// A stencil bypass lasts for one stroke. Projection still needs its source image.
    pub fn begin_brush_stroke(&mut self, screen: Vec2, viewport: Vec2, pressure: f32, ignore_stencil: bool) -> Result<bool> {
        let ignore_stencil = ignore_stencil && self.tool.tool != Tool::Projection;
        self.prepare_stroke_start()?;
        match self.tool.tool {
            Tool::PolygonFill => return self.polygon_fill(screen, viewport).map(|_| true),
            Tool::ColorPicker => return self.color_pick(screen, viewport).map(|_| true),
            Tool::GeometryMask => return crate::instance_cmds::toggle_part_at(self, screen, viewport).map(|_| true),
            _ => {}
        }
        let first_uv = if self.tool.tool == Tool::Clone { self.pick(screen, viewport).map(|h| h.uv) } else { None };
        self.start_stroke(viewport, false, first_uv, ignore_stencil)?;
        Ok(self.continue_stroke(screen, pressure))
    }

    /// Start a stroke in the 2D view at texture coordinate `uv` (polygon fill fills there).
    pub fn begin_stroke_uv(&mut self, uv: Vec2, pressure: f32) -> Result<()> {
        self.prepare_stroke_start()?;
        match self.tool.tool {
            Tool::PolygonFill => return self.polygon_fill_uv(uv).map(|_| ()),
            Tool::ColorPicker | Tool::GeometryMask => return Err(EngineError::Other("use this tool in the 3D view".into())),
            _ => {}
        }

        self.start_stroke(self.viewport, true, Some(uv), false)?;
        self.continue_stroke_uv(uv, pressure);
        Ok(())
    }

    /// Add a 2D view sample (texture coordinates). Brush size is relative to the UV square.
    pub fn continue_stroke_uv(&mut self, uv: Vec2, pressure: f32) {
        let Some(active) = self.stroke.as_mut().filter(|s| !s.releasing) else { return };
        let Some(progress) = active.uv.as_mut() else { return };
        let Some(cache) = self.caches.get_mut(active.ts) else { return };
        if active.device_error.is_some() {
            return;
        }

        record_sample(&mut active.replay, uv, pressure);

        let settings = &active.stroke.settings;
        let shape = Shape::new(settings.alpha, active.image_alpha.as_deref(), active.library_alpha.as_deref(), settings.alpha_params);

        // A fixed Clone offset cannot follow mirrored copies
        let material = self.doc.project.texture_sets.get(active.ts).map(|t| t.material).unwrap_or(0);
        let mirror = (self.tool.tool != Tool::Clone)
            .then(|| UvMirror::new(&settings.symmetry, active.stroke.center(), &self.mesh, &self.bvh, &cache.gbuf, material))
            .flatten();
        let layout = &cache.composite.block_scales;
        let to_view = |point: Vec2| Vec2::from_array(layout.view_uv(point.to_array(), point.to_array()));
        let mixed = !layout.layout().2.is_empty();
        let height_over_width = if mixed { cache.size.1 as f32 / cache.size.0 as f32 } else { 1.0 };
        let mixed_smudge = mixed && active.canvas.pickup.as_ref().is_some_and(|pickup| matches!(pickup.mode, PickupMode::Smudge { .. }));

        let _ = progress.sample(settings, to_view(uv), pressure, height_over_width, |batch| {
            record_uv_dabs(&mut active.replay, batch);
            if let Some(mirror) = &mirror {
                let originals = batch.len();
                for index in 0..originals {
                    let mut stamp = batch[index];
                    let (atlas_center, tile_scale) = layout.atlas_uv_with_scale(stamp.center.to_array());
                    stamp.center = Vec2::from_array(atlas_center);
                    mirror.add_copies(&stamp, stamp.radius * tile_scale, batch);
                }
                for copy in &mut batch[originals..] {
                    copy.center = to_view(copy.center);
                }
            }

            if mixed_smudge {
                for &stamp in batch.iter() {
                    let parts = crate::uv_stroke_state::dab_parts(layout, stamp);
                    texturecraft_paint::rasterize_uv_smudge(&mut active.canvas, &cache.gbuf, shape, stamp.source, parts);
                }

                return Ok(());
            }

            crate::uv_stroke_state::paint_tiles(layout, batch, |batch| {
                if let Some(device) = &mut active.device {
                    match device.append_uv(batch) {
                        Ok(tiles) => {
                            active.display_tiles.extend(&tiles);
                            active.canvas.dirty.extend(tiles);
                        }
                        Err(error) => {
                            active.device = None;
                            active.device_error = Some(format!("GPU brush failed: {error}"));
                            return Err(());
                        }
                    }
                } else {
                    texturecraft_paint::rasterize_uv(&mut active.canvas, &cache.gbuf, shape, batch);
                }

                Ok(())
            })
        });
        self.stroke_painted();
    }

    /// Add a pointer sample to the active stroke. Returns whether it hit the mesh.
    pub fn continue_stroke(&mut self, screen: Vec2, pressure: f32) -> bool {
        self.continue_stroke_with(true, |stroke, context| stroke.add(context, screen, pressure))
    }

    /// Generate a batch with the same view policy, then rasterize it.
    fn continue_stroke_with(&mut self, use_view: bool, add: impl FnOnce(&mut Stroke, &PickCtx) -> Vec<Stamp>) -> bool {
        let Some(active) = self.stroke.as_mut().filter(|s| !s.releasing) else { return false };
        let Some(cache) = self.caches.get_mut(active.ts) else { return false };
        let material = self.doc.project.texture_sets.get(active.ts).map(|set| set.material).unwrap_or(0);
        let pick_context = PickCtx { mesh: &self.mesh, bvh: &active.bvh, camera: &active.camera, viewport: active.viewport };
        let stamps = add(&mut active.stroke, &pick_context);
        let hit = active.stroke.last_hit().is_some();

        if stamps.is_empty() {
            return hit;
        }

        let raster_context = RasterCtx {
            mesh: &self.mesh,
            bvh: &active.bvh,
            gbuf: &cache.gbuf,
            material,
            depth: active.depth.as_deref().filter(|_| use_view),
            eye: active.camera.eye(),
            backface_culling: use_view && active.stroke.settings.backface_culling,
            angle_fade: active.stroke.settings.angle_fade,
            shape: Shape::new(
                active.stroke.settings.alpha,
                active.image_alpha.as_deref(),
                active.library_alpha.as_deref(),
                active.stroke.settings.alpha_params,
            ),
        };

        if let Some(device) = &mut active.device {
            match device.append_world(&stamps, use_view) {
                Ok(tiles) => {
                    active.display_tiles.extend(&tiles);
                    active.canvas.dirty.extend(tiles);
                    if active.target.is_none() {
                        self.quick_mask.revision = self.quick_mask.revision.wrapping_add(1);
                    }
                    return hit;
                }

                Err(error) => {
                    active.device = None;
                    active.device_error = Some(format!("GPU brush failed: {error}"));
                    return hit;
                }
            }
        } else if active.device_error.is_some() {
            return hit;
        } else {
            texturecraft_paint::raster::rasterize_with_stencil(&mut active.canvas, &raster_context, &stamps, active.stencil.as_mut());
        }

        self.stroke_painted();
        hit
    }

    /// After stamps were rasterized: prepare the tiles the commit will write (so it only swaps
    /// them in) and mark the touched tiles for the live preview.
    fn stroke_painted(&mut self) {
        let Some(stroke) = self.stroke.as_mut() else { return };
        let recent = std::mem::take(&mut stroke.canvas.recent);
        let (ts, target) = (stroke.ts, stroke.target);
        let Some(paint_target) = target else {
            self.quick_mask.revision = self.quick_mask.revision.wrapping_add(1);
            return;
        };

        let gbuf = self.caches.get(ts).map(|c| c.gbuf.clone());
        let pixels = &self.doc.pixels;
        let mut staging = std::mem::take(&mut stroke.staging);
        with_commit_source(stroke, gbuf.as_deref(), &self.mesh, &recent, None, |src| match paint_target {
            PaintTarget::Layer(id) => staging.stage_layer(pixels, id, &stroke.values, &src),
            PaintTarget::Mask(effect) => staging.stage_mask(pixels, effect, &stroke.mask_gray, &src),
        });
        stroke.staging = staging;
        stroke.display_tiles.extend(recent.iter().copied());
        self.mark_painted(ts, target, recent, false);
    }

    pub fn stroke_active(&self) -> bool {
        self.stroke.is_some()
    }

    pub fn stroke_texture_set(&self) -> Option<usize> {
        self.stroke.as_ref().map(|stroke| stroke.ts)
    }

    /// The layer whose content or mask the active stroke changes.
    pub fn stroke_paint_owner(&self) -> Option<LayerId> {
        self.stroke.as_ref()?.target.map(|target| self.paint_owner(target))
    }

    pub fn stroke_mask_owner(&self) -> Option<LayerId> {
        let Some(PaintTarget::Mask(effect)) = self.stroke.as_ref()?.target else { return None };
        self.doc.project.effect(effect).map(|(layer, _)| layer)
    }

    /// The live material compositor uses the device's coverage directly while the stroke is active.
    pub fn device_stroke(&self) -> Option<DeviceStrokePreview<'_>> {
        let stroke = self.stroke.as_ref()?;

        // The gray resolved when the stroke began: one value, or an image's gray per texel
        let mask_value = match &stroke.mask_gray {
            MaskGray::Value(value) => value.clamp(0.0, 1.0),
            MaskGray::Image { .. } => 0.0,
        };
        Some(DeviceStrokePreview {
            ts: stroke.ts,
            target: stroke.target?,
            values: &stroke.values,
            mask_value,
            mask_image: stroke.mask_gray.image_name(),
            opacity: stroke.stroke.settings.opacity,
            erase: stroke.erase,
            pickup: stroke.canvas.pickup.is_some(),
            stroke: stroke.device.as_deref()?,
        })
    }

    /// Finish the GPU coverage when committing or switching to a CPU-only preview.
    pub fn materialize_device_stroke(&mut self, preview_fallback: Option<&str>) {
        if self.releasing_stroke().is_some() {
            return;
        }

        let _ = self.take_device_stroke(preview_fallback);
    }

    fn take_device_stroke(&mut self, preview_fallback: Option<&str>) -> Option<Box<dyn DeviceStroke>> {
        let stroke = self.stroke.as_mut()?;
        let device = stroke.device.take()?;

        // Read alpha and carried values back together for commit or CPU continuation
        let read = match stroke.canvas.pickup.as_mut() {
            Some(pickup) => device.read_carried(&stroke.canvas.dirty).and_then(|(alpha, values)| {
                pickup.carry_device_values(values);

                // A source with per-channel coverage: each channel's own alpha comes back too
                if pickup.channel_alphas().is_some() {
                    pickup.carry_device_alphas(device.read_channel_alphas(&stroke.canvas.dirty)?);
                }
                Ok(alpha)
            }),
            None => device.read_alpha(&stroke.canvas.dirty),
        };
        let valid = match read {
            Ok(alpha) => {
                stroke.canvas.dirty = alpha.allocated().collect();
                stroke.canvas.alpha = alpha;
                true
            }
            Err(error) => {
                stroke.device_error = Some(format!("GPU stroke readback failed: {error}"));
                false
            }
        };
        stroke.display_tiles.extend(&stroke.canvas.dirty);
        stroke.canvas.recent.extend(&stroke.canvas.dirty);
        if let Some(reason) = preview_fallback {
            // A smudge continues the device's trails: each copy's previous center and own deposits
            if let Some(pickup) = stroke.canvas.pickup.as_mut().filter(|pickup| matches!(pickup.mode, PickupMode::Smudge { .. })) {
                match device.read_smudge_lanes(&stroke.canvas.dirty) {
                    Ok(lanes) => pickup.resume_smudge(lanes),
                    Err(error) => stroke.device_error = Some(format!("GPU stroke readback failed: {error}")),
                }
            }

            // The rest of the stroke rasterizes on the CPU, which needs the library tip's image
            if stroke.image_alpha.is_none() {
                stroke.library_alpha = stroke.stroke.settings.library_alpha_image();
            }
            self.log.performance(format!("Brush: CPU ({reason})"));
            self.stroke_painted();
        }
        valid.then_some(device)
    }

    /// Identity and tiles of a supported live stroke since the display last drew it, on its own
    /// texture set or another one it feeds. A pickup (clone, smudge, brush material) on the GPU
    /// brush shows from the device's carried values, a CPU one through
    /// [`Session::display_stroke_pixels`].
    pub fn pending_display_stroke(&self, ts: usize) -> Option<(u64, &BTreeSet<(u32, u32)>)> {
        let stroke = self.stroke.as_ref()?;
        let tiles = &stroke.display_tiles;
        let can_preview = stroke.stencil.is_none() || stroke.device.is_some();
        (self.stroke_feeds(ts) && stroke.target.is_some() && can_preview).then_some((stroke.display_id, tiles))
    }

    /// Whether texture set `ts` shows the active stroke live: the set it paints, or another set of
    /// the same size drawing the painted layer (an instance), whose texels are the same pixels. A
    /// stencil is sampled at the painted set's surface, which another set's texels do not share.
    fn stroke_feeds(&self, ts: usize) -> bool {
        self.stroke.as_ref().is_some_and(|stroke| self.feeds(stroke, ts))
    }

    /// Whether `stroke` shows live on texture set `ts` (see [`Session::stroke_feeds`]).
    fn feeds(&self, stroke: &ActiveStroke, ts: usize) -> bool {
        if stroke.ts == ts {
            return true;
        }

        if stroke.stencil.is_some() {
            return false;
        }

        let size = |set: usize| self.caches.get(set).map(|cache| cache.size);
        let same_size = size(ts).is_some() && size(ts) == size(stroke.ts);
        same_size && stroke.target.is_some_and(|target| self.doc.project.sets_drawing(self.paint_owner(target)).contains(&ts))
    }

    /// Copy-on-write material pixels for display. The staged blends are the same tiles the
    /// completed stroke will install. The live viewport does not change the document or Undo.
    pub fn display_stroke_pixels(&self, ts: usize, texel_bounds: Option<([u32; 2], [u32; 2])>) -> Option<texturecraft_compose::PixelStore> {
        self.pending_display_stroke(ts)?;
        let stroke = self.stroke.as_ref()?;
        if stroke.device.is_some() {
            return None;
        }

        let tiles_in_bounds;
        let touched = if let Some((min, max)) = texel_bounds {
            tiles_in_bounds = stroke
                .canvas
                .dirty
                .iter()
                .copied()
                .filter(|&(x, y)| {
                    let (x, y) = (x * TILE, y * TILE);
                    x >= min[0] && x < max[0] && y >= min[1] && y < max[1]
                })
                .collect();
            &tiles_in_bounds
        } else {
            &stroke.canvas.dirty
        };
        let size = (stroke.canvas.alpha.width(), stroke.canvas.alpha.height());
        let mut pixels = self.doc.pixels.clone();
        let mut staging = stroke.staging.snapshot(touched);
        with_commit_source(stroke, None, &self.mesh, touched, None, |source| match stroke.target {
            Some(PaintTarget::Layer(id)) => commit_layer(&mut pixels, id, size, &stroke.values, source, &mut staging),
            Some(PaintTarget::Mask(id)) => commit_mask(&mut pixels, id, size, &stroke.mask_gray, source, &mut staging),
            None => {}
        });
        Some(pixels)
    }

    pub fn clear_display_stroke_tiles(&mut self) {
        if let Some(stroke) = self.stroke.as_mut() {
            stroke.display_tiles.clear();
        }
    }

    pub fn finished_display_stroke(&self, ts: usize, id: u64, previous_revision: u64) -> Option<&BTreeSet<(u32, u32)>> {
        let end = self.display_stroke_end.as_ref()?;
        let revision = self.caches.get(ts)?.material_revision;
        let own = end.ts == ts && end.previous_revision == previous_revision && end.revision == revision;
        let fed = end.fed.contains(&(ts, previous_revision, revision));
        (end.id == id && (own || fed)).then_some(&end.tiles)
    }

    /// The texture sets other than its own that `stroke` feeds, with their material revisions.
    fn fed_revisions(&self, stroke: &ActiveStroke) -> Vec<(usize, u64)> {
        let fed = |&(set, _): &(usize, &crate::session::SetCache)| set != stroke.ts && self.feeds(stroke, set);
        self.caches.iter().enumerate().filter(fed).map(|(set, cache)| (set, cache.material_revision)).collect()
    }

    /// Commit the active stroke (one undo step).
    pub fn end_stroke(&mut self) -> Result<()> {
        self.check_stroke_release()?;
        #[cfg(not(target_arch = "wasm32"))]
        let timing = (crate::log::gpu_diagnostics_enabled() && self.stroke_active())
            .then(|| (std::time::Instant::now(), self.stroke_tiles(), self.device_stroke().is_some()));
        let device = self.take_device_stroke(None);
        #[cfg(not(target_arch = "wasm32"))]
        let readback = timing.map(|(start, _, _)| start.elapsed());
        let result = self.end_stroke_with(device);
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(((start, tiles, gpu), readback)) = timing.zip(readback) {
            let total = start.elapsed();
            self.log.performance(format!(
                "GPU trace stroke end: gpu={gpu} tiles={tiles} readback_ms={:.1} commit_including_history_ms={:.1} ok={}",
                readback.as_secs_f64() * 1000.0,
                (total - readback).as_secs_f64() * 1000.0,
                result.is_ok(),
            ));
        }
        result
    }

    /// Commit the active stroke whose device coverage was read back (`device`: the GPU brush that
    /// still answers a stencil's projection readback)
    fn end_stroke_with(&mut self, device: Option<Box<dyn DeviceStroke>>) -> Result<()> {
        if let Some(error) = self.stroke.as_ref().and_then(|stroke| stroke.device_error.clone()) {
            return Err(self.fail_stroke(error));
        }

        let brush_tile = self.tile_demand(None).brush;
        let Some(mut stroke) = self.stroke.take() else { return Ok(()) };

        let size = (stroke.canvas.alpha.width(), stroke.canvas.alpha.height());
        if stroke.canvas.dirty.is_empty() {
            // A fully masked dab can leave no dirty tiles
            if stroke.stencil.is_some() {
                self.discard_unused_stroke_mask(&stroke);
            } else {
                self.doc = stroke.before;
            }

            return Ok(());
        }

        if self.painting_paths {
            self.path_tiles.extend(stroke.canvas.dirty.iter().copied());
        }

        let gbuf = self.caches.get(stroke.ts).map(|c| c.gbuf.clone());
        if stroke.stencil.is_some() && !with_commit_source(&stroke, gbuf.as_deref(), &self.mesh, &stroke.canvas.dirty, None, stencil_allows_stroke) {
            self.mark_painted(stroke.ts, stroke.target, stroke.canvas.dirty.iter().copied(), false);
            self.discard_unused_stroke_mask(&stroke);
            return Ok(());
        }

        let mesh = self.mesh.clone();
        let mut staging = std::mem::take(&mut stroke.staging);
        let Some(target) = stroke.target else {
            with_commit_source(&stroke, gbuf.as_deref(), &mesh, &stroke.canvas.dirty, None, |src| self.commit_quick_mask(stroke.ts, size, src));
            return Ok(());
        };

        // Later stencil readbacks can fail after earlier batches wrote to an independently edited layer
        let batched_projection = device.is_some() && stroke.stencil.is_some() && stroke.canvas.dirty.len() > PROJECTION_READBACK_BATCH;
        let rollback = (batched_projection && self.revision != stroke.start_revision).then(|| self.doc.pixels.clone());
        let pixels = &mut self.doc.pixels;
        let mut commit = |tiles: &BrushTiles, projection: Option<&ProjectedTiles>| {
            with_commit_source(&stroke, gbuf.as_deref(), &mesh, tiles, projection, |src| match target {
                PaintTarget::Layer(id) => commit_layer(pixels, id, size, &stroke.values, src, &mut staging),
                PaintTarget::Mask(eid) => commit_mask(pixels, eid, size, &stroke.mask_gray, src, &mut staging),
            });
        };
        if let Some(device) = device.as_deref().filter(|_| stroke.stencil.is_some()) {
            let tiles: Vec<_> = stroke.canvas.dirty.iter().copied().collect();
            for batch in tiles.chunks(PROJECTION_READBACK_BATCH) {
                let tiles: BrushTiles = batch.iter().copied().collect();
                let projection = match device.read_projection(&tiles) {
                    Ok(samples) if tiles.iter().all(|tile| samples.get(tile).is_some_and(|data| data.len() == TILE_AREA)) => Ok(samples),
                    Ok(_) => Err("The GPU stencil readback missed tiles.".to_string()),
                    Err(error) => Err(error),
                }
                .map_err(|error| format!("GPU stencil readback failed: {error}"));
                match projection {
                    Ok(projection) => commit(&tiles, Some(&projection)),
                    Err(error) => {
                        drop(commit);
                        if let Some(pixels) = rollback {
                            self.doc.pixels = pixels;
                        }

                        stroke.staging = staging;
                        self.stroke = Some(stroke);
                        return Err(self.fail_stroke(error));
                    }
                }
            }
        } else {
            commit(&stroke.canvas.dirty, None);
        }
        drop(rollback);

        let fed_before = self.fed_revisions(&stroke);

        // A layer stroke paints channel values, and a mask stroke painting an image is never recorded
        let mask_value = match &stroke.mask_gray {
            MaskGray::Value(value) => value.clamp(0.0, 1.0),
            MaskGray::Image { .. } => 0.0,
        };
        let operation = stroke.replay.take().map(|mut placement| {
            if let PaintPlacement::World { world } = &mut placement {
                world.dabs = std::mem::take(&mut stroke.stroke.stamps);
            }
            RecordedPaint { settings: Arc::new(stroke.stroke.settings.clone()), placement, values: stroke.values.clone(), mask_value, erase: stroke.erase }
        });
        let material = self.doc.project.texture_sets.get(stroke.ts).map_or(0, |set| set.material);
        if self.doc.stroke_replays.commit(target, operation, &stroke.before.pixels, &self.doc.pixels, &self.mesh, material) {
            self.note_raster_paint();
        }
        self.add_step(stroke.label, stroke.before);
        self.redo.clear();
        self.mark_modified();

        let previous_revision = self.caches.get(stroke.ts).map_or(0, |cache| cache.material_revision);

        // Recompute committed tiles at low priority because the live preview already shows them
        self.mark_settle(stroke.ts, stroke.target, stroke.canvas.dirty.iter().copied());
        let revision_of = |set: usize| self.caches.get(set).map_or(0, |cache| cache.material_revision);
        let fed = fed_before.into_iter().map(|(set, before)| (set, before, revision_of(set))).collect();
        if let Some(cache) = self.caches.get_mut(stroke.ts) {
            self.display_stroke_end = Some(DisplayStrokeEnd {
                id: stroke.display_id,
                ts: stroke.ts,
                previous_revision,
                revision: cache.material_revision,
                tiles: stroke.display_tiles,
                fed,
            });
            cache.finished_dab = brush_tile
                .filter(|tile| stroke.canvas.dirty.contains(tile) && (cache.dirty.contains(tile) || cache.upload.contains(tile) || cache.settle.contains(tile)))
                .map(ReleasedDab::new);
        }
        Ok(())
    }

    fn discard_unused_stroke_mask(&mut self, stroke: &ActiveStroke) {
        // An intervening edit may already have recorded the mask effect
        if self.revision != stroke.start_revision {
            return;
        }

        self.doc.project.next_id = stroke.before.project.next_id;
        if let Some(PaintTarget::Mask(effect)) = stroke.target
            && let Some((owner, _)) = self.doc.project.effect(effect)
            && let Some(previous_layer) = stroke.before.project.layers.get(&owner)
            && !previous_layer.mask.iter().flat_map(|mask| &mask.effects).any(|previous| previous.id == effect)
            && let Some(layer) = self.doc.project.layers.get_mut(&owner)
        {
            layer.mask = previous_layer.mask.clone();

            // The rolled-back effect ID can be handed out again, on another owner, with another blur reach
            for cache in &mut self.caches {
                cache.invalidate_paint_margin();
            }

            // Removing a new mask background can change texels outside the dabs
            if previous_layer.mask.is_none() {
                for texture_set in self.doc.project.sets_drawing(owner) {
                    if let Some(cache) = self.caches.get_mut(texture_set) {
                        cache.invalidate_all();
                    }
                }
            }
        }
    }

    /// Cancel the active stroke after a GPU brush error, which the commit returns: the CPU does not
    /// redo the GPU's work.
    fn fail_stroke(&mut self, error: String) -> EngineError {
        self.log.error("brush", format!("The stroke was not applied: {error}"));
        self.cancel_stroke();
        EngineError::Other(format!("The stroke was not applied: {error}"))
    }

    /// Abandon the active stroke (Esc).
    pub fn cancel_stroke(&mut self) {
        if let Some(st) = self.stroke.take() {
            let fed = self.fed_revisions(&st).into_iter().map(|(set, revision)| (set, revision, revision)).collect();
            self.mark_painted(st.ts, st.target, st.canvas.dirty.iter().copied(), false);
            if st.target.is_none() {
                self.quick_mask.revision = self.quick_mask.revision.wrapping_add(1);
            }
            if self.revision == st.start_revision {
                self.doc = st.before;
            } else if let Some(PaintTarget::Mask(effect)) = st.target
                && effect.0 >= st.before.project.next_id
            {
                self.remove_cancelled_mask_effect(effect, &st.before.project);
            }

            // A paint effect created by the stroke can get the same ID on a different owner
            for cache in &mut self.caches {
                cache.invalidate_paint_margin();
            }
            if let Some(cache) = self.caches.get(st.ts) {
                let revision = cache.material_revision;
                self.display_stroke_end =
                    Some(DisplayStrokeEnd { id: st.display_id, ts: st.ts, previous_revision: revision, revision, tiles: st.canvas.dirty, fed });
            }
        }
    }

    fn remove_cancelled_mask_effect(&mut self, effect: LayerId, before: &texturecraft_core::Project) {
        let owner = remove_stroke_mask_effect(&mut self.doc.project, before, effect);

        // Intervening edits may have captured the provisional effect in undo history
        for (_, snapshot) in self.undo.iter_mut().rev().take_while(|(_, snapshot)| snapshot.project.next_id > effect.0) {
            remove_stroke_mask_effect(&mut snapshot.project, before, effect);
        }

        if let Some(owner) = owner {
            for texture_set in self.doc.project.sets_drawing(owner) {
                if let Some(cache) = self.caches.get_mut(texture_set) {
                    cache.invalidate_all();
                }
            }
        }

        if self.target == StackTarget::Effect(effect) {
            self.target = StackTarget::Mask;
        }
    }

    /// Paint a whole stroke through viewport points (scripted strokes from CLI/MCP).
    pub fn stroke_points(&mut self, points: &[Vec2], viewport: Vec2) -> Result<usize> {
        let Some(first) = points.first() else { return Err(EngineError::Other("a stroke needs at least one point".into())) };
        self.begin_stroke(*first, viewport, 1.0)?;
        let mut hits = 0;
        for p in points.iter().skip(1) {
            if self.continue_stroke(*p, 1.0) {
                hits += 1;
            }
        }
        let stamps = self.stroke.as_ref().map(|s| s.stroke.stamps.len()).unwrap_or(0);
        self.end_stroke()?;
        let _ = hits;
        Ok(stamps)
    }

    /// Paint a 3D path in one stroke, using camera visibility only for screen-space samples.
    pub(crate) fn stroke_surface_points(&mut self, samples: impl Iterator<Item = SurfaceSample>, viewport: Vec2) -> Result<usize> {
        self.prepare_stroke_start()?;

        // Surface samples may be hidden from the camera
        self.start_stroke(viewport, false, None, false)?;
        let mut stamp_count = 0usize;
        for sample in samples {
            match sample {
                SurfaceSample::Screen(screen) => {
                    self.continue_stroke(screen, 1.0);
                }
                SurfaceSample::World(Some(hit)) => {
                    self.continue_stroke_with(false, |stroke, context| stroke.add_surface(context, hit, 1.0));
                }
                SurfaceSample::World(None) => {
                    if let Some(active) = self.stroke.as_mut() {
                        active.stroke.lift();
                    }
                }
            }

            // Only replayable strokes need their dabs after rasterization
            if let Some(active) = self.stroke.as_mut()
                && active.replay.is_none()
            {
                stamp_count = stamp_count.saturating_add(active.stroke.stamps.len());
                active.stroke.stamps.clear();
            }
        }

        let remaining = self.stroke.as_ref().map_or(0, |active| active.stroke.stamps.len());
        self.end_stroke()?;
        Ok(stamp_count.saturating_add(remaining))
    }

    /// Paint a whole 2D view stroke through texture coordinates. Returns the touched tiles.
    pub fn stroke_uv_points(&mut self, points: &[Vec2]) -> Result<usize> {
        let Some(first) = points.first() else { return Err(EngineError::Other("a stroke needs at least one point".into())) };
        self.begin_stroke_uv(*first, 1.0)?;
        for q in points.iter().skip(1) {
            self.continue_stroke_uv(*q, 1.0);
        }

        // The device stays until the commit, which reads a stencil's projection from it
        let device = self.take_device_stroke(None);
        let tiles = self.stroke_tiles();
        self.end_stroke_with(device)?;
        Ok(tiles)
    }

    /// The G-buffer of texture set `ts` and an empty canvas for a one-shot fill, limited by the
    /// quick mask unless the fill edits it.
    pub(crate) fn fill_canvas(&self, ts: usize) -> Result<(std::sync::Arc<texturecraft_geom::UvGBuffer>, StrokeCanvas)> {
        let gbuf = self.caches.get(ts).map(|c| c.gbuf.clone()).ok_or_else(|| EngineError::Other("texture set not ready".into()))?;
        let mut canvas = StrokeCanvas::new(gbuf.width, gbuf.height);
        if !self.quick_mask.editing {
            canvas.limit = self.stroke_limit(ts, (gbuf.width, gbuf.height));
        }
        Ok((gbuf, canvas))
    }

    /// Commit a one-shot fill with the tool's material (one undo step), or into the quick mask.
    pub(crate) fn commit_fill(&mut self, label: &str, ts: usize, canvas: &StrokeCanvas, gray: &MaskGray) -> Result<()> {
        if self.painting_paths {
            self.path_tiles.extend(canvas.dirty.iter().copied());
        }
        if self.quick_mask.editing {
            return self.paint_fill(ts, canvas, gray);
        }

        // Each fill is its own step, never merged into a box drag's step of the same label
        self.edit_merging(label, false, |session| session.paint_fill(ts, canvas, gray))
    }

    /// Paint a one-shot fill with the tool's material into the paint target, or into the quick mask while it is edited (no undo step)
    pub(crate) fn paint_fill(&mut self, ts: usize, canvas: &StrokeCanvas, gray: &MaskGray) -> Result<()> {
        let size = (canvas.alpha.width(), canvas.alpha.height());
        let opacity = self.tool.brush.opacity;
        let source = CommitSource {
            alpha: &canvas.alpha,
            tiles: &canvas.dirty,
            opacity,
            erase: false,
            per_texel: None,
            carried: None,
            carried_alpha: None,
            carried_mask: None,
        };
        if self.quick_mask.editing {
            self.commit_quick_mask(ts, size, source);
            return Ok(());
        }

        let target = self.paint_target()?;
        let values = self.stroke_values(target);
        match target {
            PaintTarget::Layer(id) => commit_layer(&mut self.doc.pixels, id, size, &values, source, &mut Staging::default()),
            PaintTarget::Mask(effect) => commit_mask(&mut self.doc.pixels, effect, size, gray, source, &mut Staging::default()),
        }

        Ok(())
    }

    /// Material picker: copy the material under the cursor into the tool's paint values
    pub fn color_pick(&mut self, screen: Vec2, viewport: Vec2) -> Result<BTreeMap<Channel, [f32; 3]>> {
        let picked = self.color_at(screen, viewport)?;
        self.tool.values.extend(&picked);
        self.tool.material = None;
        Ok(picked)
    }

    /// The composited value of every channel on the surface under `screen`, changing nothing (an eyedropper's read)
    pub fn color_at(&self, screen: Vec2, viewport: Vec2) -> Result<BTreeMap<Channel, [f32; 3]>> {
        let hit = self.pick(screen, viewport).ok_or_else(|| EngineError::Other("nothing under the cursor".into()))?;
        let texture_set = self.texture_set_of_material(hit.material).unwrap_or(self.ts());
        let cache = self.caches.get(texture_set).ok_or_else(|| EngineError::Other("texture set not ready".into()))?;

        let (width, height) = (cache.size.0 as f32, cache.size.1 as f32);
        let (x, y) = ((hit.uv.x * width).clamp(0.0, width - 1.0) as u32, (hit.uv.y * height).clamp(0.0, height - 1.0) as u32);

        self.document_sample(texture_set, x, y).ok_or_else(|| EngineError::Other("texture set not ready".into()))
    }

    /// The stroke canvas alpha of the active stroke (for overlays and tests).
    pub fn stroke_tiles(&self) -> usize {
        self.active_stroke_tiles().map_or(0, BTreeSet::len)
    }

    /// All coverage tiles in this stroke, including dabs an earlier frame attempted to draw.
    pub fn active_stroke_tiles(&self) -> Option<&BTreeSet<(u32, u32)>> {
        self.stroke.as_ref().map(|stroke| &stroke.canvas.dirty)
    }

    /// Where the Clone tool reads for destination `at` (texture coordinates), in texture
    /// coordinates: the source itself until the first stroke fixes the offset, or when `at` is
    /// None. None without a source or when that spot is outside the texture. The far edge
    /// (1.0) counts as inside, so the 2D marker shows a source set on the edge; reads of the
    /// surface use `clone_source_uv`, which stays half-open.
    pub fn clone_source_marker_uv(&self, at: Option<Vec2>) -> Option<Vec2> {
        let src = self.tool.clone_source?;
        if let (Some(offset), Some(p), Some(cache)) = (src.offset, at, self.caches.get(self.ts()))
            && !cache.composite.block_scales.layout().2.is_empty()
        {
            let layout = &cache.composite.block_scales;
            let [du, dv] = clone_view_offset(layout, src.uv, offset);
            let [u, v] = layout.view_uv(p.to_array(), p.to_array());
            let view = [u + du, v + dv];
            return view.iter().all(|v| (0.0..=1.0).contains(v)).then(|| Vec2::from_array(layout.atlas_uv(view)));
        }

        self.clone_source_at(at)
    }

    fn clone_source_at(&self, at: Option<Vec2>) -> Option<Vec2> {
        let src = self.tool.clone_source?;
        let uv = match (src.offset, at) {
            (Some(o), Some(p)) => Vec2::new(p.x + o[0], p.y + o[1]),
            _ => Vec2::from(src.uv),
        };
        ((0.0..=1.0).contains(&uv.x) && (0.0..=1.0).contains(&uv.y)).then_some(uv)
    }

    /// Like `clone_source_marker_uv`, but half-open: None on the far edge, where the G-buffer
    /// has no texel.
    pub fn clone_source_uv(&self, at: Option<Vec2>) -> Option<Vec2> {
        self.clone_source_at(at).filter(|uv| uv.x < 1.0 && uv.y < 1.0)
    }

    /// Where the Clone tool reads for destination `at` (texture coordinates) as a surface
    /// point: the source itself until the first stroke fixes the offset, or when `at` is None.
    pub fn clone_source_point(&self, at: Option<Vec2>) -> Option<texturecraft_geom::glam::Vec3> {
        let uv = self.clone_source_uv(at)?;
        let g = &self.caches.get(self.ts())?.gbuf;
        let (x, y) = ((uv.x * g.width as f32) as usize, (uv.y * g.height as f32) as usize);
        Some(g.surface(&self.mesh, y * g.width as usize + x)?.pos)
    }

    pub fn selected_layer_id(&self) -> Option<LayerId> {
        self.selected_layer()
    }
}

/// Check that some rasterized paint survives the stencil before writing tiles or history.
fn stencil_allows_stroke(source: CommitSource) -> bool {
    use texturecraft_texel::{TILE, from_u16};

    let Some(sample_stencil) = source.per_texel else { return true };
    let opacity = source.opacity.clamp(0.0, 1.0);
    source.tiles.iter().any(|&(tile_x, tile_y)| {
        source.alpha.tile(tile_x, tile_y).is_some_and(|alpha| {
            alpha.iter().enumerate().any(|(index, &coverage)| {
                let weight = from_u16(coverage) * opacity;
                if weight <= 0.0 {
                    return false;
                }

                let x = tile_x * TILE + index as u32 % TILE;
                let y = tile_y * TILE + index as u32 / TILE;
                sample_stencil(x, y).is_some_and(|(_, factor)| weight * factor > 0.0)
            })
        })
    })
}

/// Run `f` with `stroke` as a commit source over `tiles` (the stencil's alpha and, on the Projection tool, its colors come from the surface under each texel)
fn with_commit_source<R>(
    stroke: &ActiveStroke,
    gbuffer: Option<&texturecraft_geom::UvGBuffer>,
    mesh: &texturecraft_geom::Mesh,
    tiles: &BTreeSet<(u32, u32)>,
    projection: Option<&ProjectedTiles>,
    f: impl FnOnce(CommitSource) -> R,
) -> R {
    let stencil_fn = |x: u32, y: u32| -> Option<(Option<[f32; 3]>, f32)> {
        if let Some(projection) = projection {
            let tile = projection.get(&(x / TILE, y / TILE))?;
            let offset = ((y % TILE) * TILE + x % TILE) as usize;
            let &[red, green, blue, alpha] = tile.get(offset)?;

            // A mask stencil's sample carries its factor in alpha and no pigment
            let colors = stroke.stencil.as_ref().is_some_and(|stencil| stencil.colors);
            return Some((colors.then_some([red, green, blue]), alpha));
        }

        stroke.stencil.as_ref()?.paint_texel(x, y, || {
            let gbuffer = gbuffer?;
            Some(gbuffer.surface(mesh, (y * gbuffer.width + x) as usize)?.pos)
        })
    };
    let per_texel: Option<texturecraft_paint::TexelFn> = if stroke.stencil.is_some() { Some(&stencil_fn) } else { None };

    let carried = stroke.canvas.pickup.as_ref().map(|pickup| &pickup.values);
    let carried_mask = stroke.canvas.pickup.as_ref().and_then(|pickup| pickup.mask_values());
    let carried_alpha = stroke.canvas.pickup.as_ref().and_then(|pickup| pickup.channel_alphas());
    f(CommitSource {
        alpha: &stroke.canvas.alpha,
        tiles,
        opacity: stroke.stroke.settings.opacity,
        erase: stroke.erase,
        per_texel,
        carried,
        carried_alpha,
        carried_mask,
    })
}

fn remove_stroke_mask_effect(project: &mut texturecraft_core::Project, before: &texturecraft_core::Project, effect: LayerId) -> Option<LayerId> {
    let (owner, _) = project.effect(effect)?;
    let layer = project.layers.get_mut(&owner)?;
    let mask = layer.mask.as_mut()?;
    let index = mask.effects.iter().position(|entry| entry.id == effect)?;
    mask.effects.remove(index);

    // A newly allocated black mask can be removed only while its other settings are untouched
    if before.layers.get(&owner).is_some_and(|previous| previous.mask.is_none()) && *mask == Mask::new(MaskBackground::Black) {
        layer.mask = None;
    }

    Some(owner)
}

#[cfg(test)]
mod tests {
    mod idle_brush;
    use idle_brush::IdleBrush;
    mod idle_stroke;
    use idle_stroke::IdleStroke;
    mod pickup_source_recorder;
    use pickup_source_recorder::PickupSourceRecorder;
    mod counting_stroke;
    use counting_stroke::CountingStroke;
    mod counting_brush;
    use counting_brush::CountingBrush;

    use serde_json::{Value, json};
    use texturecraft_core::{Channel, LayerId};
    use texturecraft_geom::glam::Vec2;

    use crate::{Session, StackTarget, execute};

    fn released_stroke_with_finished_bake(release_ink: bool) -> (Session, super::PreparePaint) {
        use texturecraft_core::{BakeResolution, BakedMap};

        let mut session = Session::new_project("Paint and bake", texturecraft_geom::primitives::plane(1.0, 1), "builtin:plane", None, 256).unwrap();
        session.doc.project.texture_sets[0].bake.common.resolution = BakeResolution::R16;
        let task = session.bake_task_only(0, BakedMap::Normal).unwrap();
        let baked = task.run_streaming(&crate::bake::Progress::new(), &mut |_| {}).unwrap();
        let device = std::sync::Arc::new(CountingBrush { release_ink, ..Default::default() });
        session.brush_device = Some(crate::brush_device::BrushBackend { device, surface: std::sync::Arc::downgrade(&session.caches[0].gbuf) });

        session.begin_stroke_uv(Vec2::splat(0.5), 1.0).unwrap();
        let release = session.prepare_paint_release().unwrap();
        session.apply_streamed_bake(0, baked).unwrap();

        assert!(session.baked(0).is_some_and(|map| map.maps.contains_key(&BakedMap::Normal)));
        (session, release)
    }

    #[test]
    fn a_released_stroke_does_not_retain_unrelated_paint_after_closing() {
        use std::sync::Arc;

        let mut session = Session::new_project("Release after close", texturecraft_geom::primitives::plane(1.0, 1), "builtin:plane", None, 256).unwrap();
        let other_layer = session.selected_layer().unwrap();
        let image = session.doc.pixels.layer_mut(other_layer, Channel::BaseColor, (256, 256));
        image.set(1, 1, &[0, 0, 0, u16::MAX]);
        let other_tile = Arc::downgrade(image.tile_handle(0, 0).unwrap());
        execute(&mut session, "layer.add.paint", &Value::Null).unwrap();
        let device = Arc::new(CountingBrush { release_ink: true, ..Default::default() });
        session.brush_device = Some(crate::brush_device::BrushBackend { device, surface: Arc::downgrade(&session.caches[0].gbuf) });

        session.begin_stroke_uv(Vec2::splat(0.5), 1.0).unwrap();
        let release = session.prepare_paint_release().unwrap();
        session.cancel_stroke();
        drop(session);

        assert!(other_tile.upgrade().is_none());
        assert!(release.run().is_ok());
    }

    #[test]
    fn an_empty_released_stroke_preserves_a_finished_bake() {
        use texturecraft_core::BakedMap;

        let (mut session, release) = released_stroke_with_finished_bake(false);

        session.finish_paint_release(release.run().unwrap()).unwrap();

        assert!(session.baked(0).is_some_and(|map| map.maps.contains_key(&BakedMap::Normal)), "empty paint discarded the completed bake");
        assert!(!session.stroke_active());
    }

    #[test]
    fn a_stale_released_stroke_leaves_the_edit_and_its_undo_step_intact() {
        use texturecraft_core::BakedMap;

        let (mut session, release) = released_stroke_with_finished_bake(true);
        let bake_step = session.undo_label().unwrap().to_owned();

        let result = session.finish_paint_release(release.run().unwrap());

        assert!(result.is_err(), "paint prepared before the edit was committed");
        assert_eq!(session.undo_label(), Some(bake_step.as_str()));
        assert!(session.baked(0).is_some_and(|map| map.maps.contains_key(&BakedMap::Normal)));
        assert!(!session.stroke_active());

        session.begin_stroke_uv(Vec2::splat(0.5), 1.0).unwrap();
        let retry = session.prepare_paint_release().unwrap();
        execute(&mut session, "tool.brush", &json!({"size": 30.0})).unwrap();
        session.finish_paint_release(retry.run().unwrap()).unwrap();

        assert_ne!(session.undo_label(), Some(bake_step.as_str()));
        session.undo().unwrap();

        assert!(session.baked(0).is_some_and(|map| map.maps.contains_key(&BakedMap::Normal)));
    }

    /// A GPU smudge or clone leaves its source to the GPU compositor (the CPU composites none of
    /// it): a smudge on a Pass through layer (it smears the stack) and on a mask, a clone of the
    /// composite and a brush material's pattern; when the device refuses to composite the
    /// material, the CPU evaluates the source and the GPU brush still paints the stroke. A smudge
    /// of a layer's own paint deposits per channel where the layer has it: the device takes its
    /// per-channel coverage
    #[test]
    fn a_gpu_pickup_leaves_its_source_to_the_gpu_compositor() {
        for kind in ["smudge", "mask smudge", "clone", "pattern", "own paint smudge"] {
            let mut s = Session::new_project("t", texturecraft_geom::primitives::plane(1.0, 1), "builtin:plane", None, 256).unwrap();
            if kind == "mask smudge" {
                execute(&mut s, "layer.add.fill", &json!({"color": [1.0, 0.0, 0.0]})).unwrap();
                execute(&mut s, "mask.add.black", &json!({})).unwrap();
            } else {
                execute(&mut s, "layer.add.paint", &Value::Null).unwrap();
            }
            if kind == "smudge" {
                execute(&mut s, "layer.blend", &json!({"channel": "all", "mode": "passthrough"})).unwrap();
            }
            match kind {
                "clone" => {
                    execute(&mut s, "tool.clone", &json!({})).unwrap();
                    s.tool.clone_source = Some(crate::session::CloneSource { uv: [0.3, 0.5], offset: None });
                }
                "pattern" => {
                    execute(&mut s, "tool.paint", &json!({})).unwrap();
                    execute(&mut s, "tool.material", &json!({"material": "cobblestone"})).unwrap();
                }
                _ => {
                    execute(&mut s, "tool.smudge", &json!({})).unwrap();
                }
            }
            s.update();

            for refuse in [false, true] {
                let recorder = std::sync::Arc::new(PickupSourceRecorder { refuse, composited: Default::default() });
                s.brush_device = Some(crate::brush_device::BrushBackend { device: recorder.clone(), surface: std::sync::Arc::downgrade(&s.caches[0].gbuf) });
                s.begin_stroke_uv(Vec2::splat(0.5), 1.0).unwrap();
                if kind == "own paint smudge" {
                    // The device drags the layer's own paint with its per-channel coverage
                    assert_eq!(*recorder.composited.lock().unwrap(), vec![false], "the device starts for a smudge of the layer's own paint");
                    let source = s.stroke.as_ref().and_then(|stroke| stroke.canvas.pickup.as_ref()).and_then(texturecraft_paint::Pickup::smudge_source);
                    assert!(source.is_some_and(|source| source.coverage.is_some()), "with its per-channel coverage");
                    assert!(s.stroke.as_ref().is_some_and(|stroke| stroke.device.is_some()));
                    assert!(!s.log.entries().iter().any(|entry| entry.message.starts_with("Brush: CPU")));
                    s.cancel_stroke();
                    continue;
                }

                let expected = if refuse { vec![true, false] } else { vec![true] };
                assert_eq!(*recorder.composited.lock().unwrap(), expected, "{kind}, refused {refuse}");
                let refused = s.log.entries().iter().any(|entry| entry.message.starts_with("GPU brush could not start"));
                assert!(!refused, "{kind}, refused {refuse}: the GPU brush paints it");
                s.cancel_stroke();
            }
        }
    }

    /// A GPU smudge or clone reads its carried values back once, when it commits, not after
    /// every batch of dabs (the live compositor reads them on the device)
    #[test]
    fn a_device_pickup_reads_its_values_back_only_at_the_commit() {
        for tool in ["tool.smudge", "tool.clone"] {
            let mut s = Session::new_project("t", texturecraft_geom::primitives::plane(1.0, 1), "builtin:plane", None, 256).unwrap();
            execute(&mut s, "layer.add.paint", &Value::Null).unwrap();

            // A Pass through layer's smudge smears the stack, which the device carries
            execute(&mut s, "layer.blend", &json!({"channel": "all", "mode": "passthrough"})).unwrap();
            execute(&mut s, tool, &json!({})).unwrap();
            s.tool.clone_source = Some(crate::session::CloneSource { uv: [0.3, 0.5], offset: None });
            s.update();
            let (appends, reads) = (std::sync::Arc::default(), std::sync::Arc::<std::sync::atomic::AtomicUsize>::default());
            let device =
                std::sync::Arc::new(CountingBrush { appends: std::sync::Arc::clone(&appends), reads: std::sync::Arc::clone(&reads), ..Default::default() });
            s.brush_device = Some(crate::brush_device::BrushBackend { device, surface: std::sync::Arc::downgrade(&s.caches[0].gbuf) });
            s.begin_stroke_uv(Vec2::new(0.5, 0.5), 1.0).unwrap();
            for step in 1..8 {
                s.continue_stroke_uv(Vec2::new(0.5 + step as f32 * 0.03, 0.5), 1.0);
            }
            let load = |count: &std::sync::atomic::AtomicUsize| count.load(std::sync::atomic::Ordering::Relaxed);
            assert!(load(&appends) > 1, "{tool}: the stroke paints several batches on the device");
            assert_eq!(load(&reads), 0, "{tool}: no readback while the stroke paints");
            s.end_stroke().unwrap();
            assert_eq!(load(&reads), 1, "{tool}: one readback at the commit");
        }
    }

    /// A GPU stroke with a library alpha leaves the tip to the device; a CPU stroke renders it
    #[test]
    fn only_a_cpu_stroke_renders_the_library_alpha_image() {
        let mut s = Session::new_project("t", texturecraft_geom::primitives::plane(1.0, 1), "builtin:plane", None, 256).unwrap();
        execute(&mut s, "layer.add.paint", &Value::Null).unwrap();
        s.tool.brush.alpha_library = texturecraft_paint::alphas::library().first().map(|alpha| alpha.id.clone());
        s.update();

        for device in [true, false] {
            s.brush_device = device
                .then(|| crate::brush_device::BrushBackend { device: std::sync::Arc::new(IdleBrush), surface: std::sync::Arc::downgrade(&s.caches[0].gbuf) });
            s.begin_stroke_uv(Vec2::splat(0.5), 1.0).unwrap();
            let stroke = s.stroke.as_ref().unwrap();
            assert_eq!(stroke.device.is_some(), device);
            assert_eq!(stroke.library_alpha.is_some(), !device, "device stroke: {device}");

            // A stroke the viewport moves to the CPU mid-way gets the image for its remaining dabs
            s.materialize_device_stroke(Some("a test"));
            assert!(s.stroke.as_ref().unwrap().library_alpha.is_some(), "device stroke: {device}");
            s.cancel_stroke();
        }
    }

    /// A mask stroke the stencil rejects rolls its new paint effect back; the paint margin cached
    /// for that effect must go too, since the ID is handed out again on another layer
    #[test]
    fn a_stencil_rejected_mask_stroke_does_not_reuse_its_paint_margin() {
        let mut s = Session::new_project("t", texturecraft_geom::primitives::plane(1.0, 1), "builtin:plane", None, 256).unwrap();
        execute(&mut s, "layer.add.fill", &json!({"color": [1.0, 0.0, 0.0]})).unwrap();
        let plain = s.selected_layer().unwrap();
        execute(&mut s, "mask.add.black", &Value::Null).unwrap();
        execute(&mut s, "layer.add.fill", &json!({"color": [1.0, 0.0, 0.0]})).unwrap();
        let blurred = s.selected_layer().unwrap();
        execute(&mut s, "mask.add.black", &Value::Null).unwrap();
        let filter = execute(&mut s, "effect.add.filter", &json!({"filter": "blur", "radius": 32.0})).unwrap();
        let filter = LayerId(filter["effect"].as_u64().unwrap());
        s.tool.brush.size = 0.01;
        s.tool.mask_value = 1.0;
        s.update();

        // A fully transparent stencil rejects every dab of the Projection tool
        let blocked = image::RgbaImage::from_pixel(16, 16, image::Rgba([0, 0, 0, 0]));
        let mut png = Vec::new();
        blocked.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let name = s.import_resource_bytes("blocked.png", png).unwrap();

        let uv = Vec2::new(58.0 / 256.0, 96.0 / 256.0);
        execute(&mut s, "layer.select", &json!({"layer": plain.0})).unwrap();
        s.target = StackTarget::Mask;
        execute(&mut s, "tool.select", &json!({"tool": "projection"})).unwrap();
        execute(&mut s, "tool.stencil", &json!({"image": name, "scale": 1.0, "tile": true})).unwrap();
        let history = s.history_labels();
        s.begin_stroke_uv(uv, 1.0).unwrap();
        s.update();
        s.end_stroke().unwrap();
        s.update();
        assert_eq!(s.history_labels(), history, "the rejected stroke left no history");
        execute(&mut s, "tool.select", &json!({"tool": "paint"})).unwrap();

        execute(&mut s, "layer.select", &json!({"layer": blurred.0})).unwrap();
        s.target = StackTarget::Effect(filter);
        s.begin_stroke_uv(uv, 1.0).unwrap();
        assert_eq!(s.stroke_tiles(), 1, "the brush stays on one side of the tile boundary");
        s.end_stroke().unwrap();
        s.update();
        let incremental = s.caches[0].composite.clone();

        s.caches[0].invalidate_all();
        s.update();
        let recomposited = s.caches[0].composite.clone();
        assert!(recomposited.value(Channel::BaseColor, 64, 96)[0] > 0.5, "the blur reaches the neighbouring tile");
        assert_eq!(incremental.value(Channel::BaseColor, 64, 96), recomposited.value(Channel::BaseColor, 64, 96));
        assert!(incremental == recomposited, "the complete cache matches a full recomposite");
    }
}
