//! Release workload for a clone or smudge crossing a mixed-resolution UV tile boundary.
use super::*;
use std::io::Write;
use std::time::Instant;
use texturecraft_engine::core::Channel;
use texturecraft_render::{headless::Headless, readback::Readback};

#[test]
#[ignore = "large matched CPU/GPU pickup benchmark"]
fn bench_mixed_tile_pickup() {
    let edge: u32 = std::env::var("TC_PICKUP_EDGE").unwrap_or_else(|_| "4096".into()).parse().unwrap();
    let diameter: u32 = std::env::var("TC_PICKUP_DIAMETER").unwrap_or_else(|_| "32".into()).parse().unwrap();
    let tool = std::env::var("TC_PICKUP_TOOL").unwrap_or_else(|_| "clone".into());
    let route = std::env::var("TC_PICKUP_ROUTE").unwrap_or_else(|_| "cpu".into());
    assert!(matches!(route.as_str(), "cpu" | "gpu" | "hybrid" | "handoff"));
    let gpu_route = matches!(route.as_str(), "gpu" | "handoff");
    let gpu_display = route != "cpu";
    assert!(matches!(tool.as_str(), "clone" | "smudge") && matches!(edge, 4096 | 8192));
    let started = Instant::now();
    let brush = Arc::new(HeadlessBrush(Mutex::new(Headless::for_tests().unwrap())));
    if std::env::var("TC_PICKUP_ASYNC").as_deref() == Ok("1") {
        brush.0.lock().unwrap().renderer.set_asynchronous_compile(true);
    }

    let mut session = Session::new_project("Pickup bench", primitives::udim_plane().unwrap(), "builtin:udim_plane", None, edge / 2).unwrap();
    execute(&mut session, "textureSet.tile.resolution", &json!({"tile":1002,"resolution":edge/4})).unwrap();

    // Both routes support atlas-space padding, while surface-seam padding selects the CPU compositor
    let padding = std::env::var("TC_PICKUP_PADDING").unwrap_or_else(|_| "2d".into());
    execute(&mut session, "textureSet.settings", &json!({"uvPadding":padding})).unwrap();
    execute(&mut session, "layer.add.paint", &json!({})).unwrap();
    let layer = session.selected_layer().unwrap();
    let (w, h) = session.doc.project.texture_sets[0].size();
    assert_eq!(w, edge);
    let shift: u32 = std::env::var("TC_PICKUP_SHIFT").unwrap_or_else(|_| "0".into()).parse().unwrap();
    let expected_width = w >> shift;
    let brush_size = 100.0 * diameter as f32 / w as f32;
    let y = 0.25;
    let at = |offset: f32| Vec2::new(0.5 + offset / w as f32, y);
    execute(&mut session, "tool.material", &json!({"channel":"baseColor","solo":true,"color":[0.95,0.12,0.02]})).unwrap();
    execute(&mut session, "tool.brush", &json!({"size":brush_size*2.0,"hardness":65,"opacity":100})).unwrap();
    session.begin_stroke_uv(at(-(diameter as f32)), 1.0).unwrap();
    session.continue_stroke_uv(at(-0.4 * diameter as f32), 1.0);
    session.end_stroke().unwrap();
    execute(&mut session, "layer.instance", &json!({"layer":layer.0,"ts":0})).unwrap();
    execute(&mut session, "layer.select", &json!({"layer":layer.0})).unwrap();
    execute(&mut session, &format!("tool.{tool}"), &json!({})).unwrap();
    execute(&mut session, "tool.brush", &json!({"size":brush_size,"hardness":70,"spacing":20,"flow":100,"opacity":100,"cloneSource":"layer"})).unwrap();
    let source = at(-(diameter as f32) * 0.8);
    if tool == "clone" {
        execute(&mut session, "tool.cloneSource", &json!({"uv":[source.x,source.y]})).unwrap();
    }
    let seed = session.doc.pixels.layer(layer, Channel::BaseColor).unwrap().clone();
    let mut link = link();
    link.gpu_composite_enabled = gpu_display;
    link.real_gpu = true;
    if gpu_route {
        link.brush_device = Some(brush.clone());
    } else if !gpu_display {
        session.update();
    }
    let display = |link: &mut GpuLink, s: &mut Session| {
        let scene = link.sync(s, None, None, shift, 0.0);
        let gpu = &mut *brush.0.lock().unwrap();
        if let Some((mesh, id)) = &scene.mesh {
            gpu.renderer.set_mesh(&gpu.device, &gpu.queue, mesh, *id);
        }
        let (recreated, errors, waiting) = scene.apply_display(&mut gpu.renderer, &gpu.device, &gpu.queue);
        assert!(errors.is_empty(), "{errors:?}");
        record_recreated_uploads(&mut link.recreated.lock().unwrap(), &recreated, &scene);

        // Complete the initial atlas and pending uploads before advancing the simulated frame
        gpu.queue.submit([]);
        gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        waiting
    };
    let mut deferred_polls = 0_usize;
    let mut drain_display = |link: &mut GpuLink, session: &mut Session, phase: &str| {
        let deadline = Instant::now() + std::time::Duration::from_secs(90);
        loop {
            let waiting = display(link, session);
            deferred_polls += usize::from(waiting);
            let width = brush.0.lock().unwrap().renderer.display_textures()[0][0].width();
            if !waiting && width == expected_width && !link.display_pending(session) {
                break;
            }

            assert!(Instant::now() < deadline, "pickup {phase} at {width} pixels: {:?}", link.compositor_status());
        }
    };
    drain_display(&mut link, &mut session, "setup");
    session.brush_device = link.brush_device(&session);
    let offered = session.brush_device.is_some();
    let display_backend = link.compositor_status();
    let row = || {
        let gpu = brush.0.lock().unwrap();
        let texture = gpu.renderer.display_textures()[0][0];
        assert_eq!(texture.width(), expected_width);
        let yy = (y * (h >> shift) as f32) as u32;
        Readback::blocking_rows(&gpu.device, &gpu.queue, texture, yy..yy + 1).unwrap().2
    };
    let before = row();
    let setup_ms = started.elapsed().as_secs_f64() * 1000.0;
    let start = Instant::now();
    let mut first = None;
    let mut frames = Vec::new();
    let steps: usize = std::env::var("TC_PICKUP_STEPS").unwrap_or_else(|_| "13".into()).parse().unwrap();
    assert!(steps >= 2);
    let mut actual_gpu = false;
    let mut handoff_ms = 0.0;
    for step in 0..steps {
        let now = Instant::now();

        // Repeat the same pass in reverse for longer drags so all inputs stay over the authored source
        let position = 12 - (step % 24).abs_diff(12);
        let point = at(diameter as f32 * (-0.35 + position as f32 * 0.10));
        if step == 0 {
            session.begin_stroke_uv(point, 1.0).unwrap();
            actual_gpu = session.device_stroke().is_some();
        } else {
            if step == steps / 2 && route == "handoff" {
                assert!(session.device_stroke().is_some());
                session.materialize_device_stroke(Some("measured transfer to CPU"));
                handoff_ms = now.elapsed().as_secs_f64() * 1000.0;
            }
            session.continue_stroke_uv(point, 1.0);
        }
        drain_display(&mut link, &mut session, "drag");
        let pixels = row();
        if first.is_none() && pixels != before {
            first = Some(start.elapsed().as_secs_f64() * 1000.0);
        }
        if step > 0 {
            frames.push(now.elapsed().as_secs_f64() * 1000.0);
        }
    }
    if gpu_route && !actual_gpu {
        let reason = session
            .log
            .entries()
            .iter()
            .rev()
            .find(|entry| entry.message.contains("GPU brush could not start"))
            .map_or(display_backend.1, |entry| entry.message.as_str());
        println!("pickup routing offered={offered} display={} reason={reason}", display_backend.0);
    }

    // A rejected live preview can move an active GPU stroke to the CPU
    let gpu_at_commit = session.device_stroke().is_some();
    assert_eq!(actual_gpu && route != "handoff", gpu_at_commit, "the pickup route changed during the measured drag");
    let display_at_commit = link.compositors.get(session.ts()).is_some_and(SetCompositor::uses_gpu);
    if gpu_at_commit || matches!(route.as_str(), "hybrid" | "handoff") {
        assert!(display_at_commit, "the live display left the GPU during the drag");
    }
    let through_drag_ms = start.elapsed().as_secs_f64() * 1000.0;
    let end = Instant::now();
    session.end_stroke().unwrap();
    let commit_ms = end.elapsed().as_secs_f64() * 1000.0;
    drain_display(&mut link, &mut session, "commit");
    let committed = row();
    let visible_commit_ms = end.elapsed().as_secs_f64() * 1000.0;
    let image = session.doc.pixels.layer(layer, Channel::BaseColor).unwrap();
    if let Ok(path) = std::env::var("TC_PICKUP_PIXELS") {
        let mut output = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
        for (x, y) in image.allocated() {
            output.write_all(&x.to_le_bytes()).unwrap();
            output.write_all(&y.to_le_bytes()).unwrap();
            for &v in image.tile(x, y).unwrap() {
                output.write_all(&v.to_le_bytes()).unwrap();
            }
        }
    }
    let touched = image
        .allocated()
        .map(|(x, y)| {
            let old = seed.tile(x, y);
            image
                .tile(x, y)
                .unwrap()
                .chunks(image.comps())
                .enumerate()
                .filter(|(i, pixel)| {
                    let channels = pixel.len();
                    let previous = old.and_then(|data| data.get(i * channels..(i + 1) * channels));
                    previous.map_or_else(|| pixel.iter().any(|&v| v != 0), |v| v != *pixel)
                })
                .count()
        })
        .sum::<usize>();
    let changed = before.iter().zip(&committed).filter(|(a, b)| a != b).count();
    assert!(changed > 0 && first.is_some(), "{tool} must change visible texels");
    frames.sort_unstable_by(f64::total_cmp);
    println!(
        "pickup edge={edge} diameter={diameter} tool={tool} steps={steps} display_width={expected_width} requested_gpu={gpu_route} actual_gpu={actual_gpu} gpu_at_commit={gpu_at_commit} display_gpu={display_at_commit} handoff_ms={handoff_ms:.3} through_drag_ms={through_drag_ms:.3} setup_ms={setup_ms:.3} first_ms={:.3} drag_p95_ms={:.3} commit_ms={commit_ms:.3} visible_commit_ms={visible_commit_ms:.3} tiles={} changed_row_bytes={changed} touched_texels={touched} deferred_polls={deferred_polls}",
        first.unwrap(),
        frames[(frames.len() * 95).div_ceil(100) - 1],
        image.allocated_count()
    );
}
