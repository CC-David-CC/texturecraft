//! The viewport dock tab: the paint bar over the 3D and 2D views in the chosen layout, the split between them, the
//! notice of compiling shaders, and the one GPU scene update both views draw from.

use craft::ui::canvas::{ActiveMark, Canvas, PanePress, SplitAt, SplitLayout, SplitViews, canvas_space};
use craft::ui::contract::{Bind, Show as _, ShowContainer as _};
use craft::ui::display::Text;
use craft::ui::layout::{RowAlign, arrange};
use craft::ui::layout_components::Row;
use craft::ui::runtime::env::in_room;
use craft::ui::runtime::frame;
use craft::ui::style::TypeRole;
use eframe::egui_wgpu::Callback;
use egui::{Rect, Ui, Vec2};
use texturecraft_engine::core::{BakePaintTarget, CageType};

use super::closed_viewport_callback::ClosedViewportCallback;
use super::furniture::{self, Slot, SlotAlign, SlotEdge, ViewFurniture};
use super::sync::PendingSync;
use super::{paint_tool, view_2d, view_3d};
use crate::TextureCraftApp;
use crate::i18n::tr;
use crate::nav_view::NavView;
use crate::state::{Mode, ViewLayout};

/// The 3D view's frame id: its frame on the GPU and in `viewport.screenshot`.
pub const VIEW_3D: u64 = 1;

/// The 2D view's frame id, as [`VIEW_3D`].
pub const VIEW_2D: u64 = 2;

/// The accessible name of the area that holds the views, in every layout: where the divider between them lies.
pub(super) const VIEWS_NAME: &str = "3D and 2D views";

/// The viewport dock tab: the paint bar, then the 3D and 2D views in the chosen layout with the mode's overlays.
/// `chrome_hidden` is the shell's chrome-hidden state, under which the paint bar goes with the rest of the chrome.
pub(crate) fn central(app: &mut TextureCraftApp, ui: &mut Ui, chrome_hidden: bool) {
    let mode = app.ui.mode;
    let bake_painting = mode == Mode::Baking
        && app.ui.bake_paint_brush.on
        && !app.session.doc.bake_meshes.high.is_empty()
        && app.session.doc.project.texture_sets.get(app.session.ts()).is_some_and(|texture_set| {
            let settings = &texture_set.bake;
            match app.ui.bake_paint_brush.target {
                BakePaintTarget::Skew => settings.skew_applies(),
                BakePaintTarget::Cage => !settings.high_poly.use_low_as_high && settings.cage.kind == CageType::DistanceBased,
            }
        });
    app.ui.bake_paint_brush.on = bake_painting;
    app.ui.bake_visualization.follow_bake_painting(bake_painting);

    app.shader_compile = crate::shader_compile_notice::current(app);
    if let Some(notice) = app.shader_compile {
        app.ui.shader_compile_hint_shown |= notice.hint;
        frame::request_repaint_after(ui.ctx(), crate::shader_compile_notice::COMPILE_PROGRESS_INTERVAL.as_secs_f64());
    }

    if !chrome_hidden {
        crate::toolbar::paint_bar(app, ui);
    }

    app.bake_spans_views = false;
    // No project open: empty views with only their header
    if !app.session.project_open {
        if app.render.is_active() {
            crate::render_mode::stop(app);
        }

        // The closed project's last frames must not stay readable (`viewport.screenshot`)
        if let Some(render_state) = app.render_state.as_ref()
            && let Some(gpu) = render_state.renderer.write().callback_resources.get_mut::<crate::gpu::GpuState>()
        {
            gpu.renderer.drop_view(VIEW_3D);
            gpu.renderer.drop_view(VIEW_2D);
        }
        let layout = app.ui.layout;
        // PLAN: assumed `TextureCraftApp.decal_drop: Option<DecalDrop>` (decision 42, viewport-w9 #6): a drop waiting for a 3D pane that is not shown goes
        if layout == ViewLayout::Only2D {
            app.decal_drop = None;
        }
        // The empty views split in the middle and have no divider to move
        show_views(app, ui, layout, false, |app, ui, view, _, _| {
            // The empty 3D pane is still where the view is, for `ui.inspect` and the readers of the view's place
            if view == NavView::Scene {
                app.viewport_rect = ui.max_rect();
            }
            let _ = Canvas::new(tr(view_name(view))).show(ui, |ui, body| {
                // A cache sample the GPU deferred still finishes with no scene to draw: the status bar's readout drops to empty
                if view == NavView::Scene
                    && app.gpu.is_some()
                    && let Some(space) = canvas_space(&body.env)
                {
                    space.paint_picture(ui.ctx(), vec![Callback::new_paint_callback(space.view.rect, ClosedViewportCallback).into()]);
                }
                furniture::show(app, ui, view, None);
            });
        });
        return;
    }

    paint_tool::finish_unavailable_tool_gestures(app);
    crate::id_color_pick::IdColorPick::end_when_stale(app);
    crate::generator_point_pick::GeneratorPointPick::end_when_stale(app);
    let mut sync = PendingSync::new(ui.ctx(), app);
    let full = ui.available_rect_before_wrap();

    // Baking keeps the chosen layout (skew painting needs the 2D view beside the 3D one); Rendering shows the 3D view only
    let layout = if mode == Mode::Rendering { ViewLayout::Only3D } else { app.ui.layout };
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(gpu) = app.gpu.as_mut() {
        gpu.view_layout = layout;
    }
    // PLAN: assumed `TextureCraftApp.decal_drop: Option<DecalDrop>` (decision 42, viewport-w9 #6)
    if layout == ViewLayout::Only2D {
        app.decal_drop = None;
    }
    // Baking's bar stays in the 3D view of a split while that view can hold it, and spans both views otherwise
    app.bake_spans_views =
        mode == Mode::Baking && layout == ViewLayout::Split && full.width() * app.ui.split_ratio < crate::bake_mode::bake_bar::BAKE_PROGRESS_WIDTH;
    show_views(app, ui, layout, true, |app, ui, view, pane, divider_move| {
        match view {
            NavView::Scene => view_3d::show(app, ui, &mut sync),
            NavView::Uv => view_2d::show(app, ui, &mut sync, divider_move),
        }
        if app.gpu.is_none() {
            no_gpu_notice(ui, pane);
        }
    });

    sync.finish(app);
    if app.bake_spans_views {
        in_room(ui, full, |ui| furniture::show_bake_lines(app, ui));
    }
    // In Baking the notice is a member of the bake pane's furniture, above the bake bar (`furniture::bake_pane`)
    if mode != Mode::Baking
        && let Some(notice) = crate::shader_compile_notice::placed(app)
    {
        in_room(ui, full, |ui| {
            let slots = ViewFurniture::new(vec![Slot::new(SlotEdge::Bottom, SlotAlign::Centre, 0)]).spaced(ui);
            arrange(ui, &slots, &mut [notice]);
        });
    }
    crate::properties_popup::show(app, ui);
    crate::layer_pick_list::show(app, ui);

    if mode != Mode::Rendering && app.render.is_active() {
        crate::render_mode::stop(app);
    }

    // Keep drawing until the 3D view finishes accumulating anti-aliasing samples
    let accumulating = layout != ViewLayout::Only2D
        && app.render_state.as_ref().is_some_and(|render_state| {
            render_state.renderer.read().callback_resources.get::<crate::gpu::GpuState>().is_some_and(|gpu| gpu.renderer.accumulating(VIEW_3D))
        });
    if app.session.stroke_active() || accumulating {
        frame::request_repaint(ui.ctx());
    }
}

/// The views `layout` shows, in pane order: pane 0 lies at the start edge, and Swap 3D/2D puts the 2D view there.
fn pane_views(layout: ViewLayout, swapped: bool) -> &'static [NavView] {
    match layout {
        ViewLayout::Only3D => &[NavView::Scene],
        ViewLayout::Only2D => &[NavView::Uv],
        ViewLayout::Split if swapped => &[NavView::Uv, NavView::Scene],
        ViewLayout::Split => &[NavView::Scene, NavView::Uv],
    }
}

/// The split arrangement of `layout`: the two views side by side, or one view over the whole area.
fn arrangement(layout: ViewLayout) -> (SplitLayout, usize) {
    match layout {
        ViewLayout::Split => (SplitLayout::TwoUpVertical, 2),
        ViewLayout::Only3D | ViewLayout::Only2D => (SplitLayout::Tile, 1),
    }
}

/// The start pane's share of the width when the 3D view takes `share`, and the 3D view's share when the start pane
/// takes `share`: the 3D view is the start pane unless the views are swapped.
fn start_share(share: f32, swapped: bool) -> f32 {
    if swapped { 1.0 - share } else { share }
}

/// The accessible name of a view's canvas.
fn view_name(view: NavView) -> &'static str {
    match view {
        NavView::Scene => "3D view",
        NavView::Uv => "2D view",
    }
}

/// Shows the views of `layout` on one `SplitViews`, `body` filling each pane with its view. The divider sits where
/// `split_ratio`, the 3D view's share, puts it; a drag writes the share back. A press in either view also reaches
/// the view. The views are equals: no pane is marked active. With `movable` off the divider lies in the middle and a
/// drag changes nothing. `body` gets the pane's rect in this pass and, in a pass whose divider drag resizes the pane,
/// the pane's size before and after the drag.
fn show_views(
    app: &mut TextureCraftApp,
    ui: &mut Ui,
    layout: ViewLayout,
    movable: bool,
    mut body: impl FnMut(&mut TextureCraftApp, &mut Ui, NavView, Rect, Option<(Vec2, Vec2)>),
) {
    let swapped = app.ui.swap_views;
    let order = pane_views(layout, swapped);
    let (arrangement, count) = arrangement(layout);
    let share = if movable { app.ui.split_ratio } else { 0.5 };
    // Only the layout's own line: a divider drag writes the lines the layout has, and a given value with more (a row
    // line the side by side views lack) would differ from the drag's proposal and end the drag as an outside change.
    let given = SplitAt::lines(vec![start_share(share, swapped)], Vec::new());
    let mut at = given.clone();
    let bind = if movable { Bind::bound(&mut at) } else { Bind::given(given.clone()) };

    let _ = SplitViews::new(tr(VIEWS_NAME), arrangement, bind).count(count).active_mark(ActiveMark::None).pane_press(PanePress::Interact).show_panes(
        ui,
        |ui, cx, pane| {
            if let Some(&view) = order.get(pane.index) {
                let settled = given.rects(arrangement, count, cx.rect).get(pane.index).copied().unwrap_or(pane.rect).size();
                let divider_move = (settled != pane.rect.size()).then_some((settled, pane.rect.size()));
                body(app, ui, view, pane.rect, divider_move);
            }
        },
    );

    // A press on the divider that does not move it proposes the line where it lies, which leaves the share as it is
    if movable
        && at.columns != given.columns
        && let Some(&line) = at.columns.first()
    {
        app.ui.split_ratio = start_share(line, swapped);
    }
}

/// Without a GPU renderer a view has no picture: it says so in its place, as plain text at the pane's centre.
fn no_gpu_notice(ui: &mut Ui, pane: Rect) {
    in_room(ui, pane, |ui| {
        Row::new().fill().align(RowAlign::Center).show(ui, |ui, _| {
            let _ = Text::new(tr("No GPU renderer available")).role(TypeRole::Body).show(ui);
        });
    });
}
