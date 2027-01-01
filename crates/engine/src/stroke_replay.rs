//! Ordered paint operations and the raster images they completely describe.

use texturecraft_compose::{PaintTarget, PixelStore};
use texturecraft_core::{Channel, EffectKind, LayerKind, Project};
use texturecraft_geom::glam::Vec2;
use texturecraft_paint::UvStamp;
use texturecraft_texel::{TileIdentity, TileImage};

mod archived_target;
mod fingerprint;
mod journal;
mod paint_placement;
mod recorded_mesh;
mod recorded_paint;
mod recorded_target;
mod recorded_uv_dab;
mod replay_archive;
mod replay_dabs;
mod replay_pack;
mod replay_painter;
mod replay_scene;
mod replay_visibility;
mod resize_replays;
mod stroke_replays;
mod target_id;
mod world_paint;

use archived_target::ArchivedTarget;
use fingerprint::{fingerprint, mesh_fingerprint};
use journal::Journal;
pub(crate) use paint_placement::PaintPlacement;
use recorded_mesh::RecordedMesh;
pub(crate) use recorded_paint::RecordedPaint;
use recorded_target::RecordedTarget;
use recorded_uv_dab::RecordedUvDab;
use replay_archive::ReplayArchive;
use replay_pack::Packer;
pub(crate) use replay_scene::ReplayScene;
use replay_visibility::ReplayVisibility;
pub(crate) use resize_replays::ResizeReplays;
pub(crate) use stroke_replays::StrokeReplays;
use target_id::TargetId;
pub(crate) use world_paint::WorldPaint;

const ARCHIVE_VERSION: u32 = 3;

type UvSample = [f32; 3];

pub(crate) fn record_sample(placement: &mut Option<PaintPlacement>, uv: Vec2, pressure: f32) {
    let Some(PaintPlacement::Uv { samples, .. }) = placement.as_mut() else { return };
    let sample = [uv.x, uv.y, pressure];
    if valid_sample(sample) {
        samples.push(sample);
    } else {
        *placement = None;
    }
}

/// Freeze the inputs the rasterizer received, including the chosen angle and per-dab seed.
pub(crate) fn record_uv_dabs(placement: &mut Option<PaintPlacement>, batch: &[UvStamp]) {
    let Some(PaintPlacement::Uv { dabs, .. }) = placement.as_mut() else { return };
    let Some(recorded) = dabs else { return };
    recorded.extend(batch.iter().map(|dab| RecordedUvDab([dab.center.x, dab.center.y, dab.radius, dab.angle, dab.flow, dab.hardness], dab.seed)));
}

fn valid_sample([u, v, pressure]: UvSample) -> bool {
    (-8.0..=9.0).contains(&u) && (-8.0..=9.0).contains(&v) && (0.0..=1.0).contains(&pressure)
}

fn images(target: PaintTarget, pixels: &PixelStore) -> impl Iterator<Item = (Option<Channel>, &TileImage)> {
    let (layer, mask) = match target {
        PaintTarget::Layer(id) => (Some(id), None),
        PaintTarget::Mask(id) => (None, pixels.masks.get(&id)),
    };
    Channel::ALL.into_iter().filter_map(move |channel| Some((Some(channel), pixels.layer(layer?, channel)?))).chain(mask.map(|image| (None, image)))
}

fn output_of(target: PaintTarget, pixels: &PixelStore) -> Vec<(Option<Channel>, TileIdentity)> {
    images(target, pixels).map(|(channel, img)| (channel, img.identity())).collect()
}

fn set_of(project: &Project, target: PaintTarget) -> Option<usize> {
    let owner = match target {
        PaintTarget::Layer(id) if project.layer(id).is_ok_and(|layer| matches!(layer.kind, LayerKind::Paint)) => id,
        PaintTarget::Layer(id) => match project.effect(id) {
            Some((owner, effect)) if matches!(effect.kind, EffectKind::Paint) && project.layer(owner).ok()?.content_effects.iter().any(|e| e.id == id) => owner,
            _ => return None,
        },
        PaintTarget::Mask(id) => {
            let (owner, effect) = project.effect(id)?;
            if !matches!(effect.kind, EffectKind::Paint) || !project.layer(owner).ok()?.mask.as_ref()?.effects.iter().any(|e| e.id == id) {
                return None;
            }

            owner
        }
    };
    project.locate(owner).map(|(ts, _, _)| ts)
}

fn ordinary_set(project: &Project, target: PaintTarget) -> Option<(usize, usize)> {
    let ts = set_of(project, target)?;
    let set = project.texture_sets.get(ts)?;
    set.uv_tiles.is_empty().then_some((ts, set.material))
}

#[cfg(test)]
mod tests {
    mod tile_brush;
    use tile_brush::TileBrush;
    mod tile_stroke;
    use tile_stroke::TileStroke;

    use serde_json::json;
    use texturecraft_core::Channel;
    use texturecraft_geom::{glam::Vec2, primitives};

    use crate::{Session, execute};

    /// A resize repaints recorded strokes through the brush device; its error fails the resize
    /// (no CPU repaint), and without a device the CPU repaints them
    #[test]
    fn recorded_strokes_repaint_through_the_brush_device() {
        for device in [None, Some(false), Some(true)] {
            let mut session = Session::new_project("Device replay", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
            execute(&mut session, "layer.add.paint", &json!({})).unwrap();
            execute(&mut session, "tool.material", &json!({"channel": "baseColor", "solo": true, "color": [1.0, 0.0, 0.0]})).unwrap();
            session.begin_stroke_uv(Vec2::new(0.25, 0.5), 1.0).unwrap();
            session.continue_stroke_uv(Vec2::new(0.3, 0.5), 1.0);
            session.end_stroke().unwrap();
            let layer = session.selected_layer().unwrap();
            session.brush_device =
                device.map(|fail| crate::brush_device::BrushBackend { device: std::sync::Arc::new(TileBrush { fail }), surface: std::sync::Weak::new() });

            let resized = session.resize_task(0, 256).unwrap().run(&texturecraft_bake::Progress::new());

            if device == Some(true) {
                let error = resized.err().map(|error| error.to_string()).unwrap_or_default();
                assert!(error.contains("The GPU reported an error in a test"), "{error}");
                continue;
            }

            session.apply_resize(resized.unwrap()).unwrap();

            // The tile corner lies beyond the brush: only the device's full tile paints it
            let corner = session.doc.pixels.layer(layer, Channel::BaseColor).unwrap().get(126, 190);
            assert_eq!(corner.iter().any(|&value| value != 0), device.is_some(), "device {device:?}: {corner:?}");
        }
    }

    #[test]
    fn a_mask_stroke_painting_a_mask_image_is_not_recorded() {
        let mut session = Session::new_project("Mask image replay", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
        execute(&mut session, "layer.add.fill", &json!({"color": [1.0, 0.0, 0.0]})).unwrap();
        execute(&mut session, "mask.add.black", &json!({})).unwrap();
        let records = |session: &mut Session| {
            session.begin_stroke_uv(Vec2::splat(0.5), 1.0).unwrap();
            let recorded = session.stroke.as_ref().is_some_and(|stroke| stroke.replay.is_some());
            session.cancel_stroke();
            recorded
        };
        let grays = crate::formats::gray16_png(2, 2, [0.2, 0.9, 0.5, 0.7].into_iter()).unwrap();
        let image = session.import_resource_bytes("gray.png", grays).unwrap();

        let with_value = records(&mut session);
        execute(&mut session, "tool.material", &json!({"maskImage": image})).unwrap();
        let with_image = records(&mut session);

        assert!(with_value, "a mask stroke painting one gray is recorded");
        assert!(!with_image, "a replay could not repaint the image's gray");
    }

    #[test]
    fn long_uv_strokes_survive_save_and_reopen() {
        const PREVIOUS_SAMPLE_LIMIT: usize = 16_384;
        let mut session = Session::new_project("Saved replay", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
        execute(&mut session, "layer.add.paint", &json!({})).unwrap();
        execute(&mut session, "tool.material", &json!({"channel": "baseColor", "solo": true, "color": [1.0, 0.0, 0.0]})).unwrap();

        // Stationary samples exercise recording without rasterizing a long path
        session.begin_stroke_uv(Vec2::splat(0.5), 1.0).unwrap();
        for _ in 0..PREVIOUS_SAMPLE_LIMIT {
            session.continue_stroke_uv(Vec2::splat(0.5), 1.0);
        }
        session.end_stroke().unwrap();

        let saved = session.project_file();
        let bytes = crate::formats::save_project_bytes(&saved).unwrap();
        let reopened = Session::from_project_file(crate::formats::load_project_bytes(&bytes).unwrap()).unwrap();

        assert!(saved.stroke_replay.is_some(), "the save carries the recorded stroke");
        let target = texturecraft_compose::PaintTarget::Layer(session.selected_layer().unwrap());
        let operation = &reopened.doc.stroke_replays.0.targets[&target].operations[0];
        let super::PaintPlacement::Uv { samples, .. } = &operation.placement else { panic!("expected a UV stroke") };
        assert!(samples.len() > PREVIOUS_SAMPLE_LIMIT, "the complete sample history survives reopening");
    }

    /// Packed and legacy archives restore strokes. Invalid packed payloads leave the raster available.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_packed_archive_restores_the_recorded_strokes() {
        use crate::formats::StrokeReplayData;
        use texturecraft_geom::glam::Vec3;

        let mut session = Session::new_project("Packed replay", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
        execute(&mut session, "layer.add.paint", &json!({})).unwrap();
        session.begin_stroke_uv(Vec2::new(0.25, 0.5), 1.0).unwrap();
        session.continue_stroke_uv(Vec2::new(0.75, 0.5), 0.5);
        session.end_stroke().unwrap();
        execute(&mut session, "layer.add.paint", &json!({})).unwrap();
        let viewport = Vec2::splat(500.0);
        session.stroke_points(&[viewport * 0.4, viewport * 0.6], viewport).unwrap();

        // Jitter gives every dab its own flow and turn
        execute(&mut session, "tool.brush", &json!({"jitterFlow": 50, "jitterAngle": 50})).unwrap();
        session.stroke_points(&[viewport * Vec2::new(0.42, 0.5), viewport * Vec2::new(0.58, 0.5)], viewport).unwrap();
        let replays = &session.doc.stroke_replays;
        let recorded = |replays: &super::StrokeReplays| {
            let targets: Vec<Vec<&super::RecordedPaint>> =
                replays.0.targets.values().map(|target| target.operations.iter().map(|operation| &**operation).collect()).collect();
            serde_json::to_string(&targets).unwrap()
        };
        assert_eq!(replays.0.targets.len(), 2);
        let jittered = replays.0.targets.values().flat_map(|target| target.operations.iter()).find_map(|operation| match &operation.placement {
            super::PaintPlacement::World { world } if world.dabs.iter().any(|dab| dab.flow != world.dabs[0].flow) => Some(world.dabs.len()),
            _ => None,
        });
        assert!(jittered.is_some(), "the jittered stroke is recorded with a flow per dab");

        let data = replays.archive(&session.doc.project, &session.doc.pixels, &session.mesh).unwrap();
        let bytes = data.bytes().unwrap().into_owned();
        assert!(bytes.starts_with(b"TCSR"));
        let (packed, ignored) = super::StrokeReplays::load(&data, &session.doc.project, &session.doc.pixels, &session.mesh);
        assert!(!ignored);
        assert_close(&packed, replays);

        let mut older = super::replay_pack::unpack(&bytes).unwrap();
        older.version = 2;
        let json = serde_json::to_vec(&older).unwrap();
        let (from_json, ignored) =
            super::StrokeReplays::load(&StrokeReplayData::snapshot(move || Ok(json.clone())), &session.doc.project, &session.doc.pixels, &session.mesh);
        assert!(!ignored);
        assert_eq!(recorded(&from_json), recorded(&packed));

        let truncated = bytes[..bytes.len() - 5].to_vec();
        let mut with_trailing_byte = bytes;
        with_trailing_byte.push(0);

        for invalid in [truncated, with_trailing_byte] {
            let (replay, ignored) =
                super::StrokeReplays::load(&StrokeReplayData::snapshot(move || Ok(invalid.clone())), &session.doc.project, &session.doc.pixels, &session.mesh);
            assert!(ignored);
            assert!(replay.0.targets.is_empty());
        }

        // Normals on every side of the octahedron fold come back
        for normal in [Vec3::X, Vec3::NEG_Y, Vec3::NEG_Z, Vec3::new(-0.3, 0.5, -0.8).normalize(), Vec3::new(0.6, -0.2, -0.77).normalize()] {
            let read = super::replay_pack::octahedron_decode(super::replay_pack::octahedron_encode(normal));
            assert!(read.abs_diff_eq(normal, 1e-3), "{read} is not {normal}");
        }
    }

    /// UV strokes come back exactly; a world dab's normal and tangent within the packing's precision, the rest exactly
    #[cfg(not(target_arch = "wasm32"))]
    fn assert_close(read: &super::StrokeReplays, recorded: &super::StrokeReplays) {
        use super::PaintPlacement;

        let operations = |replays: &super::StrokeReplays| replays.0.targets.values().flat_map(|target| target.operations.iter().cloned()).collect::<Vec<_>>();
        let (read, recorded) = (operations(read), operations(recorded));
        assert_eq!(read.len(), recorded.len());
        for (read, recorded) in read.iter().zip(&recorded) {
            assert_eq!(read.settings, recorded.settings);
            match (&read.placement, &recorded.placement) {
                (PaintPlacement::World { world: read }, PaintPlacement::World { world: recorded }) => {
                    assert_eq!((&read.view, read.material, read.dabs.len()), (&recorded.view, recorded.material, recorded.dabs.len()));
                    for (read, recorded) in read.dabs.iter().zip(&recorded.dabs) {
                        assert_eq!(
                            (read.center, read.radius, read.flow, read.hardness, read.depth, read.seed),
                            (recorded.center, recorded.radius, recorded.flow, recorded.hardness, recorded.depth, recorded.seed)
                        );
                        for (read, recorded) in [(read.normal, recorded.normal), (read.tangent, recorded.tangent), (read.bitangent, recorded.bitangent)] {
                            assert!(read.abs_diff_eq(recorded, 1e-3), "{read} is not {recorded}");
                        }
                    }
                }
                (read, recorded) => assert_eq!(serde_json::to_string(read).unwrap(), serde_json::to_string(recorded).unwrap()),
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_builtin_world_stroke_survives_a_different_platform_and_returns_to_the_writer() {
        use crate::formats::StrokeReplayData;

        let mesh = primitives::builtin("sphere").unwrap();
        let mut session = Session::new_project("Portable paint", mesh, "builtin:sphere", None, 128).unwrap();
        execute(&mut session, "layer.add.paint", &json!({})).unwrap();
        let viewport = Vec2::splat(500.0);
        session.stroke_points(&[viewport * 0.5], viewport).unwrap();
        let bytes = session.project_file().stroke_replay.unwrap().bytes().unwrap().into_owned();
        let mut record = super::replay_pack::unpack(&bytes).unwrap();

        // Recorded by the 0.7.4 browser and desktop builds from this same built-in mesh
        const WEB: u64 = 9_740_962_054_210_033_636;
        const LINUX: u64 = 10_518_734_762_569_661_384;
        const WINDOWS: u64 = 3_265_325_378_825_021_214;
        let local = record.world_mesh.unwrap();
        let foreign = if local == WEB { LINUX } else { WEB };
        record.world_mesh = Some(foreign);
        let data = |record: &super::ReplayArchive<super::RecordedPaint>| {
            let encoded = serde_json::to_vec(record).unwrap();
            StrokeReplayData::snapshot(move || Ok(encoded.clone()))
        };
        let load = |project: &_, mesh: &_, data: &_| super::StrokeReplays::load(data, project, &session.doc.pixels, mesh);
        let saved = data(&record);

        let (restored, ignored) = load(&session.doc.project, &session.mesh, &saved);
        if [WEB, LINUX, WINDOWS].contains(&local) {
            assert!(!ignored, "the platform change must preserve the recorded paint");
            let exported = restored.archive(&session.doc.project, &session.doc.pixels, &session.mesh).unwrap();
            let again = super::replay_pack::unpack(&exported.bytes().unwrap()).unwrap();
            assert_eq!(again.world_mesh, Some(foreign), "an older reader on the original platform can still replay the stroke");
            assert_close(&restored, &session.doc.stroke_replays);
        } else {
            assert!(ignored, "an unverified geometry variant still needs an exact match");
        }

        let mut imported = session.doc.project.clone();
        imported.mesh = "sphere.obj".to_owned();
        assert!(load(&imported, &session.mesh, &saved).1, "an imported mesh still needs an exact match");
        let mut edited = (*session.mesh).clone();
        edited.uvs[0].x += 0.01;
        assert!(load(&session.doc.project, &edited.into(), &saved).1, "the current UV layout must match");
        record.world_mesh = Some(foreign ^ 1);
        assert!(load(&session.doc.project, &session.mesh, &data(&record)).1, "a different mesh with the same label cannot borrow the stroke");
        record.world_mesh = Some(local);
        assert!(!load(&session.doc.project, &session.mesh, &data(&record)).1);
        record.targets[0].raster[0].1 ^= 1;
        assert!(load(&session.doc.project, &session.mesh, &data(&record)).1, "subsequent paint wins");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn rebound_world_strokes_use_the_replacement_archive_fingerprint() {
        use std::sync::Arc;

        let mut session = Session::new_project("Rebound replay", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
        execute(&mut session, "layer.add.paint", &json!({})).unwrap();
        let viewport = Vec2::splat(500.0);
        session.stroke_points(&[viewport * 0.5], viewport).unwrap();
        let before = session.project_file().stroke_replay.unwrap();
        before.bytes().unwrap();

        let mut replacement = session.mesh.as_ref().clone();
        replacement.normals[0].x = -replacement.normals[0].x;
        let replacement = Arc::new(replacement);
        assert_eq!(replacement, session.mesh, "the signed zero leaves the geometry equal");
        assert_ne!(super::mesh_fingerprint(&replacement), super::mesh_fingerprint(&session.mesh));
        let replays = &mut session.doc.stroke_replays;
        assert!(!replays.discard_for_mesh_change(&session.mesh, &replacement));

        let data = replays.archive(&session.doc.project, &session.doc.pixels, &replacement).unwrap();
        let (_, ignored) = super::StrokeReplays::load(&data, &session.doc.project, &session.doc.pixels, &replacement);

        assert!(!ignored, "the replacement geometry accepts the saved world strokes");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn mesh_replacement_keeps_clipped_raster_pixels_on_resize() {
        let quad = |right: f32| crate::formats::MeshFile {
            name: "quad.obj".into(),
            bytes: format!("v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nvt 0 0\nvt {right} 0\nvt {right} 1\nvt 0 1\nf 1/1 2/2 3/3 4/4\n").into_bytes(),
            warnings: Vec::new(),
        };
        let mut session = Session::new_project("Replaced UVs", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
        session.reimport_mesh(Some(quad(0.5)), false).unwrap();
        execute(&mut session, "layer.add.paint", &json!({})).unwrap();
        execute(&mut session, "tool.material", &json!({"channel": "baseColor", "solo": true, "color": [1.0, 0.0, 0.0]})).unwrap();
        execute(&mut session, "tool.brush", &json!({"size": 25})).unwrap();
        session.begin_stroke_uv(Vec2::new(0.49, 0.5), 1.0).unwrap();
        session.end_stroke().unwrap();
        let target = (session.selected_layer().unwrap(), Channel::BaseColor);
        let raster = session.doc.pixels.layers[&target].clone();
        let expected = raster.resampled(256, 256, &crate::layer_ops::empty_texel(Channel::BaseColor));
        assert!(session.project_file().stroke_replay.is_some());

        session.reimport_mesh(Some(quad(0.5)), false).unwrap();
        assert!(session.project_file().stroke_replay.is_some(), "the same UV coverage still supports replay");
        session.reimport_mesh(Some(quad(1.0)), false).unwrap();
        assert_eq!(session.doc.pixels.layers[&target], raster);
        execute(&mut session, "textureSet.resolution", &json!({"resolution": 256})).unwrap();

        assert!(session.doc.pixels.layers[&target] == expected, "new UV coverage must not restore clipped paint");
        assert!(session.project_file().stroke_replay.is_none());
    }

    /// The 4K target exceeds the former replay budget for these strokes.
    #[test]
    fn broad_strokes_replay_at_4k() {
        let mut session = Session::new_project("Resize 4K", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
        execute(&mut session, "layer.add.paint", &json!({})).unwrap();
        execute(&mut session, "tool.material", &json!({"channel": "baseColor", "solo": true, "color": [1.0, 0.0, 0.0]})).unwrap();
        execute(&mut session, "tool.brush", &json!({"size": 3, "spacing": 1})).unwrap();
        session.begin_stroke_uv(Vec2::new(0.25, 0.5), 1.0).unwrap();
        for x in [0.75, 0.25].into_iter().cycle().take(8) {
            session.continue_stroke_uv(Vec2::new(x, 0.5), 1.0);
        }
        session.end_stroke().unwrap();
        let painted = (session.selected_layer().unwrap(), Channel::BaseColor);
        let empty = crate::layer_ops::empty_texel(Channel::BaseColor);
        let resampled = session.doc.pixels.layers[&painted].resampled(4096, 4096, &empty);

        execute(&mut session, "textureSet.resolution", &json!({"resolution": 4096})).unwrap();

        assert!(session.doc.pixels.layers[&painted] != resampled, "the stroke is painted again at 4K, not resampled");
    }

    /// A resize that changes only the height of a set replays its recorded strokes too
    #[test]
    fn a_height_only_resize_replays_recorded_strokes() {
        let mut session = Session::new_project("Resize height", primitives::plane(1.0, 1), "builtin:plane", None, 128).unwrap();
        execute(&mut session, "layer.add.paint", &json!({})).unwrap();
        execute(&mut session, "tool.material", &json!({"channel": "baseColor", "solo": true, "color": [1.0, 0.0, 0.0]})).unwrap();
        session.begin_stroke_uv(Vec2::splat(0.5), 1.0).unwrap();
        session.end_stroke().unwrap();
        let painted = (session.selected_layer().unwrap(), Channel::BaseColor);
        let empty = crate::layer_ops::empty_texel(Channel::BaseColor);
        let resampled = session.doc.pixels.layers[&painted].resampled(128, 256, &empty);

        let replayed = execute(&mut session, "textureSet.resolution", &json!({"resolution": 128, "height": 256})).unwrap();
        assert_eq!(replayed, json!({"ts": 0, "resolution": 128, "height": 256}));
        let image = &session.doc.pixels.layers[&painted];
        assert_eq!((image.width(), image.height()), (128, 256));
        assert!(*image != resampled, "the stroke is painted again at the new height, not resampled");
    }
}
