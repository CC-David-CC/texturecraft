//! GPU mesh-map baking: [`GpuBaker`] runs the ray casts of `texturecraft_bake` (a
//! [`Tracer`](texturecraft_bake::tracing::Tracer)) as compute shaders (`shaders/bake.wgsl` on the path tracer's BVH traversal in
//! `shaders/rays.wgsl`), on a device of its own created on the first bake. The CPU tracer is the
//! oracle: the GPU gets the same rays and queries and casts the same secondary-ray directions,
//! so both bakes agree up to float rounding. Any GPU failure is a [`BakeError::Tracer`], after
//! which `bake_on` bakes on the CPU.

mod bake_device;
mod batch_buffers;
mod dispatch_pass;
mod gpu_baker;
mod gpu_scene;
mod params;

use bake_device::BakeDevice;
use batch_buffers::BatchBuffers;
use dispatch_pass::DispatchPass;
pub use gpu_baker::GpuBaker;
use gpu_scene::GpuScene;
use params::Params;
use std::sync::OnceLock;
use texturecraft_bake::BakeError;

const WORKGROUP: u32 = 64;
// The shader binds BVH nodes, triangles, input queries and results
const RAY_STORAGE_BUFFERS: u32 = 4;
// The hemisphere reduction stores one vec4 and one count per lane
const WORKGROUP_STORAGE_BYTES: u32 = WORKGROUP * (size_of::<[f32; 4]>() + size_of::<u32>()) as u32;

fn err(e: impl std::fmt::Display) -> BakeError {
    BakeError::Tracer(format!("GPU baking: {e}"))
}

/// Whether the adapter selected for mesh-map baking supports its compute shaders.
pub fn raytracing_available() -> bool {
    static SUPPORTED: OnceLock<bool> = OnceLock::new();
    *SUPPORTED.get_or_init(|| bake_adapter().is_ok())
}

fn bake_adapter() -> Result<(wgpu::Adapter, String, wgpu::Limits), String> {
    let adapter = crate::headless::adapter()?;
    let info = adapter.get_info();
    let limits = adapter.limits();
    let flags = adapter.get_downlevel_capabilities().flags;
    if let Some(reason) = unsupported_adapter(info.device_type, flags, &limits) {
        return Err(format!("{} {reason}", info.name));
    }

    Ok((adapter, info.name, limits))
}

pub(crate) fn unsupported_adapter(device_type: wgpu::DeviceType, flags: wgpu::DownlevelFlags, limits: &wgpu::Limits) -> Option<&'static str> {
    if device_type == wgpu::DeviceType::Cpu {
        return Some("is a software renderer");
    }

    if !flags.contains(wgpu::DownlevelFlags::COMPUTE_SHADERS)
        || limits.max_storage_buffers_per_shader_stage < RAY_STORAGE_BUFFERS
        || limits.max_compute_invocations_per_workgroup < WORKGROUP
        || limits.max_compute_workgroup_size_x < WORKGROUP
        || limits.max_compute_workgroup_storage_size < WORKGROUP_STORAGE_BYTES
    {
        return Some("has no usable compute shaders");
    }

    None
}

#[cfg(test)]
mod tests {
    use std::time::Instant;
    use texturecraft_core::{
        AmbientOcclusionSettings, BakeAntialiasing, BakeResolution, BentNormalSettings, CageSettings, CommonBakeSettings, CurvatureSettings, HighPolySettings,
        ThicknessSettings,
    };

    use texturecraft_bake::{BakeOutput, BakeRequest, HighPoly, Progress, bake, bake_on};
    use texturecraft_core::{BackfaceMode, BakeSettings, BakedMap, CurvatureMethod, RayDistribution, RaySettings, SelfOcclusion};
    use texturecraft_geom::{Bvh, Mesh, primitives};

    use super::*;
    use texturecraft_bake::tracing::{CpuTracer, Hemisphere, Query, RayKind, TraceMesh, Tracer};
    use texturecraft_core::AmbientOcclusionAttenuation;

    #[test]
    fn raytracing_requires_hardware_and_compute_support() {
        let limits = wgpu::Limits::default();
        let compute = wgpu::DownlevelFlags::COMPUTE_SHADERS;
        let no_compute = wgpu::Limits { max_compute_workgroup_size_x: 0, ..limits.clone() };
        let three_buffers = wgpu::Limits { max_storage_buffers_per_shader_stage: 3, ..limits.clone() };
        let no_shared_memory = wgpu::Limits { max_compute_workgroup_storage_size: 0, ..limits.clone() };

        assert!(unsupported_adapter(wgpu::DeviceType::DiscreteGpu, compute, &limits).is_none());
        assert!(unsupported_adapter(wgpu::DeviceType::Cpu, compute, &limits).is_some());
        assert!(unsupported_adapter(wgpu::DeviceType::IntegratedGpu, wgpu::DownlevelFlags::empty(), &limits).is_some());
        assert!(unsupported_adapter(wgpu::DeviceType::IntegratedGpu, compute, &no_compute).is_some());
        assert!(unsupported_adapter(wgpu::DeviceType::IntegratedGpu, compute, &three_buffers).is_some(), "the bind group requires four storage buffers");
        assert!(unsupported_adapter(wgpu::DeviceType::IntegratedGpu, compute, &no_shared_memory).is_some());
    }

    /// The GPU baker, or None (test skipped) without a hardware adapter.
    fn gpu() -> Option<GpuBaker> {
        let g = GpuBaker::new();
        match g.gpu() {
            Ok(_) => Some(g),
            Err(e) => {
                eprintln!("skipping: {e}");
                None
            }
        }
    }

    fn run(low: &Mesh, high: Option<&Mesh>, s: &BakeSettings, tracer: Option<&GpuBaker>) -> BakeOutput {
        let (lb, hb) = (Bvh::new(low), high.map(Bvh::new));
        let high = high.zip(hb.as_ref()).map(|(mesh, bvh)| HighPoly { file_ids: &[], mesh, bvh, base_color: &[] });
        let req =
            BakeRequest { low_base_color: &[], mesh: low, bvh: &lb, material: 0, settings: s, high, cage: None, skew: None, cage_paint: None, tiles: (1, 1) };
        match tracer {
            Some(t) => bake_on(&req, &Progress::new(), t).unwrap(),
            None => bake(&req, &Progress::new()).unwrap(),
        }
    }

    /// Per map: mean absolute difference, 99th percentile and share of values off by > 0.05.
    fn assert_agree(cpu: &BakeOutput, gpu: &BakeOutput) {
        assert!(gpu.tracer.starts_with("GPU"), "{}", gpu.tracer);
        assert_eq!(cpu.maps.keys().collect::<Vec<_>>(), gpu.maps.keys().collect::<Vec<_>>());
        for (m, a) in &cpu.maps {
            let mut d: Vec<f32> = a.iter().zip(&gpu.maps[m]).map(|(a, b)| (a - b).abs()).collect();
            d.sort_by(f32::total_cmp);
            let mean = d.iter().sum::<f32>() / d.len() as f32;
            let p99 = d[d.len() * 99 / 100];
            let off = d.iter().filter(|v| **v > 0.05).count() as f32 / d.len() as f32;
            eprintln!("{m:?}: mean {mean:.2e}, p99 {p99:.2e}, off {:.3}%", off * 100.0);
            assert!(mean < 2e-3 && p99 < 0.02 && off < 0.005, "{m:?}: mean {mean}, p99 {p99}, off {off}");
        }
    }

    fn hemisphere_passes() -> [Hemisphere; 2] {
        let occlusion = Hemisphere {
            kind: RayKind::Occlusion,
            rays: 1,
            dmax: 1.0,
            min_distance: 0.0,
            attenuation: AmbientOcclusionAttenuation::None,
            ground_height: None,
            eps: 0.0,
            cos_max: 0.0,
            sin_max: 1.0,
            uniform: true,
            ignore_backface: BackfaceMode::Never,
            same_key: false,
        };
        [occlusion, Hemisphere { kind: RayKind::Thickness, ..occlusion }]
    }

    #[test]
    fn empty_hemisphere_queries_keep_one_row_per_pass() {
        let _turn = crate::headless::TestGpuTurn::take();
        let Some(gpu) = gpu() else { return };
        let mesh = primitives::plane(1.0, 1);
        let bvh = Bvh::new(&mesh);
        let meshes = [TraceMesh { mesh: &mesh, bvh: &bvh, keys: &[], backface_culling: &[] }];
        let passes = hemisphere_passes();
        let reference = CpuTracer.scene(&meshes).unwrap().hemispheres(&passes, &[]).unwrap();
        let result = gpu.scene(&meshes).unwrap().hemispheres(&passes, &[]).unwrap();

        assert_eq!(result.len(), passes.len());
        assert_eq!(result, reference);
    }

    #[test]
    fn hemisphere_passes_preserve_query_order_across_the_final_partial_batch() {
        use texturecraft_geom::glam::Vec3;

        let _turn = crate::headless::TestGpuTurn::take();
        let Some(gpu) = gpu() else { return };
        let mesh = primitives::plane(2.0, 1);
        let bvh = Bvh::new(&mesh);
        let meshes = [TraceMesh { mesh: &mesh, bvh: &bvh, keys: &[], backface_culling: &[] }];
        let passes = hemisphere_passes();
        let surface = Query { pos: Vec3::new(0.25, 0.25, 0.0), nrm: Vec3::Y, geo: Vec3::Y, rot: [0.0; 2], key: 0, mesh: 0 };
        let mut queries = vec![surface; super::gpu_scene::MAX_BATCH_ITEMS];
        queries.push(Query { nrm: -Vec3::Y, geo: -Vec3::Y, ..surface });

        let reference = CpuTracer.scene(&meshes).unwrap().hemispheres(&passes, &queries).unwrap();
        let result = gpu.scene(&meshes).unwrap().hemispheres(&passes, &queries).unwrap();
        assert_ne!(reference[0][0], reference[1][0]);
        for pass in &reference {
            assert_ne!(pass.first(), pass.last());
        }
        assert_eq!(result, reference);
    }

    #[test]
    fn gpu_respects_secondary_ray_filters_and_ground_plane() {
        let _turn = crate::headless::TestGpuTurn::take();
        let Some(gpu) = gpu() else { return };

        let mut mesh = primitives::material_ball().unwrap();
        for part in &mut mesh.submeshes {
            part.name.push_str("_ignorebf");
        }
        let mut settings = BakeSettings::default();
        settings.common.resolution = BakeResolution::R64;
        settings.common.apply_diffusion = false;
        settings.maps.select([BakedMap::AmbientOcclusion, BakedMap::BentNormal, BakedMap::Thickness]);
        settings.high_poly.ignore_backface_suffix = "_ignorebf".into();
        settings.maps.ao.parameters.rays.min_distance = 0.02;
        settings.maps.ao.parameters.ignore_backface = BackfaceMode::ByMeshName;
        settings.maps.ao.parameters.self_occlusion = SelfOcclusion::SameMeshName;
        settings.maps.ao.parameters.ground_plane.enabled = true;
        settings.maps.ao.parameters.ground_plane.offset = 0.1;
        settings.maps.bent_normal.parameters.rays.min_distance = 0.02;
        settings.maps.bent_normal.parameters.ignore_backface = BackfaceMode::ByMeshName;
        settings.maps.thickness.parameters.rays.min_distance = 0.02;
        settings.maps.thickness.parameters.self_occlusion = SelfOcclusion::SameMeshName;
        for attenuation in [AmbientOcclusionAttenuation::None, AmbientOcclusionAttenuation::Smooth] {
            settings.maps.ao.parameters.attenuation = attenuation;
            assert_agree(&run(&mesh, None, &settings, None), &run(&mesh, None, &settings, Some(&gpu)));
        }
    }

    #[test]
    fn gpu_bake_matches_the_cpu() {
        let _turn = crate::headless::TestGpuTurn::take();
        let Some(gpu) = gpu() else { return };

        // Low poly: the material ball (self-occluding); every ray map with its own settings
        let ball = primitives::material_ball().unwrap();
        let maps = [BakedMap::AmbientOcclusion, BakedMap::BentNormal, BakedMap::Thickness, BakedMap::Position, BakedMap::Curvature];
        let settings = {
            let mut base = BakeSettings::default();
            base.common = CommonBakeSettings { resolution: BakeResolution::R128, antialiasing: BakeAntialiasing::Subsampling2x2, dilation: 0, ..base.common };
            base.maps.select(maps);
            base.maps.ao.parameters = AmbientOcclusionSettings {
                rays: RaySettings { rays: 24, max_distance: 0.3, spread: 150.0, distribution: RayDistribution::Uniform, ..RaySettings::default() },
                ignore_backface: BackfaceMode::Always,
                ..base.maps.ao.parameters
            };
            base.maps.curvature.parameters = CurvatureSettings { method: CurvatureMethod::Mesh, ..base.maps.curvature.parameters };
            base.maps.bent_normal.parameters =
                BentNormalSettings { rays: RaySettings { rays: 16, ..RaySettings::default() }, ..base.maps.bent_normal.parameters };
            base.maps.thickness.parameters =
                ThicknessSettings { rays: RaySettings { rays: 20, spread: 90.0, ..RaySettings::default() }, ..base.maps.thickness.parameters };
            base
        };

        assert_agree(&run(&ball, None, &settings, None), &run(&ball, None, &settings, Some(&gpu)));

        // A bumpy high poly over a sphere, matched by name: the transfer maps and AO on it
        let low = primitives::sphere(1.0, 32, 16);
        let mut high = primitives::sphere(1.0, 128, 64);
        for p in &mut high.positions {
            *p *= 1.0 + 0.02 * (p.x * 9.0).sin() * (p.y * 7.0).cos();
        }
        high.compute_normals();
        high.compute_tangents();
        high.submeshes[0].name = format!("{}_high", low.submeshes[0].name);
        let settings = {
            let mut base = BakeSettings::default();
            base.common = CommonBakeSettings { resolution: BakeResolution::R128, dilation: 0, ..base.common };
            base.maps.select([
                BakedMap::Normal,
                BakedMap::Height,
                BakedMap::Id,
                BakedMap::Opacity,
                BakedMap::AmbientOcclusion,
                BakedMap::WorldNormal,
                BakedMap::Curvature,
            ]);
            base.cage = CageSettings { max_frontal: 0.02, max_rear: 0.02, ..base.cage };
            base.high_poly = HighPolySettings {
                match_mode: texturecraft_core::MeshMatchMode::ByMeshName,
                low_suffix: String::new(),
                use_low_as_high: false,
                ..base.high_poly
            };
            base.maps.ao.parameters = AmbientOcclusionSettings {
                rays: RaySettings { rays: 16, ..RaySettings::default() },
                self_occlusion: SelfOcclusion::SameMeshName,
                ..base.maps.ao.parameters
            };
            base.maps.curvature.parameters = CurvatureSettings { method: CurvatureMethod::Mesh, ..base.maps.curvature.parameters };
            base
        };

        assert_agree(&run(&low, Some(&high), &settings, None), &run(&low, Some(&high), &settings, Some(&gpu)));
    }

    /// `cargo test -p texturecraft-render --release -- --ignored --nocapture gpu_bake_speed`
    #[test]
    #[ignore]
    fn gpu_bake_speed() {
        let _turn = crate::headless::TestGpuTurn::take();
        let Some(g) = gpu() else { return };
        let ball = primitives::material_ball().unwrap();
        let rays = RaySettings { rays: 64, ..RaySettings::default() };
        let s = {
            let mut base = BakeSettings::default();
            base.common = CommonBakeSettings { resolution: BakeResolution::R2048, ..base.common };
            base.maps.ao.parameters = AmbientOcclusionSettings { rays, ..base.maps.ao.parameters };
            base.maps.thickness.parameters = ThicknessSettings { rays, ..base.maps.thickness.parameters };
            base.maps.bent_normal.parameters = BentNormalSettings { rays, ..base.maps.bent_normal.parameters };
            base
        };
        run(
            &ball,
            None,
            &{
                let mut base = s.clone();
                base.common = CommonBakeSettings { resolution: BakeResolution::R64, ..base.common };
                base
            },
            Some(&g),
        );
        let time = |t: Option<&GpuBaker>| {
            let start = Instant::now();
            let out = run(&ball, None, &s, t);
            (start.elapsed(), out)
        };
        let (cpu_t, cpu) = time(None);
        let (gpu_t, gpu) = time(Some(&g));
        let (gpu_t2, _) = time(Some(&g));
        println!("GPU again (warm clocks): {gpu_t2:.2?}");
        println!(
            "material ball 2048², {} maps, 64 rays: CPU {cpu_t:.2?}, {} {gpu_t:.2?}, {:.1}x",
            s.maps.enabled().count(),
            gpu.tracer,
            cpu_t.as_secs_f64() / gpu_t.as_secs_f64()
        );
        assert_agree(&cpu, &gpu);
        for maps in [vec![BakedMap::Position], vec![BakedMap::AmbientOcclusion], vec![BakedMap::Thickness]] {
            let s = {
                let mut base = s.clone();
                base.maps.select(maps);
                base
            };
            let start = Instant::now();
            run(&ball, None, &s, Some(&g));
            println!("{:?}: {:.2?}", s.maps.enabled().collect::<Vec<_>>(), start.elapsed());
        }
    }
}
