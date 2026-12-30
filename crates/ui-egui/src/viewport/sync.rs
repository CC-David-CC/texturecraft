//! The one GPU scene update of a pass. Each view hands its frame to [`PendingSync`] from its canvas body; the update
//! both draws need is built once, after both views took their input, and runs ahead of the first view's draw.

use std::sync::{Arc, Mutex};

use craft::ui::canvas::CanvasSpace;
use craft::ui::primitives::PaintSlot;
use craft::ui::runtime::env::Env;
use craft::ui::runtime::frame;
use eframe::egui_wgpu::Callback;
use egui::{Rect, Ui};
use texturecraft_engine::core::BakedMap;
use texturecraft_engine::geom::glam::Vec2;
use texturecraft_engine::{Tool, ViewMode};
use texturecraft_render::renderer::ViewportHeight;
use texturecraft_render::{Frame, SetHighlight, Shade, ViewKind};

#[cfg(not(target_arch = "wasm32"))]
use super::material_priority::{self, MaterialPriority};
use crate::TextureCraftApp;
use crate::gpu::{AuxView, GpuReports, ViewCallback};
use crate::i18n::trf;

/// The shader's view modes (`Shade::view_mode`): the material, one channel, the aux texture (mesh map, mask or quick
/// mask), the UV checker, the combined normal, flat grey (2D only)
const VIEW_MODE_MATERIAL: u32 = 0;
const VIEW_MODE_CHANNEL: u32 = 1;
const VIEW_MODE_AUX_TEXTURE: u32 = 2;
const VIEW_MODE_UV_CHECKER: u32 = 3;
const VIEW_MODE_NORMAL_HEIGHT_MESH: u32 = 4;
const VIEW_MODE_UV_NEUTRAL: u32 = 5;

/// Where a test reads the view mode and wireframe of the last 2D frame
#[cfg(test)]
const TEST_UV_VIEW_MODE: &str = "uv_frame_view_mode";

/// How often the viewport checks whether the padding map across UV seams is ready: its worker does not request a frame
const SEAM_PADDING_POLL: std::time::Duration = std::time::Duration::from_millis(50);

/// Opacity of the wireframe polygon fill shows while the Show mesh wireframe switch is off
const POLYGON_FILL_WIREFRAME_OPACITY: f32 = 0.4;

/// Texture sets a GPU memory notice names before "...".
const MAX_NAMED_SETS: usize = 5;
/// Characters of a set name in that notice (long names are cut, with "...").
const MAX_NAME_CHARS: usize = 32;

/// What the views' aux texture shows: the quick mask being edited, a mesh map, the image a pending ID pick reads
/// instead of the ID mesh map, or a mask
fn aux_view(app: &TextureCraftApp) -> Option<AuxView> {
    match (app.session.view, app.picking_id_color) {
        _ if super::furniture::quick_mask_shown(app) => Some(AuxView::QuickMask),
        (ViewMode::MeshMap(BakedMap::Id), Some(pick)) => Some(AuxView::IdMask(pick.effect)),
        (ViewMode::MeshMap(map), _) => Some(AuxView::MeshMap(map)),
        (ViewMode::Mask(id), _) => Some(AuxView::Mask(id)),
        (ViewMode::Image, _) => Some(AuxView::Image),
        _ if app.ui.mode == crate::state::Mode::Baking && app.ui.bake_visualization.bent_normal_shown() => Some(AuxView::MeshMap(BakedMap::BentNormal)),
        _ => None,
    }
}

/// Whether the views draw the mesh wireframe (the 3D edges and the 2D UV edges follow the one switch)
fn wireframe_shown(ui: &crate::state::UiState, polygon_fill_tool: bool) -> bool {
    ui.mesh_wireframe || polygon_fill_tool
}

/// How the 2D view shades the active set: the view mode, the set's height settings, the wireframe and the background
pub(super) fn shade(app: &TextureCraftApp) -> Shade {
    shade_for_view(app, Some(app.session.ts()))
}

/// The 2D view's shading: with Bake mode's Neutral Material picked, flat grey under the UV edges, as the 3D view shows no
/// painted material
pub(super) fn shade_2d(app: &TextureCraftApp) -> Shade {
    let mut shade = shade(app);
    if super::neutral_shown(app) {
        shade.view_mode = VIEW_MODE_UV_NEUTRAL;
        shade.wireframe = true;
    }

    shade
}

/// How a view shades the mesh with the height settings of texture set `texture_set_index`. The 3D view passes none: it
/// shades each set with its own heights, which its frame carries (`ViewCallback::set_heights`).
pub(super) fn shade_for_view(app: &TextureCraftApp, texture_set_index: Option<usize>) -> Shade {
    let (view_mode, channel) = match app.session.view {
        _ if super::furniture::quick_mask_shown(app) => (VIEW_MODE_AUX_TEXTURE, 0),
        ViewMode::Material => (VIEW_MODE_MATERIAL, 0),
        ViewMode::Channel(selected_channel) => (VIEW_MODE_CHANNEL, selected_channel.index() as u32),
        ViewMode::MeshMap(_) | ViewMode::Mask(_) | ViewMode::Image => (VIEW_MODE_AUX_TEXTURE, 0),
        ViewMode::UvChecker => (VIEW_MODE_UV_CHECKER, 0),
        ViewMode::NormalHeightMesh => (VIEW_MODE_NORMAL_HEIGHT_MESH, 0),
    };
    let texture_set = texture_set_index.and_then(|index| app.session.doc.project.texture_sets.get(index));
    let height_strength = texture_set.map_or(1.0, |set| set.atlas_height_strength());
    let height_y_factor = texture_set.map_or(1.0, |set| set.atlas_height_y_factor());
    let height_in_normal = texture_set.is_none_or(|set| set.height_in_normal());
    let height_to_normal = texture_set.map_or_else(Default::default, |set| set.height_to_normal);

    // Polygon fill shows the polygons it fills without changing the saved wireframe toggles
    let polygon_fill_tool = super::paint_tool::tool_acts(app) && app.session.tool.tool == Tool::PolygonFill;
    Shade {
        height_strength,
        height_y_factor,
        height_in_normal,
        height_to_normal,
        view_mode,
        channel,
        wireframe: wireframe_shown(&app.ui, polygon_fill_tool),
        wireframe_3d: wireframe_shown(&app.ui, polygon_fill_tool),
        background: app.ui.prefs.background,

        // Polygon fill's own wireframe keeps its look when the user's opacity hides the switch's wireframe
        wireframe_opacity: if app.ui.mesh_wireframe { app.ui.wireframe_opacity / 100.0 } else { POLYGON_FILL_WIREFRAME_OPACITY },
        ..Shade::from_project(&app.session.doc.project)
    }
}

/// The edges of `texture_set` drawn in the theme's accent, in linear light as the shader blends it
pub(super) fn set_highlight(ui: &Ui, texture_set: usize) -> SetHighlight {
    let [r, g, b] = Env::of(ui).tokens.color.accent.indicator.to_linear();

    SetHighlight { set: texture_set, color: [r as f32, g as f32, b as f32] }
}

/// Show what the GPU side reported (each message once while its notice is up).
fn gpu_report_toasts(app: &mut TextureCraftApp, reports: GpuReports) {
    for (mesh, message) in reports.performance {
        if app.session.mesh_id == mesh {
            app.session.log.performance(message);
        }
    }
    let names: Vec<String> = reports.memory.iter().filter_map(|ts| app.session.doc.project.texture_sets.get(*ts).map(|t| t.name.clone())).collect();

    if !names.is_empty() {
        // Failed allocations are not retried, so one notice stays until the user dismisses it; a later failure
        // replaces it with the longer list
        // A notice the user dismissed starts the list afresh at the next failure
        match app.gpu_memory.1.take() {
            Some(shown) if app.notices.shown().iter().any(|notice| notice.text == shown) => app.withdraw(&shown),
            _ => app.gpu_memory.0.clear(),
        }
        let sets = &mut app.gpu_memory.0;
        for n in names {
            if !sets.contains(&n) {
                sets.push(n);
            }
        }
        let text = memory_notice(sets);
        app.gpu_memory.1 = Some(text.clone());
        app.toast_sticky(text);
    }
    for e in &reports.errors {
        app.post_once(trf("GPU error: {error}", &[("error", e)]), true);
    }
}

/// The notice for the texture sets whose display textures did not fit in GPU memory
fn memory_notice(sets: &[String]) -> String {
    match sets {
        [one] => trf(
            "Not enough GPU memory to show texture set \"{name}\" fully: lower the Texture resolution in Display Settings › Render settings. Painting and export are not affected.",
            &[("name", one)],
        ),
        many => {
            let short = |n: &String| match n.char_indices().nth(MAX_NAME_CHARS) {
                Some((cut, _)) => format!("\"{}...\"", &n[..cut]),
                None => format!("\"{n}\""),
            };
            let mut list = many.iter().take(MAX_NAMED_SETS).map(short).collect::<Vec<_>>().join(", ");
            if many.len() > MAX_NAMED_SETS {
                list.push_str(", ...");
            }
            trf(
                "Not enough GPU memory to show {count} texture sets fully ({names}): lower the Texture resolution in Display Settings › Render settings. Painting and export are not affected.",
                &[("count", &many.len()), ("names", &list)],
            )
        }
    }
}

/// A view's render size in device pixels, rounded as egui rounds the rect it draws the frame into, so the frame is
/// never stretched
fn frame_size_in_pixels(rect: Rect, pixels_per_point: f32) -> [u32; 2] {
    let pixels = |from: f32, to: f32| ((to * pixels_per_point).round() - (from * pixels_per_point).round()).max(1.0) as u32;
    [pixels(rect.left(), rect.right()), pixels(rect.top(), rect.bottom())]
}

/// The views' GPU frames of one pass. The first view's frame keeps its canvas's picture slot, so the scene update
/// built in [`finish`](Self::finish), after both views took their input, still paints ahead of either draw; a later
/// view's frame paints in its own canvas's picture at once.
pub(crate) struct PendingSync {
    // The canvases share this pass's repaint context
    ctx: egui::Context,
    aux: Option<AuxView>,
    first: Option<(PaintSlot, ViewCallback)>,
    visible_uv: Option<[Vec2; 2]>,
    #[cfg(not(target_arch = "wasm32"))]
    scene_size: Option<[u32; 2]>,
    /// The texture point under the pointer in either view: the GPU prepares the material pages there first.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) hover_uv: Option<Vec2>,
}

impl PendingSync {
    /// The sync of a pass in `ctx`, with the aux texture `app` shows as the pass starts, before the views' input.
    pub(crate) fn new(ctx: &egui::Context, app: &TextureCraftApp) -> Self {
        PendingSync {
            ctx: ctx.clone(),
            aux: aux_view(app),
            first: None,
            visible_uv: None,
            #[cfg(not(target_arch = "wasm32"))]
            scene_size: None,
            #[cfg(not(target_arch = "wasm32"))]
            hover_uv: None,
        }
    }

    /// Adds a view's `frame`, drawn over the canvas `space` shows. The frame takes its size from the view's rect at
    /// the space's pixel density; a 2D frame also records the texture bounds the view shows, which the upload serves
    /// first. A measuring run has no picture slot and adds nothing.
    pub(crate) fn add(&mut self, app: &mut TextureCraftApp, space: &CanvasSpace, mut frame: Frame) {
        frame.shade.bake = super::bake_visualization(app);
        #[cfg(test)]
        if matches!(frame.kind, ViewKind::Uv { .. }) {
            self.ctx.data_mut(|data| data.insert_temp(egui::Id::unique(TEST_UV_VIEW_MODE), (frame.shade.view_mode, frame.shade.wireframe)));
        }
        let Some(gpu) = &app.gpu else { return };
        let Some(slot) = space.picture_slot() else { return };

        // Request repaint from the canvas so it runs again and hands over the next frame
        // Replaying its last paint would stall uploads and compositing
        if gpu.display_pending(&app.session) || gpu.gpu_composite_pending() {
            frame::request_repaint(&self.ctx);
        }

        let rect = space.view.rect;
        frame.size = frame_size_in_pixels(rect, space.pixels_per_point);
        if matches!(frame.kind, ViewKind::Uv { .. }) {
            self.visible_uv = app.session.caches.get(app.session.ts()).map(|cache| crate::uv_view::uv_visible_bounds(&space.view, cache.size));
        }
        #[cfg(not(target_arch = "wasm32"))]
        if frame.kind == ViewKind::Scene {
            self.scene_size = Some(frame.size);
        }
        let set_heights =
            if frame.kind == ViewKind::Scene { app.session.doc.project.texture_sets.iter().map(ViewportHeight::from).collect() } else { Vec::new() };
        let callback = ViewCallback { frame, set_heights, sync: Mutex::new(None), rect, lost: gpu.lost.clone(), dropped: Arc::downgrade(&gpu.dropped) };
        if self.first.is_none() {
            self.first = Some((slot, callback));
        } else {
            space.paint_picture(&self.ctx, vec![Callback::new_paint_callback(rect, callback).into()]);
        }
    }

    /// Builds the one scene update of the pass and paints the first view's frame, carrying it, in that view's picture
    /// slot. Asks for another pass while the compositor or the display uploads have work left.
    pub(crate) fn finish(self, app: &mut TextureCraftApp) {
        let Some((slot, mut callback)) = self.first else { return };
        let Some(gpu) = app.gpu.as_mut() else { return };
        let start = crate::now_ms();
        let visible_uv = self.visible_uv;
        gpu.prefer_gpu_layers = app.ui.prefs.gpu_compositing;
        gpu.memory_budget_mb = app.ui.prefs.gpu_memory_budget_mb;
        gpu.material_start_preview = app.ui.prefs.material_start_preview;
        let shift = u32::from(app.ui.prefs.viewport_texture.min(2));
        #[cfg(not(target_arch = "wasm32"))]
        let (scene, camera_pending) = {
            let mut priority = MaterialPriority { hover_uv: self.hover_uv, ..Default::default() };
            if let Some(viewport) = self.scene_size
                && let Some(cache) = app.session.caches.get(app.session.ts())
                && gpu.wants_material_priority(&app.session)
                && app.ui.mode == crate::state::Mode::Painting
            {
                let shift = gpu.effective_material_shift(cache.size, shift);
                (priority.camera_tiles, priority.camera_pending) = material_priority::camera_tiles(&self.ctx, &app.session, viewport, shift);
            }
            let scene = gpu.sync_view_with_material_priority(
                &mut app.session,
                self.aux,
                callback.frame.shade.bake,
                shift,
                f64::from(app.profiler.logic_ms),
                (visible_uv, &priority),
            );
            (scene, priority.camera_pending)
        };
        #[cfg(target_arch = "wasm32")]
        let scene = gpu.sync_view(&mut app.session, self.aux, callback.frame.shade.bake, shift, f64::from(app.profiler.logic_ms), visible_uv);
        let reports = gpu.take_reports();
        let display_pending = gpu.display_pending(&app.session);
        let composite_pending = gpu.gpu_composite_pending();
        if scene.compositor_changed || display_pending || composite_pending {
            frame::request_repaint(&self.ctx);
        }
        if gpu.seam_padding_pending() {
            frame::request_repaint_after(&self.ctx, SEAM_PADDING_POLL.as_secs_f64());
        }
        #[cfg(not(target_arch = "wasm32"))]
        let cache_poll = gpu.material_cache_poll_after();
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(delay) = cache_poll {
            frame::request_repaint_after(&self.ctx, delay.as_secs_f64());
        }
        let sync_cpu_ms = crate::now_ms() - start;
        #[cfg(not(target_arch = "wasm32"))]
        gpu.record_diagnostics(
            &mut app.session,
            &self.ctx,
            crate::gpu::ViewportWake {
                composite_changed: scene.compositor_changed,
                display_pending,
                composite_pending,
                warmup_pending: cache_poll.is_some(),
                camera_pending,
            },
            sync_cpu_ms,
        );
        app.profiler.sync_ms += sync_cpu_ms as f32;
        gpu_report_toasts(app, reports);
        callback.sync = Mutex::new(Some(scene));
        slot.extend(&self.ctx, vec![Callback::new_paint_callback(callback.rect, callback).into()]);
    }
}

#[cfg(test)]
mod tests {
    use egui::accesskit::Role;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use serde_json::json;
    use texturecraft_engine::Session;

    use super::*;
    use crate::state::ViewLayout;

    /// Frames the start-up upload of a 1024 texel plane may take before the test gives up on it
    const SETTLE_FRAMES: usize = 240;

    /// A press in the 2D view of a split layout paints a dab after the 3D view handed over its frame; the pass's one
    /// scene update still carries that dab, so neither view draws a frame without it
    #[test]
    fn split_view_uploads_the_second_views_brush_before_either_draw() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = Session::new_project("split", texturecraft_engine::geom::primitives::plane(1.0, 1), "builtin:plane", None, 1024).unwrap();
        let mut harness = Harness::builder()
            .with_size(egui::vec2(1600.0, 960.0))
            .with_context_setup(crate::framework::install_headless)
            .build_eframe(|context| TextureCraftApp::new(context, session));
        // Both startup and the dab can span multiple tiles. Keep compositor time fixed so a slow
        // worker cannot slice those tiles across extra frames. The press still gets one drawn step.
        let mut gpu = crate::gpu::tests::link();
        gpu.composite_clock = || 0.0;
        harness.state_mut().gpu = Some(gpu);
        harness.state_mut().ui.layout = ViewLayout::Split;
        harness.state_mut().ui.swap_views = false;

        // Simulate the renderer consuming each update so a missing renderer cannot force a full resend
        let drawn_step = |harness: &mut Harness<'_, TextureCraftApp>| {
            harness.step();
            if let Some(gpu) = &harness.state().gpu {
                gpu.lost.store(false, std::sync::atomic::Ordering::Release);
            }
        };

        // Everything the project starts with is uploaded first, so the press's frame has only the dab to send
        let settled = |harness: &Harness<'_, TextureCraftApp>| {
            let cache = &harness.state().session.caches[0];
            cache.dirty.is_empty() && cache.upload.is_empty()
        };
        for _ in 0..SETTLE_FRAMES {
            if settled(&harness) {
                break;
            }

            drawn_step(&mut harness);
        }
        assert!(settled(&harness), "the start-up upload finishes");

        // The 3D view is pane 0, so the 2D view's texture lies under the middle of the right half
        let views = harness.get_by_role_and_label(Role::Group, super::super::layout::VIEWS_NAME).rect();
        let on_the_texture = egui::pos2(views.left() + views.width() * 0.75, views.center().y);
        harness.event(egui::Event::PointerMoved(on_the_texture));
        drawn_step(&mut harness);
        harness.event(egui::Event::PointerButton {
            pos: on_the_texture,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        drawn_step(&mut harness);

        assert!(harness.state().session.stroke_active(), "the press paints in the 2D view");
        assert!(settled(&harness), "the second view's dab waited for a later frame's scene update");

        harness.event(egui::Event::PointerButton {
            pos: on_the_texture,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        harness.step();
    }

    /// The first view's frame carries the pass's one scene update, so its draw precedes the second view's.
    #[test]
    fn the_scene_update_precedes_the_second_views_draw() {
        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        let session = Session::new_project("split", texturecraft_engine::geom::primitives::plane(1.0, 1), "builtin:plane", None, 1024).unwrap();
        let mut app = TextureCraftApp::new(&eframe::CreationContext::_new_kittest(ctx.clone()), session);
        app.gpu = Some(crate::gpu::tests::link());
        app.ui.layout = ViewLayout::Split;
        app.ui.swap_views = false;

        // The canvases show their picture from the second pass on
        let mut positions = Vec::new();
        for _ in 0..3 {
            let output = ctx.run_ui(Default::default(), |ui| super::super::central(&mut app, ui, false));
            // A canvas's picture slot holds its frame inside a list shape, in paint order
            fn callbacks(shape: &egui::Shape, into: &mut Vec<f32>) {
                match shape {
                    egui::Shape::Callback(callback) => into.push(callback.rect.left()),
                    egui::Shape::Vec(list) => list.iter().for_each(|shape| callbacks(shape, into)),
                    _ => {}
                }
            }
            positions = Vec::new();
            for clipped in &output.shapes {
                callbacks(&clipped.shape, &mut positions);
            }
            output.drop_without_applying_deltas();
        }

        assert_eq!(positions.len(), 2, "both views draw their frame: {positions:?}");
        assert!(positions[0] < positions[1], "the view carrying the scene update draws first: {positions:?}");
    }

    #[test]
    fn the_baking_2d_view_shows_the_picked_map_or_flat_grey_for_the_neutral_material() {
        use crate::state::Mode;

        // App creation and frames both set the shared UI language
        let _language_guard = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);

        let session =
            Session::new_project("Baking 2D", texturecraft_engine::geom::primitives::material_ball().unwrap(), "builtin:material_ball", None, 128).unwrap();
        let mut harness = Harness::builder()
            .with_size(egui::vec2(1600.0, 1000.0))
            .with_context_setup(crate::framework::install_headless)
            .build_eframe(|context| TextureCraftApp::new(context, session));
        harness.state_mut().ui.mode = Mode::Baking;
        harness.state_mut().ui.layout = ViewLayout::Split;
        harness.state_mut().ui.bake_visualization.neutral_shown = true;
        harness.run_steps(4);
        let uv_frame = |harness: &Harness<'_, TextureCraftApp>| {
            harness.ctx.data(|data| data.get_temp::<(u32, bool)>(egui::Id::unique(TEST_UV_VIEW_MODE))).expect("the 2D view submitted a frame")
        };
        assert_eq!(uv_frame(&harness), (VIEW_MODE_UV_NEUTRAL, true), "flat grey under the UV edges");

        harness.state_mut().session.view = ViewMode::MeshMap(BakedMap::AmbientOcclusion);
        harness.run_steps(3);
        assert_eq!(uv_frame(&harness).0, VIEW_MODE_AUX_TEXTURE, "a picked map shows in the 2D view too");

        let app = harness.state_mut();
        app.session.view = ViewMode::Material;
        app.session.bake_preview_begin_with(Vec::new(), true);
        assert_eq!(shade_2d(app).view_mode, VIEW_MODE_UV_NEUTRAL, "a bake that leaves the view alone keeps the setup material");

        app.session.bake_preview_begin(Vec::new());
        texturecraft_engine::execute(&mut app.session, "bake.preview", &json!({"show": "material"})).unwrap();
        assert_eq!(shade_2d(app).view_mode, VIEW_MODE_MATERIAL, "the live preview's Material choice takes over the 2D view");
    }

    #[test]
    fn picking_shows_the_id_mask_its_color_selection_reads() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        use texturecraft_engine::{StackTarget, execute};

        let mut session = texturecraft_engine::sample_session(256, 64).unwrap();
        execute(&mut session, "layer.add.fill", &json!(null)).unwrap();
        let effect = texturecraft_engine::core::LayerId(execute(&mut session, "mask.add.colorSelection", &json!(null)).unwrap()["effect"].as_u64().unwrap());
        session.target = StackTarget::Effect(effect);
        let mut harness = egui_kittest::Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .build_eframe(|context| TextureCraftApp::new(context, session));
        harness.run_steps(2);

        crate::id_color_pick::IdColorPick::start(harness.state_mut(), effect, None);

        assert_eq!(aux_view(harness.state()), Some(AuxView::IdMask(effect)), "the pick's own ID mask");

        crate::id_color_pick::IdColorPick::end(harness.state_mut());

        assert_eq!(aux_view(harness.state()), None, "the earlier view");
    }
}
