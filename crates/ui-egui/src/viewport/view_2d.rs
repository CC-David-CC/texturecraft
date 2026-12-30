//! The 2D (UV) pane: the active texture set's atlas on a framework canvas whose bound `CanvasView` is the one 2D view
//! state (`UiState::uv_view`). The canvas pans with the middle button and zooms with the wheel itself; on macOS the
//! middle button is the viewport tool's, whose middle drag zooms. The Alt chords are its Alt stand-in
//! ([`UvViewChords`]), which also takes a plain tool drag over when a camera chord goes down mid-drag; every other
//! press is the viewport tool's.
// PLAN: `mod view_2d;` in the viewport module is viewport-w4's line.

use craft::behavior::kurbo::{Point, Rect as DocRect, Size, Vec2 as DocVec};
use craft::ui::canvas::{Canvas, MiddlePress, NavigationOptions, StandInKey, ToolHost, ViewTarget, WheelScheme, canvas_space, tool_pass};
use craft::ui::canvas_controls::CanvasGrid;
use craft::ui::contract::{Bind, Show as _, ShowContainer as _};
use craft::ui::runtime::env::with_env;
use egui::{Rect, Ui, Vec2};
use texturecraft_engine::Tool;
use texturecraft_render::Frame;

use crate::TextureCraftApp;
use crate::bake_mode::{BakePaintMap, BakePaintTool};
use crate::i18n::tr;
use crate::nav_buttons::NavView;
use crate::uv_tile_grid::UvTileMarks;
use crate::uv_view::{self, SavedUvView};
use crate::viewport::layout::VIEW_2D;
use crate::viewport::paint_tool::{ViewTarget as ToolTarget, ViewportTool, clone_source_held, tool_acts};
use crate::viewport::sync::{PendingSync, shade_2d};

/// Shows the 2D pane in `ui`'s rect: follows this pass's divider drag (`divider_move`, the pane's size before and
/// after it), migrates a view saved in the old fields, takes F's request, shows the canvas with its marks, the painted
/// bake map and the viewport tool, then the pane's furniture, and keeps the view the pass ends with in the user's
/// state.
pub(crate) fn show(app: &mut TextureCraftApp, ui: &mut Ui, sync: &mut PendingSync, divider_move: Option<(Vec2, Vec2)>) {
    let rect = ui.max_rect();
    let pixels_per_point = ui.ctx().pixels_per_point();
    let ts = app.session.ts();
    let layout = uv_view::UvLayout::of(app.session.doc.project.texture_sets.get(ts));
    let atlas = layout.size;

    // A divider drag keeps the texture on screen; a layout change or a window resize refits it
    if let Some((before, after)) = divider_move {
        let pane = |size| Rect::from_center_size(rect.center(), size);
        app.ui.uv_view.follow_divider(atlas, pane(before), pane(after));
    }

    // Only this pass knows the pane and the atlas an old saved view was measured against
    if let Some(old) = app.ui.take_legacy_uv() {
        app.ui.uv_view = SavedUvView::migrate(old.zoom, old.pan, old.rotation, atlas, rect);
    }
    uv_view::frame_on_request(&mut app.ui.uv_view, app.session.doc.project.texture_sets.get(ts), rect, pixels_per_point);
    let scheme = uv_view::uv_zoom_scheme(atlas, rect, pixels_per_point);
    let placed = app.ui.uv_view.into_view(rect, atlas);
    let mut view = placed;

    // The chords keep their drag between passes in the viewport tool's held state; they are taken out while the canvas
    // borrows the app for its tool
    let mut chords = std::mem::take(&mut app.viewport_tool.uv_chords);
    chords.speeds(app.ui.prefs.orbit_scale(), app.ui.prefs.drag_zoom_scale());
    chords.bindings(&app.bindings);

    // The old 2D view zoomed with the plain wheel and let the texture leave the pane
    let mut navigation = NavigationOptions::default();
    navigation.wheel = WheelScheme::Zoom;
    navigation.overscroll = true;
    // On macOS the middle drag zooms and never pans: the viewport tool takes it
    if app.bindings.platform().is_mac() {
        navigation.middle_press = MiddlePress::Tool;
    }

    let (width, height) = (f64::from(atlas.0.max(1)), f64::from(atlas.1.max(1)));
    let mut tool_view = None;
    let mut v_held = false;
    let mut context = None;
    let shown = with_env(
        ui,
        |overrides| {
            overrides.values.set(scheme);
        },
        |ui| {
            Canvas::new(tr("2D view")).document(ViewTarget::new(Size::new(width, height))).navigation(navigation).view(Bind::bound(&mut view)).show_at(
                ui,
                rect,
                |ui, body| {
                    let Some(space) = canvas_space(&body.env) else { return };

                    // The rendered atlas goes into the canvas's picture slot, under everything below
                    let frame = Frame {
                        view_id: VIEW_2D,
                        // `PendingSync::add` sizes the frame from the space
                        size: [0, 0],
                        kind: uv_view::uv_frame_kind(&space.view, ts, atlas),
                        camera: app.session.camera,
                        shade: shade_2d(app),
                        visible: app.session.doc.project.texture_sets.iter().map(|set| set.visible).collect(),
                        overlay: Vec::new(),
                    };
                    sync.add(app, &space, frame);

                    // The hovered texel inside the atlas warms its material first
                    #[cfg(not(target_arch = "wasm32"))]
                    if let Some(pointer) = craft::ui::runtime::pointer::hover_point_in(ui.ctx(), body.rect) {
                        let at = space.view.to_doc(pointer);
                        if (0.0..=width).contains(&at.x) && (0.0..=height).contains(&at.y) {
                            sync.hover_uv = Some(layout.uv_at(at));
                        }
                    }

                    // PLAN: the fill box is drawn by `ViewportTool::paint` from its held `Gesture::FillBox` (viewport-w7); the pane has no box of its own to show.
                    show_marks(app, ui, body.rect, (width, height));
                    if tool_acts(app) && app.session.tool.tool == Tool::Path {
                        crate::viewport::path_overlay::show(app, ui, &crate::viewport::path_overlay::PathView::view_2d(space, layout.clone()));
                    }
                    crate::viewport::brush_cursor::clone_marker(app, ui, ToolTarget::Uv, &space);
                    crate::viewport::brush_adjust::preview(app, ui, &space);
                    if BakePaintTool::active(app)
                        && let Some(map) = BakePaintMap::of(tr("Painted bake map"), app)
                    {
                        let _ = map.show_at(ui, body.rect);
                    }

                    // After the marks, so their parts take a press first and the tool paints over them
                    if let Some(pass) = tool_pass(&body.env) {
                        app.uv_canvas = Some(pass.id);
                        let host = ToolHost::new().stand_in(StandInKey::Alt, &mut chords);
                        let hosted = host.run(ui, &pass, &mut ViewportTool::new(app, ToolTarget::Uv));
                        // The clone source hold with the Clone tool picks the clone source, so its right click is not the popup's
                        v_held = clone_source_held(app, &|chord: &craft::keymap::Chord, also| hosted.held_chord(chord, also));
                        tool_view = hosted.view;
                        context = hosted.context;
                    }
                },
            )
        },
    );
    app.viewport_tool.uv_chords = chords;
    if let Some(moved) = tool_view {
        view = moved;
    }

    // A double click on the background puts the view back to fit zoom 1, upright, unless the path tool is editing. The
    // response carries the click only in the pass that received it, so a second pass of the frame does not reset again.
    let response = &shown.output.response;
    if response.double_clicked() && !(tool_acts(app) && app.session.tool.tool == Tool::Path) {
        view = uv_view::reset_view(&view, atlas, pixels_per_point);
    }

    crate::properties_popup::open_on_right_click(app, context, rect, v_held);
    if let Some(drop) = crate::shelf_drop::view_target(app, ui, ui.layer_id(), rect, crate::shelf_drop::AssetZone::View2d) {
        crate::shelf_drop::drop(app, drop, crate::shelf_drop::AssetZone::View2d);
    }

    crate::viewport::furniture::show(app, ui, NavView::Uv, Some(&mut view));

    // A request F set during this pass (after `frame_on_request` took the last one) stays for the next pass
    app.ui.uv_view.keep(&placed, &view, atlas);
}

/// The tile marks over a UV tile set (one grid line per tile, the axes, the painted tiles' outlines and their
/// numbers), or the atlas's outline for a set without tiles, over the canvas in `rect`.
fn show_marks(app: &TextureCraftApp, ui: &mut Ui, rect: egui::Rect, (width, height): (f64, f64)) {
    let Some(set) = app.session.doc.project.texture_sets.get(app.session.ts()) else { return };
    match set.tile_grid() {
        Some(grid) => {
            let (block_width, block_height) = (width / f64::from(grid.cols.max(1)), height / f64::from(grid.rows.max(1)));
            let _ = CanvasGrid::new(tr("UV tile grid")).spacing(DocVec::new(block_width, block_height)).subdivisions(1).origin(Point::ZERO).show_at(ui, rect);
            let _ = UvTileMarks::new(tr("UV tiles"), set, grid, app.ui.uv_tile_info).show_at(ui, rect);
        }
        None => {
            let atlas = DocRect::new(0.0, 0.0, width, height);
            let _ = CanvasGrid::new(tr("Texture outline")).spacing(DocVec::new(width, height)).bounds(atlas).show_at(ui, rect);
        }
    }
}
