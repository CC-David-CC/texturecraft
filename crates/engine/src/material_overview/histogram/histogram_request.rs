use super::{
    AtomicBool, Channel, ChannelKind, CompareSource, CompositeDevice, CompositeJob, ContentsOffset, EffectKind, GpuFailure, HistogramInput, LayerId, LayerKind,
    Ordering, OverviewSnapshot, PanelHistogram, Project, Session, StackKey, ThumbOutput, ThumbPlan, ThumbTarget,
};

#[derive(Clone, Copy, PartialEq, Eq)]
/// Sampled properties previews. Explicit engine histogram commands retain their original semantics.
pub enum HistogramRequest {
    Levels(LayerId, Channel),
    CombinedLevels(LayerId, Channel),
    Compare(LayerId),
}

impl HistogramRequest {
    pub(super) fn effect(self) -> LayerId {
        match self {
            Self::Levels(effect, _) | Self::CombinedLevels(effect, _) | Self::Compare(effect) => effect,
        }
    }

    /// Whether this effect can supply the visible panel or an explicit Auto action.
    pub fn is_visible(self, session: &Session) -> bool {
        self.visible_owner(session.solo_view().as_ref().unwrap_or(&session.doc.project)).is_some()
    }

    fn visible_owner(self, project: &Project) -> Option<(LayerId, usize, bool, &EffectKind)> {
        let (owner, effect) = project.effect(self.effect())?;
        let (ts, mut parent, _) = project.locate(owner)?;
        let layer = project.layers.get(&owner)?;
        let mask = layer.mask.as_ref().filter(|m| m.effects.iter().any(|e| e.id == effect.id));
        if !effect.visible || !layer.visible || mask.is_some_and(|m| !m.enabled) {
            return None;
        }

        while let Some(id) = parent {
            if !project.layers.get(&id)?.visible {
                return None;
            }

            parent = project.locate(id)?.1;
        }

        Some((owner, ts, mask.is_some(), &effect.kind))
    }

    /// A bounded overview and the identity of its inputs, only for a visible, enabled effect.
    pub fn snapshot(self, session: &Session) -> Option<(HistogramInput, OverviewSnapshot)> {
        let (input, snapshot) = self.snapshot_if_changed(session, None)?;
        Some((input, snapshot?))
    }

    /// Compare the sampled inputs before retaining the document data needed by a worker.
    pub fn snapshot_if_changed(self, session: &Session, previous: Option<&HistogramInput>) -> Option<(HistogramInput, Option<OverviewSnapshot>)> {
        let solo = session.solo_view();
        let project = solo.as_ref().unwrap_or(&session.doc.project);
        let (owner, ts, mask, kind) = self.visible_owner(project)?;
        session.caches.get(ts)?;

        let (compare, levels_components) = match (self, kind) {
            (Self::Compare(_), EffectKind::Compare { left, right, channel, value, .. }) => {
                (Some((*left, *right, *channel, if [*left, *right].contains(&CompareSource::Constant) { value.to_bits() } else { 0 })), None)
            }
            (Self::Levels(..), EffectKind::Levels(_)) => (None, None),
            (Self::CombinedLevels(_, channel), EffectKind::Levels(levels)) if !mask && channel.kind() == ChannelKind::Color && levels.remaps(channel) => {
                (None, Some((levels.rgb, levels.clamp)))
            }
            _ => return None,
        };

        let mut cut = project.clone();
        let owner_layer = cut.layers.get_mut(&owner)?;
        let stages = if mask { &mut owner_layer.mask.as_mut()?.effects } else { &mut owner_layer.content_effects };
        stages.truncate(stages.iter().position(|e| e.id == self.effect())?);
        stages.retain(|e| e.visible);
        let independent_mask = mask
            && stages.iter().all(|e| !e.kind.reads_stack() && !e.reads(None))
            && compare.is_none_or(|(a, b, _, _)| [a, b].iter().all(|s| matches!(s, CompareSource::ThisMask | CompareSource::Constant)));
        if independent_mask {
            owner_layer.content_effects.clear();
            owner_layer.kind = LayerKind::Paint;
            owner_layer.channels.clear();
        }
        let independent = independent_mask
            || (!mask
                && !owner_layer.reads_stack()
                && !owner_layer.content_effects.iter().any(|e| matches!(e.kind, EffectKind::Filter(texturecraft_core::Filter::EnvironmentLighting { .. }))));

        // Parent placement still affects isolated inputs
        let placement = cut.contents_around(owner);
        let mut top = owner;
        while let Some((_, Some(group), i)) = cut.locate(top) {
            if let LayerKind::Group { children, .. } = &mut cut.layers.get_mut(&group)?.kind {
                children.truncate(i + 1);
            }
            top = group;
        }
        let (_, _, i) = cut.locate(top)?;
        cut.texture_sets[ts].stack.truncate(i + 1);
        let roots = if independent { std::slice::from_ref(&owner) } else { &cut.texture_sets[ts].stack };
        let empty_bakes = Default::default();
        let baked = session.baked(ts).unwrap_or(&empty_bakes);
        let stack = StackKey::new(&cut, &session.doc.pixels, baked, &session.images, ts, roots)?;
        let input = HistogramInput { stack, placement, compare, levels_components };
        drop(cut);

        if previous == Some(&input) {
            return Some((input, None));
        }

        // Single-threaded web builds sample a smaller overview between frames
        const SAMPLE_EDGE_TEXELS: u32 = if cfg!(target_arch = "wasm32") { 64 } else { 128 };
        let snapshot = session.overview_snapshot_with_project(ts, SAMPLE_EDGE_TEXELS, solo.unwrap_or_else(|| session.doc.project.clone()))?;
        Some((input, Some(snapshot)))
    }

    pub fn count(self, snap: &OverviewSnapshot, device: Option<&dyn CompositeDevice>, cancel: &AtomicBool) -> Result<Option<PanelHistogram>, String> {
        if cancel.load(Ordering::Acquire) {
            return Ok(None);
        }

        if let (Self::Levels(effect, channel), Some(device)) = (self, device) {
            let (owner, _) = snap.project.effect(effect).ok_or("missing levels effect")?;
            let mut cut = snap.project.clone();
            let layer = cut.layers.get_mut(&owner).ok_or("missing levels owner")?;
            let output = if let Some((mask, i)) = layer.mask.as_mut().and_then(|m| m.effects.iter().position(|e| e.id == effect).map(|i| (m, i))) {
                mask.effects.truncate(i);
                Some(ThumbOutput::Mask(owner))
            } else {
                let i = layer.content_effects.iter().position(|e| e.id == effect).ok_or("missing content levels")?;
                layer.content_effects.truncate(i);

                // A flat thumbnail would also accumulate any surrounding draws kept for anchor inputs
                let lights = layer
                    .content_effects
                    .iter()
                    .any(|e| e.visible && matches!(e.kind, EffectKind::Filter(texturecraft_core::Filter::EnvironmentLighting { .. })));
                let plan = ThumbPlan::new(&cut, snap.ts, ThumbTarget::Content { layer: owner, channel });
                plan.filter(|p| {
                    !lights && p.draws_alone(snap.ts) && cut.contents_around(owner) == ContentsOffset::default() && channel.kind() != ChannelKind::NormalMap
                })
                .map(|p| {
                    cut = p.project;
                    p.output
                })
            };
            if let Some(output) = output {
                let job = CompositeJob {
                    project: &cut,
                    ts: snap.ts,
                    pixels: &snap.pixels,
                    mesh: &snap.mesh,
                    gbuf: &snap.gbuf,
                    baked: &snap.baked,
                    images: &snap.images,
                    shift: snap.shift,
                    padding: None,
                    cancel: Some(cancel),
                };
                match device.histogram(&job, output) {
                    Ok(h) => {
                        if crate::log::gpu_diagnostics_enabled() {
                            crate::log::SessionLog::new().performance(format!("Levels histogram GPU: {} covered samples", h.luminance.iter().sum::<u32>()));
                        }
                        return Ok(Some(PanelHistogram::Levels(h)));
                    }
                    Err(GpuFailure::Device(e)) => return Err(e),
                    Err(GpuFailure::Refused(_)) => {}
                }
            }
        }
        if cancel.load(Ordering::Acquire) {
            return Ok(None);
        }

        if crate::log::gpu_diagnostics_enabled() {
            crate::log::SessionLog::new().performance("Properties histogram CPU worker: reduced grid");
        }
        Ok(snap.with_reduced_inputs(|inputs, _| match self {
            Self::Levels(effect, channel) => texturecraft_compose::effect_histogram(inputs, effect, channel, 64).map(PanelHistogram::Levels),
            Self::CombinedLevels(effect, channel) => texturecraft_compose::combined_levels_histogram(inputs, effect, channel, 64).map(PanelHistogram::Levels),
            Self::Compare(effect) => texturecraft_compose::compare_histograms(inputs, effect, 64).map(PanelHistogram::Compare),
        }))
    }
}
