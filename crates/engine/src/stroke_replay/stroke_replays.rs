use super::{
    ARCHIVE_VERSION, ArchivedTarget, Journal, Packer, RecordedMesh, RecordedPaint, RecordedTarget, ReplayArchive, ReplayScene, ResizeReplays, fingerprint,
    images, ordinary_set, output_of, set_of,
};
use std::sync::{Arc, atomic::Ordering::Relaxed};
use texturecraft_bake::Progress;
use texturecraft_compose::{PaintTarget, PixelStore};
use texturecraft_core::Project;
use texturecraft_formats::{FormatError, StrokeReplayData};
use texturecraft_geom::Mesh;

#[derive(Clone, Debug, Default)]
pub(crate) struct StrokeReplays(pub(super) Arc<Journal>);

impl StrokeReplays {
    pub(crate) fn can_record(project: &Project, target: PaintTarget, ts: usize) -> bool {
        ordinary_set(project, target).is_some_and(|(set, _)| set == ts)
    }

    /// Whether this commit invalidated an existing replay history for its target.
    pub(crate) fn commit(
        &mut self,
        target: PaintTarget,
        operation: Option<RecordedPaint>,
        before: &PixelStore,
        after: &PixelStore,
        mesh: &Arc<Mesh>,
        material: usize,
    ) -> bool {
        let prior = self.0.targets.get(&target);
        let operation = operation.filter(|op| {
            op.valid()
                && prior.map_or_else(
                    || images(target, before).all(|(_, img)| img.allocated_count() == 0),
                    |prior| prior.describes(target, before) && self.compatible_world(prior, mesh, material),
                )
                && op
                    .placement
                    .world_material()
                    .is_none_or(|recorded_material| recorded_material == material && self.0.world_mesh.as_ref().is_none_or(|recorded| recorded.matches(mesh)))
        });
        match operation {
            Some(operation) => {
                let journal = Arc::make_mut(&mut self.0);
                let world_material = operation.placement.world_material();
                if world_material.is_some() {
                    journal.world_mesh.get_or_insert_with(|| RecordedMesh::new(mesh));
                }
                let record =
                    journal.targets.entry(target).or_insert_with(|| RecordedTarget { operations: Arc::default(), world_material: None, output: Vec::new() });
                record.world_material = world_material.or(record.world_material);
                Arc::make_mut(&mut record.operations).push(Arc::new(operation));
                record.output = output_of(target, after);
                false
            }
            None if prior.is_some() => {
                self.forget(target);
                true
            }
            None => false,
        }
    }

    fn forget(&mut self, target: PaintTarget) {
        let journal = Arc::make_mut(&mut self.0);
        if let Some(prior) = journal.targets.remove(&target)
            && prior.world_material.is_some()
            && !journal.targets.values().any(|target| target.world_material.is_some())
        {
            journal.world_mesh = None;
        }
    }

    /// Rebind replay to identical geometry, or keep just the raster when coverage changes
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn discard_for_mesh_change(&mut self, previous: &Arc<Mesh>, replacement: &Arc<Mesh>) -> bool {
        if self.0.targets.is_empty() {
            return false;
        }

        if previous.same_paint_geometry(replacement) {
            if self.0.world_mesh.as_ref().is_some_and(|recorded| recorded.matches(previous)) {
                // Equal geometry can still differ in the float bits used by the archive fingerprint
                Arc::make_mut(&mut self.0).world_mesh = Some(RecordedMesh::new(replacement));
            }

            return false;
        }

        *self = Self::default();
        true
    }

    /// Forget targets edited by other tools without losing any raster paint.
    pub(crate) fn discard_stale(&mut self, project: &Project, pixels: &PixelStore, mesh: &Arc<Mesh>) -> bool {
        let mut discarded = false;
        let stale: Vec<_> = self
            .0
            .targets
            .iter()
            .filter_map(|(&target, record)| {
                if ordinary_set(project, target).is_some_and(|(_, material)| record.describes(target, pixels) && self.compatible_world(record, mesh, material))
                {
                    return None;
                }

                Some((target, set_of(project, target).is_some()))
            })
            .collect();
        for (target, raster_remains) in stale {
            discarded |= raster_remains;
            self.forget(target);
        }
        discarded
    }

    fn compatible_world(&self, target: &RecordedTarget, mesh: &Arc<Mesh>, material: usize) -> bool {
        target.world_material.is_none_or(|expected| expected == material && self.0.world_mesh.as_ref().is_some_and(|recorded| recorded.matches(mesh)))
    }

    pub(crate) fn prepare_resize(&self, project: &Project, pixels: &PixelStore, ts: usize, scene: &ReplayScene<'_>, progress: &Progress) -> ResizeReplays {
        let mut prepared = ResizeReplays::default();
        for (&target, record) in &self.0.targets {
            if progress.cancel.load(Relaxed) {
                break;
            }

            if !Self::can_record(project, target, ts) || !record.describes(target, pixels) || !self.compatible_world(record, scene.mesh, scene.material) {
                continue;
            }

            prepared.replay.push((target, record.operations.clone()));
        }
        prepared
    }

    pub(super) fn finish_replay(&mut self, target: PaintTarget, pixels: &PixelStore) {
        if let Some(record) = Arc::make_mut(&mut self.0).targets.get_mut(&target) {
            record.output = output_of(target, pixels);
        }
    }
}

impl StrokeReplays {
    pub(crate) fn archive(&self, project: &Project, pixels: &PixelStore, mesh: &Arc<Mesh>) -> Option<StrokeReplayData> {
        let targets: Vec<_> = self
            .0
            .targets
            .iter()
            .filter(|(target, record)| {
                ordinary_set(project, **target).is_some_and(|(_, material)| record.describes(**target, pixels) && self.compatible_world(record, mesh, material))
            })
            .map(|(&target, record)| {
                let checkpoint: Vec<_> = images(target, pixels).map(|(channel, image)| (channel, image.clone())).collect();
                (target, record.operations.clone(), checkpoint, record.world_material.is_some())
            })
            .collect();
        (!targets.is_empty()).then(|| {
            let world_mesh =
                targets.iter().any(|(_, _, _, has_world)| *has_world).then(|| self.0.world_mesh.as_ref().map(|state| (state.clone(), mesh.clone()))).flatten();
            StrokeReplayData::snapshot(move || {
                let world_mesh = world_mesh.as_ref().map(|(state, mesh)| state.fingerprint(mesh));
                let mut packer = Packer::default();
                let targets = targets
                    .iter()
                    .map(|(target, operations, checkpoint, _)| ArchivedTarget {
                        target: (*target).into(),
                        raster: checkpoint.iter().map(|(channel, image)| (*channel, fingerprint(image))).collect(),
                        operations: operations.iter().map(|operation| packer.pack(operation)).collect(),
                    })
                    .collect();
                packer.finish(ARCHIVE_VERSION, world_mesh, targets).map_err(|error| FormatError::Invalid(error.to_string()))
            })
        })
    }

    pub(crate) fn load(data: &StrokeReplayData, project: &Project, pixels: &PixelStore, mesh: &Arc<Mesh>) -> (Self, bool) {
        let archive = data.bytes().ok().and_then(|bytes| {
            if super::replay_pack::is_packed(&bytes) {
                super::replay_pack::unpack(&bytes)
            } else {
                serde_json::from_slice::<ReplayArchive<RecordedPaint>>(&bytes).ok()
            }
        });
        let Some(archive) = archive.filter(|archive| (1..=ARCHIVE_VERSION).contains(&archive.version)) else {
            return (Self::default(), true);
        };

        let state = RecordedMesh::new(mesh);
        let matching_mesh = archive.world_mesh.is_some_and(|fingerprint| fingerprint == state.fingerprint(mesh));
        let mut journal = Journal::default();
        let mut ignored = false;
        for record in archive.targets {
            let target = record.target.into();
            let world_material = record.operations.iter().find_map(|operation| operation.placement.world_material());
            let acceptable = !record.operations.is_empty()
                && record.operations.iter().all(RecordedPaint::valid)
                && !journal.targets.contains_key(&target)
                && (world_material.is_none() || matching_mesh)
                && ordinary_set(project, target)
                    .is_some_and(|(_, expected)| record.operations.iter().all(|op| op.placement.world_material().is_none_or(|material| material == expected)));
            if !acceptable || images(target, pixels).map(|(channel, image)| (channel, fingerprint(image))).ne(record.raster) {
                ignored = true;
                continue;
            }

            if world_material.is_some() {
                journal.world_mesh.get_or_insert_with(|| state.clone());
            }
            journal.targets.insert(
                target,
                RecordedTarget {
                    operations: Arc::new(record.operations.into_iter().map(Arc::new).collect()),
                    world_material,
                    output: output_of(target, pixels),
                },
            );
        }
        (Self(Arc::new(journal)), ignored)
    }
}
