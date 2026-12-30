use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use texturecraft_compose::orm_export::OrmExportDevice;
use texturecraft_compose::{BakedMaps, Composite, SeamPaddingInput};
use texturecraft_core::{BakedMap, Channel, ChannelFormat, Project, TextureSet, UvPaddingMode};
use texturecraft_formats::export::{ExportInput, ExportOptions, Padding, list_outputs, render_planned_maps_with_device};
use texturecraft_geom::{NO_TRI, TrianglePartition, UvSeam, UvSeamSide, glam::Vec2, primitives};

use super::GpuOrmExport;
use super::counting_orm_export_device::CountingOrmExportDevice;

#[test]
fn orm_export_streams_the_same_png_with_coverage_seam_padding_or_device_fallback() {
    const SIDE_TEXELS: u32 = 1024;
    let Some(headless) = crate::headless::Headless::for_required_tests() else { return };
    let gpu = CountingOrmExportDevice { device: GpuOrmExport::new(headless.device.clone(), headless.queue.clone()), succeeded: AtomicUsize::new(0) };

    let channels = [Channel::AmbientOcclusion, Channel::Roughness, Channel::Metallic];
    let mut set = TextureSet::new("Body", 0, SIDE_TEXELS);
    set.channels = channels.into_iter().map(|c| (c, ChannelFormat::default_for(c))).collect();
    set.baked.insert(BakedMap::AmbientOcclusion);
    set.uv_padding = UvPaddingMode::Space3d;
    let mut project = Project::new("ORM export", "builtin:plane");
    project.texture_sets.push(set);

    let triangles: Vec<_> = (0..SIDE_TEXELS * SIDE_TEXELS)
        .map(|texel| match texel % SIDE_TEXELS {
            4..=11 => 0,
            20..=27 => 1,
            _ => NO_TRI,
        })
        .collect();
    let coverage: Vec<_> = triangles.iter().map(|&id| id != NO_TRI).collect();

    let mut composite = Composite::new(&channels, SIDE_TEXELS);
    let roughness = composite.channels.get_mut(&Channel::Roughness).unwrap();
    for y in 0..SIDE_TEXELS {
        for x in 4..28 {
            roughness.set(x, y, &[if x < 16 { 13107 } else { 52428 }]);
        }
    }
    let metallic = composite.channels.get_mut(&Channel::Metallic).unwrap();
    metallic.set(24, 30, &[u16::MAX]);

    let uv = |x, y| Vec2::new(x, y) / SIDE_TEXELS as f32;
    let left = UvSeamSide { triangle: 0, start: uv(12.0, 0.0), end: uv(12.0, SIDE_TEXELS as f32), interior: uv(4.0, 0.0) };
    let right = UvSeamSide { triangle: 1, start: uv(20.0, 0.0), end: uv(20.0, SIDE_TEXELS as f32), interior: uv(28.0, 0.0) };
    let mesh = primitives::plane(1.0, 1);
    let partition = TrianglePartition::new(&mesh, 0, |_, _| Vec::<u32>::new());
    let seams = SeamPaddingInput::new(vec![UvSeam { sides: [left, right] }], &triangles, partition);
    let baked = BakedMaps { resolution: SIDE_TEXELS, maps: [(BakedMap::AmbientOcclusion, Arc::new(vec![0.4; coverage.len()]))].into() };
    let input = ExportInput { project: &project, ts: 0, composite: &composite, baked: &baked, coverage: &coverage, seams: Some(&seams), mesh_name: "plane" };

    let mut preset = texturecraft_formats::builtin_preset("glTF PBR Metal Roughness").unwrap();
    preset.maps.retain(|map| map.file.contains("OcclusionRoughnessMetallic"));
    assert_eq!(preset.maps.len(), 1);
    let mut options = ExportOptions::new(preset);

    let render = |options: &ExportOptions, device: Option<&dyn OrmExportDevice>| {
        let plans = list_outputs(&project, 0, "plane", options).unwrap();
        let mut files = Vec::new();

        render_planned_maps_with_device(&input, options, plans, 0, device, &mut |batch| {
            files.extend(batch);
            Ok(())
        })
        .unwrap();

        assert_eq!(files.len(), 1);
        files.remove(0)
    };

    for padding in [Padding::None, Padding::DilationDefault(4)] {
        options.padding = padding;
        let reference = render(&options, None);
        let before = gpu.succeeded.load(Ordering::Relaxed);

        assert_eq!(render(&options, Some(&gpu)), reference);
        assert_eq!(gpu.succeeded.load(Ordering::Relaxed), before + 1);

        let rgb = image::load_from_memory(&reference.bytes).unwrap().to_rgb8();
        let near = rgb.get_pixel(8, 30);
        let across = rgb.get_pixel(13, 30);
        let far = rgb.get_pixel(21, 30);
        assert_ne!(near, far);
        assert_eq!(rgb.get_pixel(24, 30).0[2], u8::MAX);
        if padding == Padding::None {
            assert_eq!(across.0, [0; 3]);
        } else {
            assert_eq!(across, far);
            assert_eq!(rgb.get_pixel(100, 30).0, [255, 128, 0]);
        }
    }

    gpu.device.set_memory_budget(1);
    let fallback = render(&options, Some(&gpu));

    assert_eq!(fallback, render(&options, None));
    assert_eq!(gpu.succeeded.load(Ordering::Relaxed), 2);
}
