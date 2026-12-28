use std::{error::Error, time::Instant};
use texturecraft_bake::tracing::{ANY, CpuTracer, Ray, RayScene, TraceMesh, Tracer};
use texturecraft_bake::{BakeError, BakeOutput, BakeRequest, Progress, bake, bake_on};
use texturecraft_core::{BakeResolution, BakeSettings, BakedMap};
use texturecraft_geom::{Bvh, Hit, Mesh, glam::Vec3, primitives};
use texturecraft_render::gpu_bake::GpuBaker;

type Result<T> = std::result::Result<T, Box<dyn Error>>;
type Timings = (u128, u128);
const PLANE_SUBDIVISIONS: usize = 256;
const TRANSFER_CHUNK_RAYS: usize = 65_536;

fn timed<T>(work: impl FnOnce() -> std::result::Result<T, BakeError>) -> Result<(u128, T)> {
    let start = Instant::now();
    let output = work()?;
    Ok((start.elapsed().as_nanos(), output))
}

/// Keep both timed outputs for the oracle comparison, in the same order regardless of who ran first.
fn paired<T>(
    cpu_first: bool,
    cpu: impl FnOnce() -> std::result::Result<T, BakeError>,
    gpu: impl FnOnce() -> std::result::Result<T, BakeError>,
) -> Result<(Timings, T, T)> {
    let ((cpu_ns, reference), (gpu_ns, candidate)) = if cpu_first {
        (timed(cpu)?, timed(gpu)?)
    } else {
        let candidate = timed(gpu)?;
        (timed(cpu)?, candidate)
    };
    Ok(((cpu_ns, gpu_ns), reference, candidate))
}

fn trace_mesh<'a>(mesh: &'a Mesh, bvh: &'a Bvh) -> TraceMesh<'a> {
    TraceMesh { mesh, bvh, keys: &[], backface_culling: &[] }
}

fn rays(count: usize) -> Vec<Ray> {
    let n = PLANE_SUBDIVISIONS;
    (0..count)
        .map(|i| {
            // Interior points avoid shared-edge ties. One ray in eight misses the plane
            let x = ((i * 173) % n) as f32 + 0.271;
            let z = ((i / n * 71 + i * 13) % n) as f32 + 0.513;
            let origin = Vec3::new(x * 2.0 / n as f32 - 1.0, 1.0, z * 2.0 / n as f32 - 1.0);
            let direction = if i % 8 == 7 { Vec3::Y } else { -Vec3::Y };
            Ray { origin, direction, max_distance: 3.0, key: ANY }
        })
        .collect()
}

fn compare_hits(reference: &[Option<Hit>], candidate: &[Option<Hit>]) -> Result<()> {
    // The CPU and shader compute distance and barycentrics in single precision
    const HIT_TOLERANCE: f32 = 1e-5;
    if reference.len() != candidate.len() {
        return Err("hit counts differ".into());
    }

    for (index, (cpu, gpu)) in reference.iter().zip(candidate).enumerate() {
        match (cpu, gpu) {
            (None, None) if index % 8 == 7 => {}
            (Some(a), Some(b))
                if index % 8 != 7
                    && a.tri == b.tri
                    && (a.t - b.t).abs() < HIT_TOLERANCE
                    && (a.u - b.u).abs() < HIT_TOLERANCE
                    && (a.v - b.v).abs() < HIT_TOLERANCE => {}
            _ => return Err(format!("different hit for ray {index}: {cpu:?}, {gpu:?}").into()),
        }
    }
    Ok(())
}

/// Compare the production submission with a bounded transfer using the same scene and shader.
fn gpu_hits(scene: &mut dyn RayScene, batch: &[Ray], chunked: bool) -> std::result::Result<Vec<Option<Hit>>, BakeError> {
    if !chunked || batch.len() <= TRANSFER_CHUNK_RAYS {
        return scene.closest(0, batch, false);
    }

    let mut output = Vec::new();
    output.try_reserve_exact(batch.len()).map_err(|e| BakeError::OutOfMemory(e.to_string()))?;
    for rays in batch.chunks(TRANSFER_CHUNK_RAYS) {
        output.extend(scene.closest(0, rays, false)?);
    }
    Ok(output)
}

fn closest(baker: &GpuBaker, state: &str, count: usize, cpu_first: bool, chunked: bool) -> Result<Timings> {
    let mesh = primitives::plane(2.0, PLANE_SUBDIVISIONS);
    let bvh = Bvh::new(&mesh);
    let meshes = [trace_mesh(&mesh, &bvh)];
    let batch = rays(count);

    let (timings, reference, candidate) = match state {
        "resident" => {
            let mut cpu = CpuTracer.scene(&meshes)?;
            let mut gpu = baker.scene(&meshes)?;

            // Both paths have processed this batch. The GPU scene and its I/O buffers are resident
            drop(cpu.closest(0, &batch, false)?);
            drop(gpu_hits(gpu.as_mut(), &batch, chunked)?);
            paired(cpu_first, || cpu.closest(0, &batch, false), || gpu_hits(gpu.as_mut(), &batch, chunked))?
        }
        "device_ready" | "cold" => {
            if state == "device_ready" {
                let small = primitives::plane(2.0, 1);
                let small_bvh = Bvh::new(&small);
                baker.scene(&[trace_mesh(&small, &small_bvh)])?.closest(0, &batch[..1], false)?;
            }

            // The geometry is already present on the CPU. Charge each path for its own scene setup
            paired(cpu_first, || CpuTracer.scene(&meshes)?.closest(0, &batch, false), || gpu_hits(baker.scene(&meshes)?.as_mut(), &batch, chunked))?
        }
        _ => return Err("closest state must be cold, device_ready or resident".into()),
    };
    compare_hits(&reference, &candidate)?;
    Ok(timings)
}

fn ao_settings(side: u32) -> Result<BakeSettings> {
    let mut settings = BakeSettings::default();
    settings.common.resolution = BakeResolution::from_pixels(side).ok_or("unsupported bake resolution")?;
    settings.maps.select([BakedMap::AmbientOcclusion]);
    settings.maps.ao.parameters.rays.rays = 64;
    Ok(settings)
}

fn ao_bake(baker: &GpuBaker, state: &str, side: usize, cpu_first: bool) -> Result<Timings> {
    let mesh = primitives::material_ball().unwrap();
    let bvh = Bvh::new(&mesh);
    let settings = ao_settings(u32::try_from(side)?)?;
    let request = BakeRequest {
        mesh: &mesh,
        bvh: &bvh,
        material: 0,
        settings: &settings,
        high: None,
        cage: None,
        skew: None,
        cage_paint: None,
        tiles: (1, 1),
        low_base_color: &[],
    };
    match state {
        "device_ready" => {
            let warm_settings = ao_settings(16)?;
            let warm = bake_on(&BakeRequest { settings: &warm_settings, ..request }, &Progress::new(), baker)?;
            if !warm.tracer.starts_with("GPU (") {
                return Err(BakeError::Tracer(warm.tracer).into());
            }
        }
        "cold" => {}
        _ => return Err("a full bake builds a new scene and supports cold or device_ready".into()),
    }

    let (timings, cpu, gpu) = paired(cpu_first, || bake(&request, &Progress::new()), || bake_on(&request, &Progress::new(), baker))?;
    if gpu.tracer.starts_with("CPU (") {
        return Err(BakeError::Tracer(gpu.tracer).into());
    }

    if cpu.tracer != "CPU" || gpu.tracer != baker.name() || !gpu.tracer.starts_with("GPU (") {
        return Err(format!("unexpected bake tracers: {}, {}", cpu.tracer, gpu.tracer).into());
    }

    let values = |output: BakeOutput| -> Result<Vec<f32>> {
        let mut maps = output.maps;
        if maps.len() != 1 || output.resolution as usize != side || output.height as usize != side {
            return Err("unexpected bake dimensions or maps".into());
        }

        maps.remove(&BakedMap::AmbientOcclusion).ok_or_else(|| "missing AO map".into())
    };
    let (cpu, gpu) = (values(cpu)?, values(gpu)?);
    if cpu.len() != side * side || gpu.len() != cpu.len() {
        return Err("incomplete AO map".into());
    }

    // Match the mean, percentile and outlier budgets of the physical bake parity check
    const MAX_MEAN_ERROR: f64 = 0.002;
    const MAX_P99_ERROR: f32 = 0.02;
    const OUTLIER_ERROR: f32 = 0.05;
    const MAX_OUTLIER_FRACTION: f64 = 0.005;
    let mut errors: Vec<_> = cpu.iter().zip(gpu).map(|(a, b)| (a - b).abs()).collect();
    errors.sort_unstable_by(f32::total_cmp);
    let mean = errors.iter().map(|&v| f64::from(v)).sum::<f64>() / errors.len() as f64;
    let p99 = errors[errors.len() * 99 / 100];
    let outliers = errors.iter().filter(|&&v| v > OUTLIER_ERROR).count() as f64 / errors.len() as f64;
    if !(mean < MAX_MEAN_ERROR && p99 < MAX_P99_ERROR && outliers < MAX_OUTLIER_FRACTION) {
        return Err(format!("AO differs from the oracle: mean {mean}, p99 {p99}, outliers {outliers}").into());
    }

    Ok(timings)
}

pub(super) fn run() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args == ["adapter"] {
        let info = texturecraft_render::headless::adapter()?.get_info();
        println!(
            "adapter={}\nbackend={:?}\ndriver={}\ndriver_info={}\nvendor_id={}\ndevice_id={}",
            info.name, info.backend, info.driver, info.driver_info, info.vendor, info.device
        );
        return Ok(());
    }

    let [feature, workload, state, work, first] = args.as_slice() else {
        return Err("expected adapter, or FEATURE WORKLOAD STATE WORK cpu|gpu".into());
    };

    let count: usize = work.parse()?;
    if count == 0 || count > (1 << 22) || !matches!(first.as_str(), "cpu" | "gpu") {
        return Err("expected 1..=4194304 work units and cpu or gpu first".into());
    }

    // The application already has a Rayon pool and the source mesh/BVH before it chooses a tracer
    rayon::broadcast(|_| ());
    let baker = GpuBaker::new();
    let (unit, result) = match (feature.as_str(), workload.as_str()) {
        ("bake.closest", "plane256-mixed-v1") => ("rays", closest(&baker, state, count, first == "cpu", false)),
        ("bake.closest", "plane256-mixed-chunk64k-v1") => ("rays", closest(&baker, state, count, first == "cpu", true)),
        ("bake.ao", "material-ball-set0-64rays-v1") => ("side_px", ao_bake(&baker, state, count, first == "cpu")),
        _ => return Err("unknown feature or workload in this probe".into()),
    };
    println!("unit={unit}");
    if let Err(error) = &result
        && let Some(BakeError::Tracer(reason)) = error.downcast_ref::<BakeError>()
    {
        println!("status=gpu_refused\nreason={}", reason.replace(['\n', '\r'], " "));
        return Ok(());
    }

    let (cpu_ns, gpu_ns) = result?;
    println!("cpu_ns={cpu_ns}\ngpu_ns={gpu_ns}\ntracer={}\nworkers={}\nstatus=verified", baker.name(), rayon::current_num_threads());
    Ok(())
}
