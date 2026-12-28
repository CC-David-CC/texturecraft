//! Rendering-mode cache and frame-lifecycle regressions.

use super::frame_floor::{FLOOR_FRAMES, FLOOR_RANGE_S, FrameFloor};
use super::spp_control::{MAX_SPP, SPP_GROW_PAUSE_FRAMES, SppControl, next_spp, rescale_spp};
use super::{
    LOADING_RESTART_S, MOTION_SETTLE_S, Motion, OrbitCamera, SETTLE_HOLD_MAX_S, SETTLE_HOLD_SAMPLES, gpu_scene_key, holds_previous, scene_key,
    take_in_textures, textures_loading, traced_size,
};
use texturecraft_engine::Session;
use texturecraft_engine::geom::primitives;

/// A small, fully composed sphere avoids unrelated texture-loading transitions.
fn session() -> Session {
    let mut session = Session::new_project("t", primitives::sphere(1.0, 16, 8), "builtin:sphere", None, 128).unwrap();
    session.update();

    session
}

/// Bump-strength edits invalidate GPU scene data even without displaced geometry.
#[test]
fn height_strength_changes_restart_the_gpu_scene_without_displacement() {
    let mut session = session();
    let before = gpu_scene_key(&session);
    assert!(!session.doc.project.display.displacement);

    texturecraft_engine::execute(&mut session, "textureSet.settings", &serde_json::json!({"heightStrength": 5.0})).unwrap();
    session.update();

    assert_ne!(gpu_scene_key(&session), before, "the GPU shader must receive the new bump strength");
}

/// A refused CPU resize releases the previous export pixels but keeps the displayed texture.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_failed_cpu_resize_cannot_save_the_previous_frame() {
    let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let harness = egui_kittest::Harness::builder()
        .with_context_setup(crate::framework::install_headless)
        .build_eframe(|context| crate::TextureCraftApp::new(context, session()));
    let context = harness.ctx.clone();
    let mut app = harness.into_state();
    app.render.shown = Some((1, 1, vec![0; 4]));
    let texture = context.load_texture("previous render", egui::ColorImage::filled([1, 1], egui::Color32::BLACK), egui::TextureOptions::LINEAR);
    let texture_id = texture.id();
    app.render.texture = Some(texture);
    let oversized = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::splat(u32::MAX as f32));

    let mut output = context.run_ui(Default::default(), |ui| {
        super::advance_cpu(&mut app, ui.ctx(), oversized);
    });
    output.textures_delta.clear();

    assert!(app.render.cpu_error.is_some(), "the replacement render refuses a dimension that cannot fit");
    assert!(app.render.shown.is_none(), "Save cannot reuse the previous render's pixels");
    assert_eq!(app.render.texture.as_ref().map(egui::TextureHandle::id), Some(texture_id));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn post_effect_edit_retries_a_failed_cpu_start() {
    let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let harness = egui_kittest::Harness::builder()
        .with_context_setup(crate::framework::install_headless)
        .build_eframe(|context| crate::TextureCraftApp::new(context, session()));
    let context = harness.ctx.clone();
    let mut app = harness.into_state();
    let oversized = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::splat(u32::MAX as f32));
    let draw = |app: &mut crate::TextureCraftApp| {
        context
            .run_ui(Default::default(), |ui| {
                let _ = super::advance_cpu(app, ui.ctx(), oversized);
            })
            .drop_without_applying_deltas();
    };
    draw(&mut app);
    let previous_error = "previous render failure";
    app.render.cpu_error.as_mut().unwrap().1 = previous_error.into();

    draw(&mut app);
    assert_eq!(app.render.cpu_error.as_ref().unwrap().1, previous_error, "an unchanged request does not retry a failed allocation");

    texturecraft_engine::execute(&mut app.session, "display.set", &serde_json::json!({"postEffects": true, "vignette": 1.0})).unwrap();
    draw(&mut app);

    assert!(app.render.cpu_error.as_ref().unwrap().1.contains("Not enough memory"), "the changed settings try to start the render again");
}

/// Leaving Rendering mode after its first allocation fails permits another attempt.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn leaving_a_failed_first_render_clears_its_error() {
    let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let harness = egui_kittest::Harness::builder()
        .with_context_setup(crate::framework::install_headless)
        .build_eframe(|context| crate::TextureCraftApp::new(context, session()));
    let context = harness.ctx.clone();
    let mut app = harness.into_state();
    let oversized = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::splat(u32::MAX as f32));

    app.ui.mode = crate::state::Mode::Rendering;
    context
        .run_ui(Default::default(), |ui| {
            super::advance_cpu(&mut app, ui.ctx(), oversized);
        })
        .textures_delta
        .clear();
    assert!(app.render.cpu_error.is_some());
    assert!(app.render.texture.is_none());

    app.ui.mode = crate::state::Mode::Painting;
    context.run_ui(Default::default(), |ui| crate::viewport::central(&mut app, ui, false)).textures_delta.clear();

    assert!(app.render.cpu_error.is_none(), "a new render of the same scene must be able to retry");
}

/// Lets the held CPU render of `view` publish one result and returns once the UI can take it.
#[cfg(not(target_arch = "wasm32"))]
fn publish_cpu_frame(view: &super::RenderView) {
    let job = view.job.as_ref().expect("the CPU render runs");
    let publish_steps = job.publish_steps.as_ref().expect("the CPU render is held");
    publish_steps.recv().expect("the worker has a result to publish");
    publish_steps.recv().expect("the worker published it");
}

/// The 3D view says the render is starting for as long as it has no image, and the first image replaces the text.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn the_render_view_says_it_is_starting_until_its_first_image() {
    const SETTLE_FRAMES: usize = 4;

    let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut harness = egui_kittest::Harness::builder()
        .with_context_setup(crate::framework::install_headless)
        .build_eframe(|context| crate::TextureCraftApp::new(context, session()));
    let says_starting = |harness: &egui_kittest::Harness<'_, crate::TextureCraftApp>| {
        harness.output().shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == "Starting render..."))
    };
    harness.state_mut().ui.prefs.language = "en".into();
    harness.run_steps(SETTLE_FRAMES);
    assert!(!says_starting(&harness), "painting mode shows the scene");

    // The headless app renders on the CPU; the render waits to publish its first image
    harness.state_mut().render.hold_cpu_frames = true;
    harness.state_mut().ui.mode = crate::state::Mode::Rendering;
    for _ in 0..SETTLE_FRAMES {
        harness.run_steps(1);
        assert!(says_starting(&harness), "the render has no image yet");
    }

    publish_cpu_frame(&harness.state().render);
    harness.run_steps(1);
    assert!(harness.state().render.cpu_error.is_none(), "{:?}", harness.state().render.cpu_error);
    assert!(!says_starting(&harness), "the first image replaces the text");

    let texture_id = harness.state().render.texture.as_ref().expect("the first image has a texture").id();
    assert!(
        harness.output().shapes.iter().any(|clipped| match &clipped.shape {
            egui::Shape::Vec(shapes) => shapes.iter().any(|shape| shape.texture_id() == texture_id),
            shape => shape.texture_id() == texture_id,
        }),
        "the viewport draws the render texture"
    );
}

#[test]
fn saving_a_cpu_frame_twice_preserves_its_pixels() {
    let pixels = vec![10, 20, 30, 255, 40, 50, 60, 255];
    let view = super::RenderView { shown: Some((2, 1, pixels.clone())), ..Default::default() };

    for _ in 0..2 {
        let png = view.encode_shown_png().unwrap();
        let decoded = craft::image_codecs::decode(&png).unwrap();

        assert_eq!(decoded.dimensions(), (2, 1));
        assert_eq!(decoded.to_rgba8(), pixels);
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn post_effect_edits_update_the_finished_cpu_render_and_saved_pixels() {
    use std::sync::Arc;

    let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let harness = egui_kittest::Harness::builder()
        .with_context_setup(crate::framework::install_headless)
        .build_eframe(|context| crate::TextureCraftApp::new(context, session()));
    let context = harness.ctx.clone();
    let mut app = harness.into_state();
    app.ui.render.max_samples = 2;
    app.ui.render.denoise = true;
    app.render.hold_cpu_frames = true;
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(48.0, 32.0));
    let frame = |app: &mut crate::TextureCraftApp, result_count: usize| {
        let effects = super::display(app).effects;
        let pass = |app: &mut crate::TextureCraftApp| {
            context
                .run_ui(Default::default(), |ui| {
                    let _ = super::advance_cpu(app, ui.ctx(), rect);
                })
                .drop_without_applying_deltas();
            assert!(app.render.cpu_error.is_none(), "{:?}", app.render.cpu_error);
            assert!(app.render.effect_error(effects).is_none(), "the CPU render resolves the requested effects");
        };

        // The worker waits for the publication handshake before filling the result slot
        pass(app);
        for _ in 0..result_count {
            publish_cpu_frame(&app.render);
            pass(app);
        }

        assert_eq!(app.render.samples, 2);
        assert_eq!(app.render.shown_effects, Some(effects));
    };
    frame(&mut app, 2);
    let job = app.render.job.as_ref().unwrap().latest.clone();
    let elapsed = app.render.elapsed;
    let baseline = app.render.shown.as_ref().unwrap().2.clone();
    let inject_failure = |effects| {
        *job.lock().unwrap() = Some(Err(super::FrameError::resolving(effects, "injected resolve allocation failure".into())));
    };
    let disabled = super::display(&app).effects;

    // The pass that meets the failure speaks it once through the window's status node, away from the focus
    inject_failure(disabled);
    context.enable_accesskit();
    let status = context.run_ui(Default::default(), |ui| {
        let _ = super::advance_cpu(&mut app, ui.ctx(), rect);
    });
    let announcement = status.platform_output.accesskit_update.as_ref().unwrap().nodes.iter().any(|(_, node)| {
        node.label().is_some_and(|label| label.contains("injected resolve allocation failure")) && node.live() == Some(egui::accesskit::Live::Polite)
    });
    status.drop_without_applying_deltas();
    assert!(app.render.effect_error(disabled).is_some(), "even the default resolve can fail recoverably");
    assert!(Arc::ptr_eq(&job, &app.render.job.as_ref().unwrap().latest), "a default resolve failure must keep the finished render");
    assert!(announcement, "the CPU resolve error is announced away from focus");
    assert!(app.render.cpu_failure_news.is_none(), "it is spoken once");

    texturecraft_engine::execute(&mut app.session, "display.set", &serde_json::json!({"postEffects": true, "vignette": 1.0})).unwrap();
    frame(&mut app, 1);

    assert!(Arc::ptr_eq(&job, &app.render.job.as_ref().unwrap().latest), "an effect edit preserves the job and its samples");
    assert_eq!(app.render.elapsed, elapsed);
    let shown = &app.render.shown.as_ref().unwrap().2;
    assert!(shown[0] < baseline[0], "the completed render's corners get darker");
    let png = app.render.encode_shown_png().unwrap();
    assert_eq!(craft::image_codecs::decode(&png).unwrap().to_rgba8(), app.render.shown.as_ref().unwrap().2);

    let failed = super::display(&app).effects;
    inject_failure(failed);
    context
        .run_ui(Default::default(), |ui| {
            let _ = super::advance_cpu(&mut app, ui.ctx(), rect);
        })
        .drop_without_applying_deltas();
    assert!(app.render.effect_error(failed).is_some());
    assert!(Arc::ptr_eq(&job, &app.render.job.as_ref().unwrap().latest), "a post-processing failure must keep the finished render");

    texturecraft_engine::execute(&mut app.session, "display.set", &serde_json::json!({"postEffects": false})).unwrap();
    frame(&mut app, 1);
    assert_eq!(app.render.shown.as_ref().unwrap().2, baseline);
    let current = super::display(&app).effects;
    assert!(app.render.effect_error(current).is_none());
    assert!(app.render.effect_error(failed).is_some(), "a round trip to failed settings can reveal the failure even if native requests coalesce");
    assert!(Arc::ptr_eq(&job, &app.render.job.as_ref().unwrap().latest), "changing effects recovers without tracing again");

    inject_failure(failed);
    context
        .run_ui(Default::default(), |ui| {
            let _ = super::advance_cpu(&mut app, ui.ctx(), rect);
        })
        .drop_without_applying_deltas();
    assert!(app.render.effect_error(current).is_none(), "a late failure cannot invalidate the frame for new settings");
    assert!(app.render.effect_error(failed).is_some(), "a late failure remains associated with the settings that produced it");
    assert_eq!(app.render.shown.as_ref().unwrap().2, baseline);
}

/// A cached environment identifies its source without retaining deleted pixels.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn environment_cache_retains_source_identity_until_replaced() {
    use std::sync::Arc;
    use texturecraft_engine::compose::ImageRes;

    // Hold the language stable during the harness's initial frame
    let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut app = egui_kittest::Harness::builder()
        .with_context_setup(crate::framework::install_headless)
        .build_eframe(|context| crate::TextureCraftApp::new(context, session()))
        .into_state();
    app.session.doc.project.display.environment = "resource:environment".into();
    let source = Arc::new(ImageRes::new(2, 1, vec![[1.0, 0.0, 0.0, 1.0]; 2], false));
    let original_source = Arc::downgrade(&source);
    app.session.images.insert("environment".into(), source);
    let first_key = gpu_scene_key(&app.session);
    let first = super::trace_scene(&app, false).env;
    assert!(Arc::ptr_eq(&first, &super::trace_scene(&app, false).env), "unchanged images reuse the decoded environment");

    let replacement = Arc::new(ImageRes::new(2, 1, vec![[0.0, 1.0, 0.0, 1.0]; 2], false));
    app.session.images.insert("environment".into(), replacement.clone());

    assert!(original_source.upgrade().is_none(), "replacing the resource releases its decoded pixels immediately");
    assert_ne!(first_key, gpu_scene_key(&app.session), "a new source restarts tracing under the same environment name");
    let second = super::trace_scene(&app, false).env;
    assert!(!Arc::ptr_eq(&first, &second));
    assert_ne!(first.data, second.data, "replacing the image changes the lighting");
    assert!(Arc::ptr_eq(&second, &super::trace_scene(&app, false).env));

    app.session.images.insert("renamed".into(), replacement);
    app.session.doc.project.display.environment = "resource:renamed".into();
    assert!(!Arc::ptr_eq(&second, &super::trace_scene(&app, false).env), "the environment name is also part of the key");
}

/// The display background is drawn into the render, so a new color starts it over.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_new_display_background_restarts_the_render() {
    let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut app = egui_kittest::Harness::builder()
        .with_context_setup(crate::framework::install_headless)
        .build_eframe(|context| crate::TextureCraftApp::new(context, session()))
        .into_state();
    let before = super::key(&app, "scene", (64, 64));
    assert_eq!(super::key(&app, "scene", (64, 64)), before);

    app.ui.prefs.background[0] = [0.9, 0.1, 0.1];

    assert_ne!(super::key(&app, "scene", (64, 64)), before);
}

/// Create one harness device, skipping unavailable or non-compute backends.
#[cfg(not(target_arch = "wasm32"))]
fn gpu_app() -> Option<crate::TextureCraftApp> {
    use eframe::egui_wgpu::{RenderState, RendererOptions, WgpuConfiguration};
    use egui_kittest::wgpu::{WgpuTestRenderer, default_wgpu_setup};

    let setup = default_wgpu_setup();
    let instance = pollster::block_on(setup.new_instance());
    let configuration = WgpuConfiguration { wgpu_setup: setup, ..Default::default() };
    let render_state = match pollster::block_on(RenderState::create(&configuration, &instance, None, RendererOptions::PREDICTABLE)) {
        Ok(render_state) => render_state,
        Err(error) => {
            eprintln!("skipping: could not create the harness GPU device: {error}");
            return None;
        }
    };

    let adapter = render_state.adapter.get_info();
    if !super::GpuTracer::supported(&render_state.device) {
        eprintln!("skipping: harness adapter {} ({:?}) cannot run the GPU tracer", adapter.name, adapter.backend);
        return None;
    }

    eprintln!("GPU lifecycle test adapter: {} ({:?})", adapter.name, adapter.backend);

    // Hold the language stable during the harness's initial frame
    let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut app = egui_kittest::Harness::builder()
        .with_size(egui::vec2(800.0, 600.0))
        .renderer(WgpuTestRenderer::from_render_state(render_state))
        .with_context_setup(crate::framework::install_headless)
        .build_eframe(|context| crate::TextureCraftApp::new(context, session()))
        .into_state();
    app.session.update();
    for cache in &mut app.session.caches {
        cache.upload.clear();
    }

    Some(app)
}

/// Build a GPU rendering frame at a controlled time without executing its callback.
#[cfg(not(target_arch = "wasm32"))]
fn draw_gpu(app: &mut crate::TextureCraftApp, context: &egui::Context, time: f64) -> egui::FullOutput {
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(128.0, 96.0));
    context.run_ui(egui::RawInput { time: Some(time), ..Default::default() }, |ui| {
        // The pass paints what it advanced, as the 3D view does: the texture, and the callback that traces
        let frame = super::advance_gpu(app, ui.ctx(), rect).expect("the GPU traces");
        let frame = match frame.callback {
            Some(callback) => super::RenderFrame::Gpu { texture: frame.texture, callback: Box::new(callback) },
            None => super::RenderFrame::Texture { texture: frame.texture },
        };
        ui.painter().extend(super::paint(&frame, rect));
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn report_gpu_error(app: &crate::TextureCraftApp, error: &str) {
    let effects = super::display(app).effects;
    app.render.gpu.as_ref().unwrap().status.lock().unwrap().error = Some((effects, error.into()));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn post_effect_edit_keeps_the_first_samples_after_displacement_preparation() {
    let Some(mut app) = gpu_app() else { return };
    let context = egui::Context::default();
    app.session.doc.project.display.displacement = true;
    texturecraft_engine::execute(&mut app.session, "layer.add.fill", &serde_json::json!({"height": 0.8})).unwrap();
    let previous_revision = app.session.caches[0].revision;

    // The last height tile changes the composite revision in the frame that starts tracing
    for _ in 0..64 {
        draw_gpu(&mut app, &context, 0.0).drop_without_applying_deltas();
        if app.render.gpu.is_some() {
            break;
        }
    }

    assert_ne!(app.session.caches[0].revision, previous_revision);
    let view = app.render.gpu.as_ref().unwrap();
    view.status.lock().unwrap().samples = 1;

    texturecraft_engine::execute(&mut app.session, "display.set", &serde_json::json!({"postEffects": true, "vignette": 1.0})).unwrap();
    draw_gpu(&mut app, &context, 0.01).drop_without_applying_deltas();

    assert_eq!(app.render.samples, 1, "an effect edit must retain the first sample of the prepared geometry");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn post_effect_edits_update_the_finished_gpu_render_and_readback() {
    let Some(mut app) = gpu_app() else { return };
    let context = egui::Context::default();
    let render = app.render_state.clone().unwrap();
    let draw = |app: &mut crate::TextureCraftApp, time| {
        let output = draw_gpu(app, &context, time);
        let screen = super::ScreenDescriptor { size_in_pixels: [128, 96], pixels_per_point: output.pixels_per_point };
        let jobs = context.tessellate(output.shapes, output.pixels_per_point);
        let mut encoder = render.device.create_command_encoder(&Default::default());
        let commands = render.renderer.write().update_buffers(&render.device, &render.queue, &mut encoder, &jobs, &screen);
        render.queue.submit(commands.into_iter().chain([encoder.finish()]));
    };
    let trace_work = || {
        let renderer = render.renderer.read();
        let trace = renderer.callback_resources.get::<super::TraceState>().unwrap();
        (trace.resets, trace.sampling_passes)
    };
    app.ui.render.max_samples = 1;
    app.ui.render.denoise = true;
    draw_gpu(&mut app, &context, 0.0).drop_without_applying_deltas();
    draw(&mut app, MOTION_SETTLE_S + 0.1);
    let before_edit = trace_work();
    assert_eq!(before_edit, (1, 1), "the initial callback resets and traces");
    let view = app.render.gpu.as_ref().unwrap();
    assert_eq!(view.status.lock().unwrap().samples, 1);
    let (_, _, before) = super::Readback::blocking(&render.device, &render.queue, &view.out).unwrap();
    let key = view.key.clone();
    *view.read.lock().unwrap() = super::Read::Wanted;

    texturecraft_engine::execute(&mut app.session, "display.set", &serde_json::json!({"postEffects": true, "vignette": 1.0})).unwrap();
    draw(&mut app, MOTION_SETTLE_S + 0.2);

    let view = app.render.gpu.as_ref().unwrap();
    assert_eq!(view.key, key, "effect edits keep the accumulation");
    assert_eq!(app.render.samples, 1, "there is no frame at zero samples");
    assert_eq!(trace_work(), before_edit, "the edited callback neither resets nor traces again");
    let (_, _, shown) = super::Readback::blocking(&render.device, &render.queue, &view.out).unwrap();
    assert!(shown[0] < before[0], "effect edits refresh the output texture after sampling ends");
    let read = view.read.lock().unwrap();
    let super::Read::Copied(readback) = &*read else { panic!("Save render did not copy the updated texture") };
    readback.map();
    render.device.poll(texturecraft_render::wgpu::PollType::Wait { submission_index: None, timeout: None }).unwrap();
    assert_eq!(readback.take().flatten().unwrap().2, shown);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn independent_viewports_can_render_while_both_are_open() {
    let Some(first) = gpu_app() else { return };
    let second = gpu_app().expect("the second viewport can use the same adapter");

    assert!(first.gpu.is_some(), "the first viewport has a renderer");
    assert!(second.gpu.is_some(), "the second viewport has a renderer");
}

/// A frame that runs a second pass steers the samples per frame once, as a frame of one pass does: the second pass
/// has the same frame time, and counting it again would grow the samples twice as fast.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_second_pass_does_not_steer_the_samples_per_frame_again() {
    let Some(mut once) = gpu_app() else { return };
    let mut twice = gpu_app().expect("the second app can use the same adapter");
    let (one_pass, two_passes) = (egui::Context::default(), egui::Context::default());
    // The samples per frame follow the framework's pass clock (`pass_elapsed`), which its pass hooks keep
    crate::framework::install_headless(&one_pass);
    crate::framework::install_headless(&two_passes);
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(128.0, 96.0));

    for frame in 0..8 {
        let input = || egui::RawInput { time: Some(f64::from(frame) / 60.0), ..Default::default() };
        one_pass
            .run_ui(input(), |ui| {
                assert!(super::advance_gpu(&mut once, ui.ctx(), rect).is_some());
            })
            .drop_without_applying_deltas();
        let mut passes = 0;
        two_passes
            .run_ui(input(), |ui| {
                passes += 1;
                if ui.ctx().current_pass_index() == 0 {
                    ui.ctx().request_discard("a second pass of the same frame");
                }
                assert!(super::advance_gpu(&mut twice, ui.ctx(), rect).is_some());
            })
            .drop_without_applying_deltas();
        assert_eq!(passes, 2, "the frame reran its pass");
    }

    let (spp_once, spp_twice) = (once.render.gpu.as_ref().unwrap().spp, twice.render.gpu.as_ref().unwrap().spp);
    assert!(spp_once > 1, "quick frames grow the samples per frame");
    assert_eq!(spp_twice, spp_once, "the second passes did not steer them again");
}

/// A first completed callback must survive a slow frame's switch to full resolution.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn settling_after_the_first_gpu_frame_keeps_its_image() {
    let Some(mut app) = gpu_app() else { return };

    let context = egui::Context::default();
    draw_gpu(&mut app, &context, 0.0).drop_without_applying_deltas();
    let view = app.render.gpu.as_ref().unwrap();
    let previous_texture = view.texture;

    // The callback finishes the first frame before a slow frame returns to the UI
    view.status.lock().unwrap().samples = 1;
    assert!(!view.has_image);

    draw_gpu(&mut app, &context, MOTION_SETTLE_S + 0.1).drop_without_applying_deltas();

    let view = app.render.gpu.as_ref().unwrap();
    assert_eq!(view.size, (128, 96));
    assert!(view.has_image, "resizing must read the completed callback before replacing its status");
    assert_eq!(view.held, Some(previous_texture));
}

/// An error the GPU reports while tracing is shown and the scene stays off the CPU tracer, until it changes.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_gpu_trace_error_is_shown_without_a_cpu_render() {
    let Some(mut app) = gpu_app() else { return };

    let context = egui::Context::default();
    draw_gpu(&mut app, &context, 0.0).drop_without_applying_deltas();
    let error = "The GPU reported an error in GPU path tracing: a test";
    report_gpu_error(&app, error);

    for frame in 1..=2 {
        draw_gpu(&mut app, &context, f64::from(frame) * 0.01).drop_without_applying_deltas();
        assert!(app.render.job.is_none(), "frame {frame}: no CPU render");
        assert_eq!(app.render.gpu_failure.as_ref().map(|(_, shown)| shown.as_str()), Some(error));
    }
    let raised = app.notices.shown().iter().filter(|notice| notice.error && notice.text.contains(error)).count();
    assert_eq!(raised, 1, "the error is told once, not on every frame");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn post_effect_edit_retries_a_failed_gpu_render() {
    let Some(mut app) = gpu_app() else { return };

    let context = egui::Context::default();
    draw_gpu(&mut app, &context, 0.0).drop_without_applying_deltas();
    let error = "The GPU reported an error in GPU path tracing: a test";
    report_gpu_error(&app, error);
    draw_gpu(&mut app, &context, 0.01).drop_without_applying_deltas();
    assert!(app.render.gpu_failure.is_some());

    texturecraft_engine::execute(&mut app.session, "display.set", &serde_json::json!({"postEffects": true, "vignette": 1.0})).unwrap();
    let output = draw_gpu(&mut app, &context, 0.02);
    let jobs = context.tessellate(output.shapes, output.pixels_per_point);

    assert!(app.render.gpu_failure.is_none(), "the changed settings can render after a failure");
    assert!(jobs.iter().any(|job| matches!(job.primitive, egui::epaint::Primitive::Callback(_))), "the failed render gets a new tracing callback");
}

/// After a GPU error the retained image can still be saved: the save reads it back although
/// no more samples are traced
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_failed_gpu_render_still_reads_its_image_back_for_saving() {
    let Some(mut app) = gpu_app() else { return };

    let context = egui::Context::default();
    draw_gpu(&mut app, &context, 0.0).drop_without_applying_deltas();
    let error = "The GPU reported an error in GPU path tracing: a test";
    report_gpu_error(&app, error);
    draw_gpu(&mut app, &context, 0.01).drop_without_applying_deltas();
    assert!(app.render.gpu_failure.is_some());

    // "Save render..." asks for the copy
    *app.render.gpu.as_ref().unwrap().read.lock().unwrap() = super::Read::Wanted;
    draw_gpu(&mut app, &context, 0.02).drop_without_applying_deltas();
    assert!(!matches!(*app.render.gpu.as_ref().unwrap().read.lock().unwrap(), super::Read::Wanted), "the failed render copies its image for the save");
}

/// A save while the failure view shows the retained smaller image copies that image, not the
/// new full-size texture the failed trace never resolved
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_failed_render_saves_the_image_it_shows() {
    let Some(mut app) = gpu_app() else { return };

    let context = egui::Context::default();
    draw_gpu(&mut app, &context, 0.0).drop_without_applying_deltas();
    let view = app.render.gpu.as_ref().unwrap();
    let retained = (view.out.width(), view.out.height());
    view.status.lock().unwrap().samples = 1;

    // The camera settles: the view grows to full size and keeps the smaller image up
    draw_gpu(&mut app, &context, MOTION_SETTLE_S + 0.1).drop_without_applying_deltas();
    let view = app.render.gpu.as_ref().unwrap();
    assert!(view.held.is_some() && (view.out.width(), view.out.height()) != retained);
    let error = "The GPU reported an error in GPU path tracing: a test";
    report_gpu_error(&app, error);
    draw_gpu(&mut app, &context, MOTION_SETTLE_S + 0.11).drop_without_applying_deltas();
    assert!(app.render.gpu_failure.is_some());

    // "Save render..." asks for the copy: it holds the retained image
    *app.render.gpu.as_ref().unwrap().read.lock().unwrap() = super::Read::Wanted;
    draw_gpu(&mut app, &context, MOTION_SETTLE_S + 0.12).drop_without_applying_deltas();
    let view = app.render.gpu.as_ref().unwrap();
    let read = view.read.lock().unwrap();
    let readback = match &*read {
        super::Read::Copied(readback) => {
            readback.map();
            readback
        }
        super::Read::Mapping(readback) => readback,
        _ => panic!("the failed render copies its image for the save"),
    };
    let device = &app.render_state.as_ref().unwrap().device;
    device.poll(texturecraft_render::wgpu::PollType::Wait { submission_index: None, timeout: None }).unwrap();
    let (width, height, _) = readback.take().flatten().expect("the copy maps");
    assert_eq!((width, height), retained, "the save copies the image on screen");
}

/// An error of the scene traced before a change is not held against the changed scene,
/// which renders on the GPU
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_gpu_trace_error_of_a_previous_scene_is_discarded() {
    let Some(mut app) = gpu_app() else { return };

    let context = egui::Context::default();
    draw_gpu(&mut app, &context, 0.0).drop_without_applying_deltas();
    let error = "The GPU reported an error in GPU path tracing: a test";
    report_gpu_error(&app, error);

    // The scene changes before the next frame reads the error
    texturecraft_engine::execute(&mut app.session, "textureSet.settings", &serde_json::json!({"heightStrength": 5.0})).unwrap();
    app.session.update();
    draw_gpu(&mut app, &context, 0.01).drop_without_applying_deltas();
    assert!(app.render.gpu_failure.is_none() && app.render.gpu_error.is_none(), "the changed scene is not refused");
    assert!(app.render.job.is_none(), "no CPU render");
    assert_eq!(app.render.gpu.as_ref().unwrap().scene_key, gpu_scene_key(&app.session), "the changed scene is traced");
}

/// A finished low-sample render must wake again to release its retained preview.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_low_sample_limit_schedules_the_held_image_timeout() {
    let Some(mut app) = gpu_app() else { return };

    app.ui.render.max_samples = 1;
    let context = egui::Context::default();
    draw_gpu(&mut app, &context, 0.0).drop_without_applying_deltas();
    let view = app.render.gpu.as_mut().unwrap();
    view.has_image = true;
    view.status.lock().unwrap().samples = 1;
    let settled_at = MOTION_SETTLE_S + 0.1;
    draw_gpu(&mut app, &context, settled_at).drop_without_applying_deltas();
    app.render.gpu.as_ref().unwrap().status.lock().unwrap().samples = 1;

    for frame in 1..=5 {
        let output = draw_gpu(&mut app, &context, settled_at + f64::from(frame) * 0.01);
        let delay = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        output.drop_without_applying_deltas();
        assert!(delay.as_secs_f64() <= SETTLE_HOLD_MAX_S, "a finished render must wake to release its held image: {delay:?}");
    }

    draw_gpu(&mut app, &context, settled_at + SETTLE_HOLD_MAX_S + 0.01).drop_without_applying_deltas();
    assert!(app.render.gpu.as_ref().unwrap().held.is_none());
}

/// Every composited chunk bumps a revision. The CPU render restarts on it (it reads the
/// composites); the GPU render does not (it copies the display textures when they change,
/// throttled while loading) unless the heights displace its geometry.
#[test]
fn composited_chunks_restart_the_gpu_render_only_when_displaced() {
    let mut session = session();
    let (cpu, gpu) = (scene_key(&session, true), gpu_scene_key(&session));
    session.caches[0].revision += 1;

    assert_ne!(scene_key(&session, true), cpu);
    assert_eq!(gpu_scene_key(&session), gpu, "the GPU scene is kept while textures load");

    session.doc.project.display.displacement = true;
    let displaced = gpu_scene_key(&session);
    session.caches[0].revision += 1;

    assert_ne!(gpu_scene_key(&session), displaced, "displaced geometry follows the heights");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn gpu_owned_edits_reach_the_cpu_tracer_and_displaced_geometry() {
    use serde_json::json;
    use std::sync::Arc;
    use texturecraft_engine::core::Channel;

    let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut app = egui_kittest::Harness::builder()
        .with_context_setup(crate::framework::install_headless)
        .build_eframe(|context| crate::TextureCraftApp::new(context, session()))
        .into_state();
    let cpu_revision = app.session.caches[0].revision;
    let flat = super::trace_scene(&app, false);
    assert!(Arc::ptr_eq(&flat.mesh, &app.session.mesh));

    app.session.doc.project.display.displacement = true;
    let cpu_key = scene_key(&app.session, true);
    let displaced_key = gpu_scene_key(&app.session);
    let neutral = super::trace_scene(&app, false);
    texturecraft_engine::execute(&mut app.session, "layer.add.fill", &json!({"color": [0.95, 0.05, 0.05], "height": 0.8})).unwrap();

    assert_eq!(app.session.caches[0].revision, cpu_revision);
    assert_ne!(scene_key(&app.session, true), cpu_key);
    assert_ne!(gpu_scene_key(&app.session), displaced_key);
    assert!((0..64).any(|_| super::prepare_cpu_materials(&mut app.session, true)), "material preparation finishes across frame slices");
    let cpu = super::trace_scene(&app, true);
    let set = &cpu.sets[0].composite;
    let i = app.session.caches[0].gbuf.tri.iter().position(|&tri| tri != texturecraft_engine::geom::NO_TRI).unwrap() as u32;
    let color = set.value(Channel::BaseColor, i % set.resolution, i / set.resolution);
    assert!(color[0] > 0.9 && color[1] < 0.1, "{color:?}");

    let displaced = super::trace_scene(&app, false);
    assert!(Arc::ptr_eq(&cpu.mesh, &displaced.mesh));
    assert_ne!(displaced.mesh.positions, neutral.mesh.positions);
    assert!(super::prepare_cpu_materials(&mut app.session, false));
    let updated = super::trace_scene(&app, false);
    assert_eq!(displaced.mesh.positions, updated.mesh.positions);
}

/// Loading lasts until the composited tiles are uploaded too (the GPU render reads them).
#[test]
fn textures_load_until_their_tiles_are_uploaded() {
    let mut session = session();
    session.caches[0].upload.clear();
    assert!(!textures_loading(&session));

    session.caches[0].upload.insert((0, 0));
    assert!(textures_loading(&session), "a tile waits to be uploaded");

    session.caches[0].upload.clear();
    session.caches[0].invalidate_all();
    assert!(textures_loading(&session), "tiles wait to be composited");
}

/// Motion traces fewer pixels in the view's shape, without shrinking views already at the floor.
#[test]
fn a_moving_camera_traces_smaller_and_a_still_one_at_full_size() {
    for full in [(1600, 900), (1001, 601), (20, 400), (16, 16), (8, 12)] {
        assert_eq!(traced_size(full, false), full, "a still camera traces the whole view");

        let moving = traced_size(full, true);
        assert!(moving.0 <= full.0 && moving.1 <= full.1, "a moving camera never traces more: {full:?} -> {moving:?}");
    }

    for full in [(1600, 900), (1001, 601)] {
        let moving = traced_size(full, true);
        assert!(moving.0 < full.0 && moving.1 < full.1, "a large moving view is traced smaller: {full:?} -> {moving:?}");

        // The traced image is stretched over the view: its shape stays within a pixel of the view's
        let (width_share, height_share) = (f64::from(moving.0) / f64::from(full.0), f64::from(moving.1) / f64::from(full.1));
        assert!((width_share - height_share).abs() * f64::from(full.0.max(full.1)) <= 1.0, "{full:?} -> {moving:?}");
    }

    for tiny in [(16, 16), (8, 12)] {
        assert_eq!(traced_size(tiny, true), tiny, "a view at or under the floor is not shrunk");
    }
    let narrow = traced_size((20, 400), true);
    assert!(narrow.0 >= traced_size((16, 16), true).0, "the narrow side stays at the floor: {narrow:?}");
}

/// Camera changes and unfinished uploads keep the preview small until activity settles.
#[test]
fn motion_starts_on_a_camera_change_and_settles_after_a_moment() {
    let mut motion = Motion::default();
    let mut camera = OrbitCamera::default();
    assert!(motion.moving(&camera, 0.0, false), "a render that just started opens at the smaller size");
    assert!(!motion.moving(&camera, 1.0, false));

    camera.yaw += 0.1;
    assert!(motion.moving(&camera, 2.0, false));
    assert!(motion.moving(&camera, 2.0 + MOTION_SETTLE_S * 0.5, false));
    assert!(!motion.moving(&camera, 2.0 + MOTION_SETTLE_S * 1.5, false));

    assert!(motion.moving(&camera, 5.0, true), "textures still loading count as motion");
    assert!(motion.moving(&camera, 5.0 + MOTION_SETTLE_S * 0.5, false), "and settle a moment after they finish");
    assert!(!motion.moving(&camera, 5.0 + MOTION_SETTLE_S * 1.5, false));
}

/// Either sufficient samples or the deadline replaces the retained preview.
#[test]
fn the_soft_image_stays_until_the_full_size_render_has_samples_or_time_runs_out() {
    assert!(holds_previous(0, 0.0));
    assert!(holds_previous(SETTLE_HOLD_SAMPLES - 1, SETTLE_HOLD_MAX_S * 0.5));
    assert!(!holds_previous(SETTLE_HOLD_SAMPLES, 0.0), "enough samples: show the new render");
    assert!(!holds_previous(0, SETTLE_HOLD_MAX_S), "a slow GPU: don't hold it forever");
}

/// Sampling grows gradually, holds through jitter and cuts promptly on overload.
#[test]
fn samples_per_frame_grow_slowly_hold_in_between_and_drop_fast() {
    let (floor, free) = (1.0 / 144.0, SPP_GROW_PAUSE_FRAMES);

    assert_eq!(next_spp(4, floor, floor, free), 5, "frames at the refresh rate: one more");
    assert_eq!(next_spp(MAX_SPP, floor, floor, free), MAX_SPP);
    assert_eq!(next_spp(4, floor, floor, 0), 4, "just after a cut: no growth yet");
    assert_eq!(next_spp(6, floor * 1.4, floor, free), 6, "between the limits: steady");
    assert_eq!(next_spp(8, floor * 2.5, floor, free), 5, "slow frame: cut by the overshoot (8 * 1.75/2.5), more than a quarter");
    assert_eq!(next_spp(8, floor * 1.7, floor, free), 8, "a little slow: steady, not a cut (cuts are for real overload)");
    assert_eq!(next_spp(8, floor * 1.8, floor, free), 6, "slightly over the limit: a quarter fewer");
    assert_eq!(next_spp(8, floor * 20.0, floor, free), 1, "very slow frame: by the overshoot, at least one");
    assert_eq!(next_spp(1, floor * 20.0, floor, free), 1);
}

/// With vsync on a 60 Hz display every frame takes ~16.7 ms however light: that is the
/// refresh, not a slow GPU, so the samples grow; a missed refresh (two intervals) cuts them.
#[test]
fn samples_per_frame_grow_at_60_hz_and_drop_on_a_missed_refresh() {
    let refresh_seconds = 1.0 / 60.0;
    let mut control = SppControl::default();
    let mut spp = 2;

    for _ in 0..10 {
        spp = control.next(spp, refresh_seconds);
    }

    assert_eq!(spp, 12, "one more per frame at the refresh rate");

    let cut = control.next(spp, 2.0 * refresh_seconds);
    assert!(cut < spp && cut >= spp / 2, "a missed refresh cuts: {spp} -> {cut}");

    // No climb straight back to the frame that missed: steady for a while, then growth again
    let mut after = cut;
    for _ in 0..SPP_GROW_PAUSE_FRAMES - 1 {
        after = control.next(after, refresh_seconds);
    }

    assert_eq!(after, cut, "steady after the cut");

    for _ in 0..3 {
        after = control.next(after, refresh_seconds);
    }

    assert!(after > cut, "then it grows again");
}

/// Frames that are not paced by the display (or take almost no work) can be a few ms; a frame
/// that then does real work must not read as slow and cut the samples to one (the render was
/// left grainy for seconds).
#[test]
fn a_few_very_quick_frames_do_not_collapse_the_samples_per_frame() {
    let mut control = SppControl::default();
    for _ in 0..5 {
        control.next(4, 0.003);
    }

    let working_seconds = 0.012;
    let mut spp = 4;

    for _ in 0..10 {
        spp = control.next(spp, working_seconds);
    }

    assert!(spp >= 4, "12 ms frames after 3 ms ones are fine: {spp}");
}

/// Invalid timings are ignored and old timings expire within the bounded window.
#[test]
fn the_frame_floor_is_the_quickest_recent_frame_within_range() {
    let mut floor = FrameFloor::default();

    assert_eq!(floor.push(1.0 / 60.0), 1.0 / 60.0);
    assert_eq!(floor.push(0.05), 1.0 / 60.0, "a slow frame does not raise it");
    assert_eq!(floor.push(f64::NAN), 1.0 / 60.0, "a broken time is ignored");
    assert_eq!(floor.push(0.0001), FLOOR_RANGE_S.0, "never below the quick end of the range");

    for _ in 0..FLOOR_FRAMES {
        floor.push(0.2);
    }

    assert_eq!(floor.push(0.2), FLOOR_RANGE_S.1, "only recent frames count, and at most 1/30 s");
}

/// Resolution changes preserve approximate tracing work within the sample limits.
#[test]
fn samples_per_frame_follow_the_pixel_count_when_the_size_changes() {
    assert_eq!(rescale_spp(12, (500, 400), (1000, 800)), 3, "four times the pixels: a quarter of the samples");
    assert_eq!(rescale_spp(3, (1000, 800), (500, 400)), 12);
    assert_eq!(rescale_spp(1, (500, 400), (1000, 800)), 1, "never below one");
    assert_eq!(rescale_spp(16, (100, 100), (10, 10)), MAX_SPP, "never above the cap");
}

/// Loading throttles texture synchronization without delaying the first or settled update.
#[test]
fn loading_textures_are_taken_in_at_a_limited_rate() {
    assert!(take_in_textures(false, 1.0, 1.0), "not loading: every frame");
    assert!(!take_in_textures(true, 1.0 + LOADING_RESTART_S * 0.5, 1.0));
    assert!(take_in_textures(true, 1.0 + LOADING_RESTART_S, 1.0));
    assert!(take_in_textures(true, 0.0, f64::MIN), "the first frame always");
}
