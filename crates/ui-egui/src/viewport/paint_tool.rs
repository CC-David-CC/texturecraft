//! The one tool of both viewport panes: it paints, fills, takes the waiting picks and the held keys, navigates the
//! 3D view and hands the path tool and the bake brush their own tools. A press goes, in this order, to a waiting pick,
//! the clone source hold, the layer pick hold, the stencil hold (each a rebindable hold chord), the symmetry plane pick
//! and handles, the brush resize chord, a navigation chord, the path tool or bake brush, polygon fill, and last a stroke.

use std::cell::RefCell;

use craft::behavior::kurbo::{Point, Rect as DocRect};
use craft::behavior::{CancelReason, CanvasView, Cursor, CursorIcon, PointerButton, Wheel};
use craft::keymap::{Chord, Mods};
use craft::ui::canvas::{CanvasSpace, CanvasTool, ToolAction, ToolClaims, ToolContext, ToolKey, ToolPath, ToolPointer};
use craft::ui::canvas_controls::brush::{BrushResize, ResizeAxes};
use craft::ui::canvas_controls::{Marquee, MarqueeLook};
use craft::ui::primitives::Draw;
use craft::ui::runtime::access::Politeness;
use craft::ui::runtime::env::Label;
use egui::{Pos2, Rect};
use serde_json::json;
use texturecraft_engine::Tool;
use texturecraft_engine::core::Channel;
use texturecraft_engine::geom::glam::Vec2;

use super::brush_adjust::BrushAdjust;
use super::navigate::NavMove;
use super::path_overlay::{PathTool, PathToolDrag, PathView};
use super::stencil::StencilDrag;
use crate::TextureCraftApp;
use crate::bake_mode::{BakePaintTool, BakeStroke};
use crate::i18n::tr;
use crate::id_color_pick::IdColorPick;
use crate::keymap::{Bindings, Hold, Mouse};
use crate::paint_release::AfterPaintCommit;
use crate::state::Mode;
use crate::surface_paint_point::SurfacePaintPoint;
// PLAN: tools-w9 re-exports `SymmetryHandles` from `symmetry` and makes `plane_pick` a `pub(crate) mod` (pt.T19, pt.T20); the module is private at the base.
use crate::symmetry::{SymmetryHandles, plane_pick};
use crate::uv_paint_point::UvPaintPoint;
use crate::uv_view::UvLayout;

/// Reads whether a hold chord is down in this pass, as the tool host saw it (`ToolContext::held_chord`): the chord and
/// the modifiers beside it a stroke may add.
pub(crate) type Held<'a> = &'a dyn Fn(&Chord, Mods) -> bool;

/// Steps of the Ctrl+Shift straight line, in degrees.
const LINE_SNAP_DEGREES: f64 = 15.0;

/// Which pane the tool runs in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ViewTarget {
    /// The 3D view: a canvas without a view, whose points are the pane's screen points.
    Scene,
    /// The 2D view: a canvas whose document is the active texture set's atlas, in texels.
    Uv,
}

/// What the viewport tool keeps between passes: the gesture its press began, the brush resize, the symmetry
/// handles' drag and the drags of the tools it delegates to.
#[derive(Default)]
pub(crate) struct ViewportToolState {
    /// The held press of one gesture; `None` between gestures.
    pub(crate) gesture: Option<Gesture>,
    /// The Ctrl+drag brush resize.
    pub(crate) resize: BrushResize,
    /// The 3D symmetry manipulator's drag.
    pub(crate) symmetry: SymmetryHandles,
    /// The bake brush's stroke.
    pub(crate) bake: BakeStroke,
    /// The path tool's point drag.
    pub(crate) path: PathToolDrag,
    /// The 2D view's Alt chords and their drag, which the canvas runs in place of this tool while Alt is held.
    pub(crate) uv_chords: crate::uv_view::UvViewChords,
    /// The pointer at the previous sample of the gesture: a navigation drag moves by the travel since it.
    last: Option<Pos2>,
    /// The click a press of a pick binding (texture set, focus) makes if it is released where it began, with its press.
    pick_click: Option<(PickClick, Pos2)>,
    /// The layer label last announced while the layer pick hold was down.
    announced: Option<String>,
    /// The move and last pointer of an Alt navigation press the 3D view's Alt stand-in holds ([`AltNavigation`])
    ///
    /// [`AltNavigation`]: super::navigate::AltNavigation
    pub(crate) alt_navigation: Option<(NavMove, Pos2)>,
    /// The texture coordinates under the 3D view's brush outline this pass ([`brush_cursor::hover_uv`]), which the
    /// pane takes for the GPU material warmup after its tool ran.
    ///
    /// [`brush_cursor::hover_uv`]: super::brush_cursor::hover_uv
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) hover_uv: Option<Vec2>,
}

/// Whether a press of `button` with `mods` held is the 2D view's middle drag zoom: on macOS the middle button zooms
/// under the zoom binding (`navigate::chord`), and the 2D canvas leaves it to the tool there.
fn uv_middle_zooms(bindings: &crate::keymap::Bindings, button: PointerButton, mods: Mods) -> bool {
    button == PointerButton::Middle && bindings.platform().is_mac() && super::navigate::chord(bindings, button, mods) == Some(NavMove::Zoom)
}

/// A click a mouse binding makes on the model: the pick runs when the press is released where it began.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PickClick {
    /// Select the texture set under the pointer.
    TextureSet,
    /// Focus the camera on the point under the pointer.
    Focus,
}

/// The gesture a press began.
pub(crate) enum Gesture {
    /// A pick binding's press, which only clicks.
    Click,
    /// A camera move (3D).
    Navigate(NavMove),
    /// A paint stroke; in the 2D view `end` is where it is now, the next Shift-click line's start once it is released.
    Stroke {
        /// The stroke's last point in the 2D view; `None` in the 3D view, whose anchor is kept as the stroke goes.
        end: Option<UvPaintPoint>,
    },
    /// A polygon fill box from `origin`; `opposite` is the pointer once it has moved past the click distance.
    FillBox {
        /// Where the press was, on screen.
        origin: Pos2,
        /// The box's other corner, on screen; `None` while the press is still a click.
        opposite: Option<Pos2>,
    },
    /// The stencil moves with its hold down.
    StencilMove(StencilDrag),
    /// A Ctrl+drag changes the brush.
    Resize(BrushAdjust),
    /// A symmetry handle is dragged (3D).
    Symmetry,
    /// The path tool or the bake brush runs the gesture.
    Delegated,
}

/// The tool of one viewport pane over the app, built each pass.
pub(crate) struct ViewportTool<'a> {
    /// The app; the shared-borrow calls (`paint`, `cursor`, `claims`) borrow it mutably to build the delegated tool.
    app: RefCell<&'a mut TextureCraftApp>,
    target: ViewTarget,
}

impl<'a> ViewportTool<'a> {
    /// The tool of the `target` pane.
    pub(crate) fn new(app: &'a mut TextureCraftApp, target: ViewTarget) -> Self {
        ViewportTool { app: RefCell::new(app), target }
    }
}

/// Whether the active tool can act on the selection now: a greyed tool ignores clicks, keys and drags in the views.
pub(crate) fn tool_acts(app: &TextureCraftApp) -> bool {
    app.ui.mode == Mode::Painting && app.session.tool_usable(app.session.tool.tool)
}

/// Tools that paint with the brush and show its cursor.
pub(crate) fn brush_tool(tool: Tool) -> bool {
    matches!(tool, Tool::Paint | Tool::Eraser | Tool::Projection | Tool::Smudge | Tool::Clone | Tool::Path)
}

/// The axes a press of `button` with `mods` resizes the brush along under the size and flow bindings, or `None` when
/// the press is not one. Shift beside a size binding still sizes, with fine steps, unless the Shift chord is another
/// gesture's.
pub(crate) fn resize_axes(bindings: &Bindings, button: PointerButton, mods: Mods) -> Option<ResizeAxes> {
    let held = mods.to_egui(bindings.platform());
    match button {
        PointerButton::Secondary => {
            let fine = mods.shift
                && bindings.mouse(Mouse::Size, egui::Modifiers { shift: false, ..held })
                && !bindings.mouse(Mouse::Environment, held)
                && !bindings.mouse(Mouse::TextureSet, held)
                && !bindings.mouse(Mouse::Zoom, held);
            (bindings.mouse(Mouse::Size, held) || fine).then_some(ResizeAxes::DiameterLevel)
        }
        PointerButton::Primary => bindings.mouse(Mouse::Flow, held).then_some(ResizeAxes::LevelAngle),
        _ => None,
    }
}

/// The axes a press of `button` with `mods` resizes the brush along ([`resize_axes`]), or `None` when the press does
/// not: only a brush tool that can act takes the chord, and not during a stroke. The straight line's chord is not a
/// resize. The projection gizmo's handles yield to the same press.
pub(crate) fn brush_resize(app: &TextureCraftApp, button: PointerButton, mods: Mods) -> Option<ResizeAxes> {
    let acts = tool_acts(app) && brush_tool(app.session.tool.tool) && !app.session.stroke_active();
    acts.then(|| resize_axes(&app.bindings, button, mods)).flatten()
}

/// The click a press of `button` with `mods` makes on the model under the pick bindings, if it is one.
fn pick_click(bindings: &Bindings, button: PointerButton, mods: Mods) -> Option<PickClick> {
    let held = mods.to_egui(bindings.platform());
    match button {
        PointerButton::Secondary if bindings.mouse(Mouse::TextureSet, held) => Some(PickClick::TextureSet),
        PointerButton::Middle if bindings.mouse(Mouse::Focus, held) => Some(PickClick::Focus),
        _ => None,
    }
}

/// Whether the straight line, and its angle snap, are asked for by a press or a pointer with `mods`.
fn line_keys(bindings: &Bindings, mods: Mods) -> (bool, bool) {
    let held = mods.to_egui(bindings.platform());
    let snap = bindings.mouse(Mouse::SnapLine, held);
    (snap || bindings.mouse(Mouse::Line, held), snap)
}

/// Whether the 2D view says that the equipped Projection tool paints in the 3D view only (the quick mask is painted
/// like with a brush).
pub(crate) fn projection_hint_shown(app: &TextureCraftApp) -> bool {
    tool_acts(app) && app.session.tool.tool == Tool::Projection && !app.session.quick_mask.editing
}

/// Ends an open stroke and an open fill box once the selection disables the tool, also when no pane runs the tool's
/// release. A stroke whose commit is still running is left to its commit; a 2D stroke's end becomes the next line start.
pub(crate) fn finish_unavailable_tool_gestures(app: &mut TextureCraftApp) {
    if tool_acts(app) {
        return;
    }

    let end = match &app.viewport_tool.gesture {
        Some(Gesture::Stroke { end }) => *end,
        _ => None,
    };
    if matches!(app.viewport_tool.gesture, Some(Gesture::Stroke { .. } | Gesture::FillBox { .. })) {
        app.viewport_tool.gesture = None;
    }
    if !app.paint_release.pending() && app.session.stroke_active() {
        match app.session.end_stroke() {
            Ok(()) => {
                if let Some(end) = end {
                    app.last_paint_uv = Some(end);
                }
            }
            Err(error) => app.toast(error.to_string(), true),
        }
    }
    app.session.end_polygon_fill_box();
}

/// The Shift-click line from the end of the last stroke to `pointer` (snapped with Ctrl), in the document points of
/// `space`, while the tool would paint it; the pane body shows it as a `StraightLinePreview`.
// PLAN: the pane bodies show it: view_3d (viewport-w6) and view_2d (viewport-w10) call `shift_line` with their canvas's space and pointer.
pub(crate) fn shift_line(app: &TextureCraftApp, target: ViewTarget, space: &CanvasSpace, pointer: Pos2, mods: Mods) -> Option<(Point, Point)> {
    let tool = app.session.tool.tool;
    let (line, snap) = line_keys(&app.bindings, mods);
    if !(line && tool_acts(app) && brush_tool(tool) && tool != Tool::Path && app.viewport_tool.gesture.is_none() && !waiting_pick(app)) {
        return None;
    }

    let view = &space.view;
    let from = match target {
        ViewTarget::Scene => {
            let anchor = line_anchor_screen(app, view.rect)?;
            view.rect.min + egui::vec2(anchor.x, anchor.y)
        }
        ViewTarget::Uv if projection_hint_shown(app) => return None,
        ViewTarget::Uv => uv_to_screen(view, &atlas(app), app.last_paint_uv?.uv_for(&app.session)?),
    };
    let to = if snap { snapped_end(from, pointer) } else { pointer };
    Some((view.to_doc(from), view.to_doc(to)))
}

/// The polygon fill box's texture-aligned bounds in the 2D view: the box between the screen corners `origin` and
/// `opposite`, taken in the document's axes, so a turned view shows it turned.
pub(crate) fn uv_fill_box_corners(view: &CanvasView, [origin, opposite]: [Pos2; 2]) -> [Point; 4] {
    let (a, b) = (view.to_doc(origin), view.to_doc(opposite));
    let low = Point::new(a.x.min(b.x), a.y.min(b.y));
    let high = Point::new(a.x.max(b.x), a.y.max(b.y));
    [low, Point::new(high.x, low.y), high, Point::new(low.x, high.y)]
}

/// Where a straight line from `from` to `to` ends turned to the nearest multiple of 15 degrees, its length kept.
fn snapped_end(from: Pos2, to: Pos2) -> Pos2 {
    let along = to - from;
    let length = along.length();
    if length <= 0.0 || !length.is_finite() {
        return to;
    }

    // Screen y runs down: the angle is measured with y up, as the steps are
    let degrees = f64::from((-along.y).atan2(along.x).to_degrees());
    let snapped = craft::behavior::geometry::crop::snap_angle(degrees, LINE_SNAP_DEGREES).to_radians() as f32;
    from + egui::vec2(snapped.cos(), -snapped.sin()) * length
}

/// The canvas rect the tool's screen points are in.
fn view_rect(cx: &ToolContext<'_>) -> Rect {
    cx.space().map_or(cx.rect, |space| space.view.rect)
}

/// `at` in the 3D view's viewport pixels, from its top-left corner.
fn local(rect: Rect, at: Pos2) -> Vec2 {
    Vec2::new(at.x - rect.left(), at.y - rect.top())
}

/// The active texture set's layout: the 2D view's document and how its tiles pack into the texture.
fn atlas(app: &TextureCraftApp) -> UvLayout {
    UvLayout::of(app.session.doc.project.texture_sets.get(app.session.ts()))
}

/// The packed texture coordinate under the screen point `at` of the 2D view.
fn to_uv(view: &CanvasView, layout: &UvLayout, at: Pos2) -> Vec2 {
    layout.uv_at(view.to_doc(at))
}

/// Where the packed texture coordinate `uv` is on screen in the 2D view.
fn uv_to_screen(view: &CanvasView, layout: &UvLayout, uv: Vec2) -> Pos2 {
    view.to_screen(layout.point_of(uv))
}

/// Remembers the model point under viewport pixel `screen` as the start of the next Shift-click line.
fn remember_line_anchor(app: &mut TextureCraftApp, screen: Vec2) {
    if let Some(hit) = app.session.pick(screen, app.session.viewport) {
        app.last_paint_point = Some(SurfacePaintPoint::new(&app.session, hit.pos));
    }
}

/// Where the remembered line start is in the 3D view now (viewport pixels), also when the model hides it.
fn line_anchor_screen(app: &TextureCraftApp, rect: Rect) -> Option<Vec2> {
    let pos = app.last_paint_point?.position_for(&app.session)?;
    let screen = super::project(app, rect, pos)?;
    Some(local(rect, screen))
}

/// Whether a pick waits for the next click: a colour pick, an ID colour pick or the focus pick.
fn waiting_pick(app: &TextureCraftApp) -> bool {
    app.screen_pick.armed().is_some() || app.picking_id_color.is_some() || app.picking_focus_distance
}

/// Whether the hold `hold` is down this pass: any chord bound to it is held, with Shift allowed beside the holds a stroke
/// or the stencil's snap uses.
pub(crate) fn hold_down(app: &TextureCraftApp, hold: Hold, held: Held<'_>) -> bool {
    let also = if matches!(hold, Hold::Stencil | Hold::IgnoreStencil | Hold::Resume) { Mods::SHIFT } else { Mods::NONE };
    app.bindings.hold_chords(hold).iter().any(|chord| held(chord, also))
}

/// The clone source hold down with the Clone tool in painting mode; `held` says which chords are down this pass.
pub(crate) fn clone_source_held(app: &TextureCraftApp, held: Held<'_>) -> bool {
    tool_acts(app) && app.session.tool.tool == Tool::Clone && hold_down(app, Hold::CloneSource, held)
}

/// The layer pick hold down in painting mode; `held` says which chords are down this pass.
pub(crate) fn layer_pick_held(app: &TextureCraftApp, held: Held<'_>) -> bool {
    app.ui.mode == Mode::Painting && hold_down(app, Hold::PickLayer, held)
}

/// The stencil hold down with a brush tool that acts through a stencil, with a stencil set; `held` says which chords
/// are down this pass.
fn stencil_held(app: &TextureCraftApp, held: Held<'_>) -> bool {
    tool_acts(app) && super::stencil::stencil_applies(app) && app.session.tool.stencil.is_some() && hold_down(app, Hold::Stencil, held)
}

/// Whether one of the tool's holds (stencil, clone source, layer pick) is down and acts now. A pane body that opens the
/// properties popup on a right click passes the chords the tool host reports for the pass, so the click that belongs
/// to a hold does not open it.
pub(crate) fn gesture_key_held(app: &TextureCraftApp, held: Held<'_>) -> bool {
    stencil_held(app, held) || clone_source_held(app, held) || layer_pick_held(app, held)
}

/// Whether the tool's press order takes a primary press with `mods` before the projection gizmo's handles may: a
/// waiting pick, a hold that is down, or the brush resize chord. `held` says which chords are down this pass.
pub(crate) fn takes_before_gizmo(app: &TextureCraftApp, held: Held<'_>, mods: Mods) -> bool {
    waiting_pick(app) || gesture_key_held(app, held) || brush_resize(app, PointerButton::Primary, mods).is_some()
}

/// The tool a pane hands its gestures to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Delegate {
    /// The path tool, in either view.
    Path,
    /// The bake brush, in the 2D view in Baking mode.
    Bake,
}

/// Which tool takes the pane's gestures instead of this one, if one does.
fn delegate(app: &TextureCraftApp, target: ViewTarget) -> Option<Delegate> {
    if target == ViewTarget::Uv && app.ui.mode == Mode::Baking && app.ui.bake_paint_brush.on {
        return Some(Delegate::Bake);
    }
    (tool_acts(app) && app.session.tool.tool == Tool::Path).then_some(Delegate::Path)
}

/// Runs `run` on the delegated tool, built over `app` for this call; `None` when no tool takes the pane's gestures.
/// `space` is the pane's canvas space; a call without one (`claims`) builds the 3D path view over no rect, which the
/// path tool's claims do not read.
fn with_delegate<R>(app: &mut TextureCraftApp, target: ViewTarget, space: Option<&CanvasSpace>, run: impl FnOnce(&mut dyn CanvasTool) -> R) -> Option<R> {
    match delegate(app, target)? {
        Delegate::Path => {
            let view = match (target, space) {
                (ViewTarget::Uv, Some(space)) => PathView::view_2d(*space, atlas(app)),
                (ViewTarget::Scene, _) | (ViewTarget::Uv, None) => PathView::view_3d(space.map_or(Rect::NOTHING, |space| space.view.rect)),
            };
            let mut drag = std::mem::take(&mut app.viewport_tool.path);
            let result = run(&mut PathTool::new(app, &view, &mut drag));
            app.viewport_tool.path = drag;
            Some(result)
        }
        Delegate::Bake => {
            let mut stroke = std::mem::take(&mut app.viewport_tool.bake);
            let result = run(&mut BakePaintTool::new(app, &mut stroke));
            app.viewport_tool.bake = stroke;
            Some(result)
        }
    }
}

/// Answers a waiting colour pick with the base colour on the model under viewport pixel `pixel`; a click off the
/// model ends the pick.
fn eyedrop(app: &mut TextureCraftApp, pixel: Vec2) {
    // The press is the pick's: a popup open over the view keeps open through it
    app.pick_press_held = true;
    let picked = app.session.color_at(pixel, app.session.viewport).ok().and_then(|values| values.get(&Channel::BaseColor).copied());
    match picked {
        Some(linear) => {
            app.screen_pick.answer_armed(craft::theme::Srgba::from_linear_rgb(linear));
        }
        None => app.screen_pick.cancel(),
    }
}

/// A waiting pick takes the click at `at` before anything paints; `None` when none waits.
fn pick(app: &mut TextureCraftApp, target: ViewTarget, view: Option<&CanvasView>, rect: Rect, at: Pos2) -> Option<ToolAction> {
    let viewport = app.session.viewport;
    if app.screen_pick.armed().is_some() {
        // The 2D view keeps the pick waiting: a click there neither picks nor paints
        if target == ViewTarget::Scene {
            eyedrop(app, local(rect, at));
        }
        return Some(ToolAction::Done);
    }

    if app.picking_id_color.is_some() {
        let point = match target {
            ViewTarget::Scene => {
                let pixel = local(rect, at);
                json!({"x": pixel.x, "y": pixel.y, "viewport": [viewport.x, viewport.y]})
            }
            ViewTarget::Uv => {
                let uv = to_uv(view?, &atlas(app), at);
                json!({"uv": [uv.x, uv.y]})
            }
        };
        IdColorPick::pick_at(app, point);
        return Some(ToolAction::Done);
    }

    if target != ViewTarget::Scene {
        return None;
    }

    let pixel = local(rect, at);
    if app.picking_focus_distance {
        app.run("viewport.focusAt", json!({"x": pixel.x, "y": pixel.y, "viewport": [viewport.x, viewport.y]}));
        app.picking_focus_distance = false;
        return Some(ToolAction::Done);
    }

    if let Some(point_pick) = app.generator_point_pick {
        let params = json!({"effect": point_pick.effect, "point": point_pick.point, "x": pixel.x, "y": pixel.y, "viewport": [viewport.x, viewport.y]});

        // A click off the mesh keeps it armed for the next
        if app.run("effect.generator.pickPoint", params).is_some() {
            app.generator_point_pick = None;
        }
        return Some(ToolAction::Done);
    }

    None
}

/// What the holds add to a stroke's start.
#[derive(Clone, Copy)]
struct StrokeHolds {
    /// The resume hold: the stroke goes on from where the last one ended, as the straight line does.
    resume: bool,
    /// The ignore stencil hold: the stroke paints without the stencil mask.
    ignore_stencil: bool,
}

/// Starts a stroke at the pointer, or a straight line from the last stroke's end under the line binding (turned to
/// 15-degree steps by the snap binding), or from there with the resume hold.
fn begin_stroke(app: &mut TextureCraftApp, target: ViewTarget, view: Option<&CanvasView>, rect: Rect, pointer: &ToolPointer, holds: StrokeHolds) -> ToolAction {
    let pressure = pointer.sample.pressure;
    let (line, snap) = line_keys(&app.bindings, pointer.mods);
    let continued = line || holds.resume;
    match target {
        ViewTarget::Scene => {
            let viewport = app.session.viewport;
            let line_from = if continued { line_anchor_screen(app, rect) } else { None };
            let end = match line_from {
                Some(from) if snap => snapped_end(rect.min + egui::vec2(from.x, from.y), pointer.pos),
                _ => pointer.pos,
            };
            let start = line_from.unwrap_or(local(rect, end));
            if let Err(error) = app.session.begin_brush_stroke(start, viewport, pressure, holds.ignore_stencil) {
                app.toast(error.to_string(), true);
                return ToolAction::Done;
            }

            crate::inactive_set_hint::hint_on_stroke_start(app, start);
            if line_from.is_some() {
                app.session.continue_stroke(local(rect, end), pressure);
            }
            remember_line_anchor(app, local(rect, end));
            app.viewport_tool.gesture = Some(Gesture::Stroke { end: None });
        }
        ViewTarget::Uv => {
            let Some(view) = view else { return ToolAction::Ignored };
            let atlas = atlas(app);
            let line_start = app.last_paint_uv.filter(|_| continued).and_then(|point| point.uv_for(&app.session));
            let end = match line_start {
                Some(start) if snap => snapped_end(uv_to_screen(view, &atlas, start), pointer.pos),
                _ => pointer.pos,
            };
            let uv = to_uv(view, &atlas, end);
            if let Err(error) = app.session.begin_stroke_uv(line_start.unwrap_or(uv), pressure) {
                app.toast(error.to_string(), true);
                return ToolAction::Done;
            }

            if line_start.is_some() {
                app.session.continue_stroke_uv(uv, pressure);
            }
            app.viewport_tool.gesture = Some(Gesture::Stroke { end: Some(UvPaintPoint::new(&app.session, uv)) });
        }
    }
    ToolAction::Claimed
}

/// Runs the click of a pick binding at viewport pixel `at` of the 3D view.
fn click_on_model(app: &mut TextureCraftApp, click: PickClick, at: Vec2) {
    let viewport = app.session.viewport;
    match click {
        PickClick::TextureSet => {
            if let Some(hit) = app.session.pick(at, viewport)
                && let Some(set) = app.session.texture_set_of_material(hit.material)
            {
                app.run("textureSet.select", json!({"ts": set}));
            }
        }
        PickClick::Focus => {
            app.run("viewport.focusAt", json!({"x": at.x, "y": at.y, "viewport": [viewport.x, viewport.y]}));
        }
    }
}

/// Fills the polygon fill box from screen `origin` to `opposite`, live while it is dragged.
fn drag_fill_box(
    app: &mut TextureCraftApp,
    target: ViewTarget,
    view: Option<&CanvasView>,
    rect: Rect,
    [origin, opposite]: [Pos2; 2],
) -> texturecraft_engine::Result<usize> {
    match (target, view) {
        (ViewTarget::Scene, _) => {
            let viewport = app.session.viewport;
            app.session.drag_polygon_fill_box(local(rect, origin), local(rect, opposite), viewport)
        }
        (ViewTarget::Uv, Some(view)) => {
            let atlas = atlas(app);
            app.session.drag_polygon_fill_box_uv(to_uv(view, &atlas, origin), to_uv(view, &atlas, opposite))
        }
        (ViewTarget::Uv, None) => Ok(0),
    }
}

/// Fills the one target under screen `at`.
fn fill_at(app: &mut TextureCraftApp, target: ViewTarget, view: Option<&CanvasView>, rect: Rect, at: Pos2) -> texturecraft_engine::Result<usize> {
    match (target, view) {
        (ViewTarget::Scene, _) => {
            let viewport = app.session.viewport;
            app.session.polygon_fill(local(rect, at), viewport)
        }
        // A click picks the triangle shown under it, in the full tile grid, and fills it in its packed texels
        (ViewTarget::Uv, Some(view)) => {
            let uv = atlas(app).grid_uv(view.to_doc(at));
            app.session.polygon_fill_view_uv(uv)
        }
        (ViewTarget::Uv, None) => Ok(0),
    }
}

/// While R is held over the 3D view and no list is open, names the layer under the pointer beside it, announced as it
/// changes.
fn layer_label(app: &mut TextureCraftApp, cx: &mut ToolContext<'_>, rect: Rect) {
    let held = layer_pick_held(app, &|chord: &Chord, also: Mods| cx.held_chord(chord, also));
    let label = (held && app.layer_pick_list.is_none())
        .then_some(cx.pointer)
        .flatten()
        .and_then(|pointer| crate::layer_pick_list::hover_label(app, local(rect, pointer.pos)));
    if let Some(text) = &label {
        cx.hud(vec![(Label::default(), text.clone())]);
    }
    if label != app.viewport_tool.announced {
        if let Some(text) = &label {
            // PLAN: assumed `ToolContext::announce(&self, text: String, politeness: Politeness)` (decision 53, viewport-w1).
            cx.announce(text.clone(), Politeness::Polite);
        }
        app.viewport_tool.announced = label;
    }
}

impl CanvasTool for ViewportTool<'_> {
    fn each_pass(&mut self, cx: &mut ToolContext<'_>) {
        let (target, rect, space) = (self.target, view_rect(cx), cx.space());
        let app: &mut TextureCraftApp = self.app.get_mut();
        finish_unavailable_tool_gestures(app);
        if matches!(app.viewport_tool.gesture, Some(Gesture::Resize(_))) {
            super::brush_adjust::readout(app, cx);
        }
        with_delegate(app, target, space.as_ref(), |tool| tool.each_pass(cx));
        if target == ViewTarget::Scene {
            layer_label(app, cx, rect);
            #[cfg(not(target_arch = "wasm32"))]
            {
                app.viewport_tool.hover_uv = super::brush_cursor::hover_uv(app, cx);
            }
        }
    }

    fn press(&mut self, pointer: &ToolPointer, cx: &mut ToolContext<'_>) -> ToolAction {
        let (target, rect, space) = (self.target, view_rect(cx), cx.space());
        let view = space.as_ref().map(|space| &space.view);
        let app: &mut TextureCraftApp = self.app.get_mut();
        app.viewport_tool.last = Some(pointer.pos);
        let primary = pointer.button == PointerButton::Primary;
        let plain = primary && !pointer.mods.alt;
        let (clone_held, layer_held, stencil_down, resume, ignore_stencil) = {
            let held = |chord: &Chord, also: Mods| cx.held_chord(chord, also);
            (
                clone_source_held(app, &held),
                layer_pick_held(app, &held),
                stencil_held(app, &held),
                hold_down(app, Hold::Resume, &held),
                hold_down(app, Hold::IgnoreStencil, &held),
            )
        };
        app.viewport_tool.pick_click = None;

        // The layer pick hold selects the layer under the pointer, or lists them when there are several: before any armed pick, which
        // stays armed for the click after
        if target == ViewTarget::Scene && plain && layer_held {
            if app.layer_pick_list.is_none() {
                crate::layer_pick_list::click(app, pointer.pos, local(rect, pointer.pos));
            }
            return ToolAction::Done;
        }

        if plain && let Some(action) = pick(app, target, view, rect, pointer.pos) {
            return action;
        }

        // The clone source hold with the Clone tool sets where it reads
        if plain && clone_held {
            match (target, view) {
                (ViewTarget::Scene, _) => {
                    let (at, viewport) = (local(rect, pointer.pos), app.session.viewport);
                    app.run("tool.cloneSource", json!({"x": at.x, "y": at.y, "viewport": [viewport.x, viewport.y]}));
                }
                (ViewTarget::Uv, Some(view)) => {
                    let uv = to_uv(view, &atlas(app), pointer.pos);
                    app.run("tool.cloneSource", json!({"uv": [uv.x, uv.y]}));
                }
                (ViewTarget::Uv, None) => {}
            }
            return ToolAction::Done;
        }

        // The stencil hold moves the stencil with any button
        if target == ViewTarget::Scene
            && stencil_down
            && let Some(stencil) = super::stencil::begin(app, pointer)
        {
            app.viewport_tool.gesture = Some(Gesture::StencilMove(stencil));
            return ToolAction::Claimed;
        }

        // A waiting symmetry plane pick, then the symmetry handles
        if primary && plane_pick::armed(app) && (target == ViewTarget::Uv || plane_pick::press(app, pointer.pos, pointer.mods)) {
            return ToolAction::Done;
        }

        // The size and flow drags change the brush before a symmetry handle or any camera chord takes the press (the
        // size chord's secondary button also names an orbit); the straight line's chord is left to the line
        if let Some(axes) = brush_resize(app, pointer.button, pointer.mods)
            && let Some(space) = space.as_ref()
            && let Some(adjust) = super::brush_adjust::begin(app, target, space, pointer, axes)
        {
            app.viewport_tool.gesture = Some(Gesture::Resize(adjust));
            return ToolAction::Claimed;
        }

        if target == ViewTarget::Scene && plain && !app.session.stroke_active() && app.viewport_tool.symmetry.hovered(app, rect, pointer.pos) {
            let mut handles = std::mem::take(&mut app.viewport_tool.symmetry);
            let grabbed = handles.press(app, rect, pointer.pos);
            app.viewport_tool.symmetry = handles;
            if grabbed {
                app.viewport_tool.gesture = Some(Gesture::Symmetry);
                return ToolAction::Claimed;
            }
        }

        // On macOS the 2D view leaves the middle button to the tool, whose middle drag zooms the view
        if target == ViewTarget::Uv && uv_middle_zooms(&app.bindings, pointer.button, pointer.mods) {
            app.viewport_tool.gesture = Some(Gesture::Navigate(NavMove::Zoom));
            return ToolAction::Claimed;
        }

        if target == ViewTarget::Scene {
            app.viewport_tool.pick_click = pick_click(&app.bindings, pointer.button, pointer.mods).map(|click| (click, pointer.pos));
            if let Some(navigation) = super::navigate::chord(&app.bindings, pointer.button, pointer.mods) {
                app.viewport_tool.gesture = Some(Gesture::Navigate(navigation));
                return ToolAction::Claimed;
            }
            if app.viewport_tool.pick_click.is_some() {
                app.viewport_tool.gesture = Some(Gesture::Click);
                return ToolAction::Claimed;
            }
        }

        if let Some(action) = with_delegate(app, target, space.as_ref(), |tool| tool.press(pointer, cx)) {
            if action == ToolAction::Claimed {
                app.viewport_tool.gesture = Some(Gesture::Delegated);
            }
            return action;
        }

        // The Projection tool paints only in the 3D view
        if !primary || !tool_acts(app) || app.properties_popup.open || (target == ViewTarget::Uv && projection_hint_shown(app)) {
            return ToolAction::Ignored;
        }

        if app.session.tool.tool == Tool::PolygonFill {
            app.viewport_tool.gesture = Some(Gesture::FillBox { origin: pointer.pos, opposite: None });
            return ToolAction::Claimed;
        }

        begin_stroke(app, target, view, rect, pointer, StrokeHolds { resume, ignore_stencil })
    }

    fn drag(&mut self, pointer: &ToolPointer, cx: &mut ToolContext<'_>) {
        let (target, rect, space) = (self.target, view_rect(cx), cx.space());
        let view = space.as_ref().map(|space| &space.view);
        let app: &mut TextureCraftApp = self.app.get_mut();
        let last = app.viewport_tool.last.replace(pointer.pos).unwrap_or(pointer.pos);
        let Some(mut gesture) = app.viewport_tool.gesture.take() else { return };

        let pressure = pointer.sample.pressure;
        match &mut gesture {
            // The 2D view's one camera gesture of its own is the macOS middle drag zoom
            Gesture::Navigate(_) if target == ViewTarget::Uv => {
                if let Some(space) = space.as_ref() {
                    cx.set_view(crate::uv_view::drag_zoomed(space, pointer.pos - last, f64::from(app.ui.prefs.drag_zoom_scale())));
                }
            }
            Gesture::Navigate(navigation) => super::navigate::drag(app, navigation, pointer.pos - last, rect),
            Gesture::Stroke { end } => {
                if app.session.stroke_active() {
                    match (target, view) {
                        (ViewTarget::Scene, _) => {
                            let at = local(rect, pointer.pos);
                            app.session.continue_stroke(at, pressure);
                            remember_line_anchor(app, at);
                        }
                        (ViewTarget::Uv, Some(view)) => {
                            let uv = to_uv(view, &atlas(app), pointer.pos);
                            app.session.continue_stroke_uv(uv, pressure);
                            *end = Some(UvPaintPoint::new(&app.session, uv));
                        }
                        (ViewTarget::Uv, None) => {}
                    }
                }
            }
            Gesture::FillBox { origin, opposite } => {
                *opposite = Some(pointer.pos);
                if let Err(error) = drag_fill_box(app, target, view, rect, [*origin, pointer.pos]) {
                    app.toast(error.to_string(), true);
                }
            }
            Gesture::StencilMove(stencil) => {
                if let Some(space) = space.as_ref() {
                    super::stencil::drag(app, stencil, pointer, space);
                }
            }
            Gesture::Resize(adjust) => {
                if let Some(space) = space.as_ref() {
                    super::brush_adjust::track(app, target, *adjust, space, pointer);
                }
            }
            Gesture::Symmetry => {
                let mut handles = std::mem::take(&mut app.viewport_tool.symmetry);
                handles.drag(app, rect, pointer.pos);
                app.viewport_tool.symmetry = handles;
            }
            Gesture::Click => {}
            Gesture::Delegated => {
                with_delegate(app, target, space.as_ref(), |tool| tool.drag(pointer, cx));
            }
        }
        app.viewport_tool.gesture = Some(gesture);
    }

    fn release(&mut self, pointer: &ToolPointer, cx: &mut ToolContext<'_>) {
        let (target, rect, space) = (self.target, view_rect(cx), cx.space());
        let view = space.as_ref().map(|space| &space.view);
        let app: &mut TextureCraftApp = self.app.get_mut();
        app.viewport_tool.last = None;
        // A press of a pick binding released where it began is a click on the model
        if let Some((click, start)) = app.viewport_tool.pick_click.take()
            && (pointer.pos - start).length() <= cx.slop
        {
            click_on_model(app, click, local(rect, start));
        }
        let Some(gesture) = app.viewport_tool.gesture.take() else { return };

        match gesture {
            Gesture::Navigate(_) | Gesture::Click => {}
            Gesture::Stroke { end } => {
                // The 2D stroke's end starts the next Shift-click line once the stroke is recorded
                let after = end.map_or(AfterPaintCommit::None, AfterPaintCommit::UvAnchor);
                if app.session.stroke_active()
                    && let Err(error) = app.release_paint_with(cx.waker(), after)
                {
                    app.toast(error.to_string(), true);
                }
            }
            Gesture::FillBox { origin, opposite } => {
                let filled = match opposite {
                    // The drag ends on release even when its last move failed
                    Some(_) => {
                        let shown = drag_fill_box(app, target, view, rect, [origin, pointer.pos]);
                        let filled = app.session.end_polygon_fill_box();
                        shown.map(|_| filled)
                    }
                    None => fill_at(app, target, view, rect, pointer.pos),
                };
                if let Err(error) = filled {
                    app.toast(error.to_string(), true);
                }
            }
            Gesture::StencilMove(stencil) => {
                if let Some(space) = space.as_ref() {
                    super::stencil::end(app, stencil, pointer, space);
                }
            }
            Gesture::Resize(adjust) => match space.as_ref() {
                Some(space) => super::brush_adjust::finish(app, target, adjust, space, pointer),
                None => {
                    app.viewport_tool.resize.cancel();
                }
            },
            Gesture::Symmetry => {
                let mut handles = std::mem::take(&mut app.viewport_tool.symmetry);
                handles.release(app);
                app.viewport_tool.symmetry = handles;
            }
            Gesture::Delegated => {
                with_delegate(app, target, space.as_ref(), |tool| tool.release(pointer, cx));
            }
        }
    }

    fn hover(&mut self, pointer: &ToolPointer, cx: &mut ToolContext<'_>) {
        let (target, rect, space) = (self.target, view_rect(cx), cx.space());
        let app: &mut TextureCraftApp = self.app.get_mut();
        if target == ViewTarget::Scene {
            // PLAN: assumed `SymmetryHandles::hover(&mut self, app: &TextureCraftApp, rect: Rect, at: Pos2)` (pt.T19 as amended by decision 66, tools-w9).
            let mut handles = std::mem::take(&mut app.viewport_tool.symmetry);
            handles.hover(app, rect, pointer.pos);
            app.viewport_tool.symmetry = handles;
        }
        with_delegate(app, target, space.as_ref(), |tool| tool.hover(pointer, cx));
    }

    fn cancel(&mut self, reason: CancelReason, cx: &mut ToolContext<'_>) {
        let (target, space) = (self.target, cx.space());
        let app: &mut TextureCraftApp = self.app.get_mut();
        app.viewport_tool.last = None;
        app.viewport_tool.pick_click = None;
        let Some(gesture) = app.viewport_tool.gesture.take() else { return };

        match gesture {
            Gesture::Navigate(_) | Gesture::Click => {}
            // A cancelled stroke never becomes a line start. Escape takes the stroke back, and a second finger landing
            // is not a stroke, so both drop it unrecorded; blur keeps what it painted.
            Gesture::Stroke { .. } => {
                if app.session.stroke_active() {
                    if matches!(reason, CancelReason::Escape | CancelReason::Dismissed) {
                        app.session.cancel_stroke();
                    } else if let Err(error) = app.session.end_stroke() {
                        app.toast(error.to_string(), true);
                    }
                }
            }
            // A box cut short keeps what it filled as one step
            Gesture::FillBox { .. } => {
                app.session.end_polygon_fill_box();
            }
            // The stencil keeps what the drag applied
            Gesture::StencilMove(_) => {}
            Gesture::Resize(adjust) => match space.as_ref() {
                Some(space) => super::brush_adjust::cancel(app, target, adjust, space),
                None => {
                    app.viewport_tool.resize.cancel();
                }
            },
            Gesture::Symmetry => {
                let mut handles = std::mem::take(&mut app.viewport_tool.symmetry);
                handles.cancel(app);
                app.viewport_tool.symmetry = handles;
            }
            Gesture::Delegated => {
                with_delegate(app, target, space.as_ref(), |tool| tool.cancel(reason, cx));
            }
        }
    }

    fn claims(&self) -> ToolClaims {
        let Ok(mut app) = self.app.try_borrow_mut() else { return ToolClaims::NONE };
        let claims = with_delegate(&mut app, self.target, None, |tool| tool.claims()).unwrap_or(ToolClaims::NONE);
        // The 2D view has a view of its own: Shift or Ctrl + wheel sizes the brush there too, as production's did
        // (L-154d); a plain wheel still zooms the view
        if self.target == ViewTarget::Uv && tool_acts(&app) && brush_tool(app.session.tool.tool) { claims.modified_wheel() } else { claims }
    }

    fn key(&mut self, key: &ToolKey, cx: &mut ToolContext<'_>) -> bool {
        let (target, space) = (self.target, cx.space());
        let app: &mut TextureCraftApp = self.app.get_mut();
        with_delegate(app, target, space.as_ref(), |tool| tool.key(key, cx)).unwrap_or(false)
    }

    fn paint(&self, draw: &Draw<'_>, cx: &ToolContext<'_>) {
        let Ok(mut app) = self.app.try_borrow_mut() else { return };
        let app: &mut TextureCraftApp = &mut app;
        let (target, rect, space) = (self.target, view_rect(cx), cx.space());

        if let Some(Gesture::FillBox { origin, opposite: Some(opposite) }) = app.viewport_tool.gesture
            && let Some(space) = space.as_ref()
        {
            let label = tr("Polygon fill box").to_owned();
            let marquee = match target {
                ViewTarget::Scene => Marquee::rect(label, DocRect::from_points(space.view.to_doc(origin), space.view.to_doc(opposite))),
                ViewTarget::Uv => Marquee::polygon(label, uv_fill_box_corners(&space.view, [origin, opposite])),
            };
            cx.paint_marquee(&marquee.look(MarqueeLook::Band));
        }

        if target == ViewTarget::Scene {
            if app.picking_symmetry_plane {
                plane_pick::paint_hint(draw, rect);
            }
            crate::symmetry::view_overlay::overlay(app, draw, rect, &app.viewport_tool.symmetry);
            // PLAN: viewport-w8's `brush_cursor::outline_shown` is the one rule for the outline and the pointer; it takes
            // the gesture and symmetry-handle terms this file's `brush_outline_shown` held.
            super::brush_cursor::paint(app, draw, cx);
        }

        with_delegate(app, target, space.as_ref(), |tool| tool.paint(draw, cx));
    }

    fn cursor(&self, cx: &ToolContext<'_>) -> Cursor {
        let Ok(mut app) = self.app.try_borrow_mut() else { return Cursor::System(CursorIcon::Default) };
        let app: &mut TextureCraftApp = &mut app;
        let (target, space) = (self.target, cx.space());

        // The one eyedropper, for a colour pick and an ID colour pick alike
        if app.screen_pick.armed().is_some() || app.picking_id_color.is_some() {
            return craft::color_ui::ui::eyedropper_cursor().into();
        }

        if target == ViewTarget::Scene {
            if app.picking_focus_distance || app.generator_point_pick.is_some() {
                return Cursor::System(CursorIcon::Crosshair);
            }
            if app.picking_symmetry_plane {
                return plane_pick::cursor();
            }
            if let Some(cursor) = app.viewport_tool.symmetry.cursor() {
                return cursor;
            }
            if layer_pick_held(app, &|chord: &Chord, also: Mods| cx.held_chord(chord, also)) {
                return Cursor::System(CursorIcon::PointingHand);
            }
            if matches!(app.viewport_tool.gesture, Some(Gesture::Navigate(_))) {
                return Cursor::System(CursorIcon::Default);
            }
        }

        if let Some(cursor) = with_delegate(app, target, space.as_ref(), |tool| tool.cursor(cx)) {
            return cursor;
        }

        match space {
            Some(space) => super::brush_cursor::cursor(app, target, cx, &space.view),
            None => Cursor::System(CursorIcon::Default),
        }
    }

    fn wheel(&mut self, wheel: &Wheel, _pointer: Pos2, cx: &mut ToolContext<'_>) -> bool {
        let (target, rect) = (self.target, view_rect(cx));
        let app: &mut TextureCraftApp = self.app.get_mut();
        // The 3D canvas, which has no view of its own, hands the tool every wheel; the 2D view only a Shift or Ctrl
        // wheel, which it claims (`claims`), for the brush size
        match target {
            ViewTarget::Scene => super::brush_adjust::wheel(app, wheel) || super::navigate::wheel(app, wheel, rect),
            ViewTarget::Uv => super::brush_adjust::wheel(app, wheel),
        }
    }

    fn secondary_navigates(&self, mods: Mods) -> bool {
        let Ok(app) = self.app.try_borrow() else { return false };
        // The 3D view's right drag orbits; a right click there still opens the properties popup (L-160b)
        self.target == ViewTarget::Scene
            && super::navigate::chord(&app.bindings, PointerButton::Secondary, mods).is_some()
            && resize_axes(&app.bindings, PointerButton::Secondary, mods).is_none()
    }

    fn takes(&self, button: PointerButton, mods: Mods) -> bool {
        let Ok(app) = self.app.try_borrow() else { return false };
        // A press outside a popup the app opened only closes it, except the primary press a waiting pick takes, which
        // the popup stays open for; the held Move on model pad owns the pointer, its right button and wheel included,
        // until it is let go
        let popup_blocks = app.properties_popup.open && !(button == PointerButton::Primary && waiting_pick(&app));
        if popup_blocks || crate::move_on_model::holding(&app) {
            return false;
        }

        match self.target {
            // An Alt navigation press is the Alt stand-in's (`navigate::AltNavigation`), so the host knows it only moves
            // the view and a popup stays open over it; a Ctrl+drag that resizes the brush stays the tool's
            // (`ResizeChords::takes` is true for every primary press, so the resize is asked by its axes)
            ViewTarget::Scene
                if mods.alt && super::navigate::chord(&app.bindings, button, mods).is_some() && resize_axes(&app.bindings, button, mods).is_none() =>
            {
                false
            }
            ViewTarget::Scene => {
                button == PointerButton::Primary
                    || super::navigate::chord(&app.bindings, button, mods).is_some()
                    || resize_axes(&app.bindings, button, mods).is_some()
                    || pick_click(&app.bindings, button, mods).is_some()
            }
            ViewTarget::Uv if uv_middle_zooms(&app.bindings, button, mods) => true,
            // An Alt press is the view's own (its turn, zoom and pan stand-in)
            ViewTarget::Uv if mods.alt => false,
            ViewTarget::Uv if button == PointerButton::Primary => {
                tool_acts(&app) || delegate(&app, ViewTarget::Uv).is_some() || waiting_pick(&app) || app.picking_symmetry_plane
            }
            ViewTarget::Uv => resize_axes(&app.bindings, button, mods).is_some(),
        }
    }

    fn takes_every_move(&self) -> bool {
        // A stroke paints every sample of the pointer
        self.app.try_borrow().is_ok_and(|app| matches!(app.viewport_tool.gesture, Some(Gesture::Stroke { .. })))
    }

    fn command_form(&self) -> ToolPath {
        ToolPath::Freehand("the tool.stroke command paints a stroke from a list of points")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::ViewLayout;
    use egui::pos2;
    use texturecraft_engine::Session;

    #[test]
    fn unavailable_tools_finish_strokes_and_box_fills() {
        // Hold the language lock while drawing the harness
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        use texturecraft_engine::{StackTarget, core::LayerId, geom::primitives};

        for tool in [Tool::Paint, Tool::PolygonFill] {
            let session = Session::new_project("t", primitives::plane(2.0, 4), "test", None, 128).unwrap();
            let mut harness = egui_kittest::Harness::builder()
                .with_context_setup(crate::framework::install_headless)
                .build_eframe(|context| TextureCraftApp::new(context, session));
            let app = harness.state_mut();
            app.session.tool.tool = tool;
            let history = app.session.history_labels().len();
            if tool == Tool::Paint {
                app.session.begin_stroke_uv(Vec2::splat(0.5), 1.0).unwrap();

                assert!(app.session.stroke_active());
            } else {
                assert!(app.session.drag_polygon_fill_box_uv(Vec2::ZERO, Vec2::ONE).unwrap() > 0);
            }
            app.session.target = StackTarget::Effect(LayerId(u64::MAX));
            assert!(!tool_acts(app));
            finish_unavailable_tool_gestures(app);
            assert!(!app.session.stroke_active());
            assert_eq!(app.session.history_labels().len(), history + 1);
            assert_eq!(app.session.end_polygon_fill_box(), 0, "the interrupted box is already closed");
            finish_unavailable_tool_gestures(app);
            assert_eq!(app.session.history_labels().len(), history + 1, "cleanup records the gesture only once");
        }
    }

    /// A click in the 2D view while a colour pick waits paints nothing: the pick keeps waiting, as over the 3D view
    #[test]
    fn a_waiting_eyedropper_keeps_a_2d_view_click_from_painting() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = texturecraft_engine::sample_session(256, 64).unwrap();
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1600.0, 960.0))
            .with_context_setup(crate::framework::install_headless)
            .build_eframe(|context| TextureCraftApp::new(context, session));
        harness.state_mut().ui.layout = ViewLayout::Only2D;
        harness.state_mut().session.tool.tool = Tool::PolygonFill;
        harness.run_steps(4);

        // The 2D view fills the window's middle: there the sample's UV islands are (the shelf drop tests click the same point)
        let on_the_uvs = pos2(700.0, 420.0);
        let steps = harness.state().session.history_labels().len();
        harness.state_mut().screen_pick.arm("a colour bar");

        click(&mut harness, on_the_uvs);

        assert_eq!(harness.state().session.history_labels().len(), steps, "the click painted nothing");
        assert!(harness.state().screen_pick.armed().is_some(), "the eyedropper still waits");

        harness.state_mut().screen_pick.cancel();
        click(&mut harness, on_the_uvs);
        assert_eq!(harness.state().session.undo_label(), Some("Polygon fill"), "without a pick the same click paints");
    }

    /// Press and release the primary button at `at`
    fn click(harness: &mut egui_kittest::Harness<'_, TextureCraftApp>, at: Pos2) {
        harness.hover_at(at);
        harness.run_steps(1);
        harness.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
        harness.run_steps(1);
        harness.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
        harness.run_steps(2);
    }
}
