//! Changing the brush from the views: Ctrl (Cmd on macOS) + drag resizes it instead of painting or orbiting
//! (the framework's [`BrushResize`](craft::ui::canvas_controls::brush::BrushResize) with
//! [`ResizeChords::CommandDrag`]), and Shift + wheel or Ctrl + wheel sizes it instead of zooming.
//!
//! The resize works in the canvas's document units: texels of the atlas in the 2D view, screen points in the 3D view
//! (its canvas has the identity view). The brush size maps to a diameter there through one scale per press, which
//! depends only on the view and the press, so each pass recomputes it and nothing is kept beside the gesture.

use craft::behavior::Wheel;
use craft::ui::canvas::{CanvasSpace, ToolContext, ToolPointer};
use craft::ui::canvas_controls::CanvasControlWords;
use craft::ui::canvas_controls::brush::{BrushDimensions, BrushLevel, BrushResizeOptions, ResizeAxes, ResizeChords, TipFalloff};
use craft::ui::contract::Show as _;
use egui::{Pos2, Rect, Ui};
use texturecraft_engine::brush_ranges::{MAX_BRUSH_SIZE, MIN_BRUSH_SIZE};
use texturecraft_engine::geom::glam::Vec3;

use super::brush_cursor::{brush_tip, surface_at};
use super::paint_tool::{Gesture, ViewTarget, brush_tool, tool_acts};
use crate::TextureCraftApp;
use crate::viewport::project;

/// The highest hardness a resize sets: the stroke's falloff needs a soft edge, as the engine's own limit keeps
/// (`BrushSettings::sanitized`).
const MAX_HARDNESS: f64 = 0.999;

/// The brush size the 3D view's scale is measured with: small enough that its projection is flat at the press.
const PROBE_SIZE: f32 = 0.01;

/// Brush size change per point of wheel travel, as a fraction of the size.
const WHEEL_BRUSH_SIZE_PER_POINT: f32 = 0.002;

/// A Ctrl + drag that resizes the brush, which the view's tool holds from the press to the release: where the press
/// was and which pair of values the drag moves.
// PLAN: vp.A1 names `Gesture::Resize` without fields; viewport-w7 holds this value in it (`Resize(BrushAdjust)`), and
// `brush_cursor::paint` reads the press from there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct BrushAdjust {
    /// The view whose press started the resize: only its canvas shows the resize's preview.
    pub(crate) target: ViewTarget,
    /// The press on screen: the resize's anchor.
    pub(crate) at: Pos2,
    /// The model's position and normal under the press (3D view), found once at the press: the outline stays on it and
    /// the diameter scale is measured at its depth, so no sample picks the model again. The camera holds still during
    /// a resize.
    pub(crate) surface: Option<(Vec3, Vec3)>,
    /// The values the drag moves: size and hardness, or flow and angle.
    pub(crate) axes: ResizeAxes,
}

/// Starts a resize of `axes` (from `ResizeChords::CommandDrag.axes`, which the tool asks at the press) in the
/// `target` view of `space` at `pointer`, from the brush's values: its on-screen diameter at the press and the
/// hardness, or the flow and the angle. `None` when the brush tool cannot act, a stroke is still being painted, or the
/// view cannot map the press; the press is then left to the tool's other gestures.
// PLAN: vp.A4 lists `begin(app, space, pointer, axes) -> bool`; the scale differs between the views, so it takes the
// target, and it returns the gesture the tool holds instead of `true`.
pub(crate) fn begin(app: &mut TextureCraftApp, target: ViewTarget, space: &CanvasSpace, pointer: &ToolPointer, axes: ResizeAxes) -> Option<BrushAdjust> {
    if !tool_acts(app) || !brush_tool(app.session.tool.tool) || app.session.stroke_active() {
        return None;
    }
    let surface = match target {
        ViewTarget::Scene => surface_at(app, space.view.rect, pointer.pos).map(|(position, normal, _)| (position, normal)),
        ViewTarget::Uv => None,
    };
    let scale = scale(app, target, space, surface)?;
    let brush = &app.session.tool.brush;
    let (level, kind) = match axes {
        ResizeAxes::DiameterLevel => (f64::from(brush.hardness), BrushLevel::Hardness),
        _ => (f64::from(brush.flow), BrushLevel::Flow),
    };
    let start = BrushDimensions::new(f64::from(brush.size) * scale, level).with_angle(f64::from(brush.angle));
    let options = BrushResizeOptions::new(f64::from(MAX_BRUSH_SIZE) * scale).chords(ResizeChords::CommandDrag).level(kind);
    app.viewport_tool.resize.begin(&space.view, pointer.pos, axes, start, &options)?;
    Some(BrushAdjust { target, at: pointer.pos, axes, surface })
}

/// The pointer moved to `pointer` during the resize `adjust`: the brush takes the values the framework's travel
/// gives (right is bigger, down is harder or more flow, vertical travel turns the angle; Shift counts a tenth of the
/// travel). A sample that changes no value changes nothing.
pub(crate) fn track(app: &mut TextureCraftApp, target: ViewTarget, adjust: BrushAdjust, space: &CanvasSpace, pointer: &ToolPointer) {
    let Some(scale) = scale(app, target, space, adjust.surface) else { return };
    if let Some(step) = app.viewport_tool.resize.track(&space.view, pointer.pos, pointer.mods) {
        apply(app, adjust.axes, scale, step.dimensions);
    }
}

/// The release at `pointer`: [`track`]'s values. A click without a drag changes nothing (`ResizeStep::changed`).
pub(crate) fn finish(app: &mut TextureCraftApp, target: ViewTarget, adjust: BrushAdjust, space: &CanvasSpace, pointer: &ToolPointer) {
    let scale = scale(app, target, space, adjust.surface);
    let step = app.viewport_tool.resize.finish(&space.view, pointer.pos, pointer.mods);
    if let (Some(scale), Some(step)) = (scale, step)
        && step.changed
    {
        apply(app, adjust.axes, scale, step.dimensions);
    }
}

/// Escape, a lost pointer or a disabled view: the brush gets back the values the resize started from.
pub(crate) fn cancel(app: &mut TextureCraftApp, target: ViewTarget, adjust: BrushAdjust, space: &CanvasSpace) {
    let scale = scale(app, target, space, adjust.surface);
    let step = app.viewport_tool.resize.cancel();
    if let (Some(scale), Some(step)) = (scale, step) {
        apply(app, adjust.axes, scale, step.dimensions);
    }
}

/// The resize's values beside the pointer: the diameter in the view's units and the hardness, or the flow and the
/// angle. Shown whatever Show Transformation Values says (`ToolContext::hud`); nothing while no resize runs.
// PLAN: vp.A4 lists `readout(cx)`; the rows come from the resize the app holds, so it also takes the app.
pub(crate) fn readout(app: &TextureCraftApp, cx: &mut ToolContext<'_>) {
    let rows = app.viewport_tool.resize.readout_rows(&cx.units(), &cx.words::<CanvasControlWords>());
    if !rows.is_empty() {
        cx.hud(rows);
    }
}

/// The 2D view's preview of a resize it holds: the tip's falloff at the current diameter and hardness, centred on the
/// press, where the brush outline stays while the pointer is hidden. The 3D view draws the outline on the model instead
/// (`brush_cursor::paint`).
pub(crate) fn preview(app: &TextureCraftApp, ui: &mut Ui, space: &CanvasSpace) {
    let Some(Gesture::Resize(adjust)) = &app.viewport_tool.gesture else { return };
    if adjust.target != ViewTarget::Uv {
        return;
    }
    let Some(dimensions) = app.viewport_tool.resize.dimensions() else { return };
    let falloff = TipFalloff::from_hardness(dimensions.diameter / 2.0, f64::from(app.session.tool.brush.hardness));
    if let Some(preview) = app.viewport_tool.resize.preview(&falloff) {
        let _ = preview.show_at(ui, space.view.rect);
    }
}

/// Sizes the brush by the wheel instead of zooming while a brush tool can act: Ctrl + wheel in both views (up is
/// smaller; it arrives as the wheel's zoom share in points, never as scroll), and Shift + wheel (up is bigger; with
/// Shift held the system may turn the travel horizontal, so both axes count). Returns whether it took the share; a
/// pinch (a zoom without wheel travel) and a plain wheel are left to the view's zoom.
pub(crate) fn wheel(app: &mut TextureCraftApp, wheel: &Wheel) -> bool {
    if !tool_acts(app) || !brush_tool(app.session.tool.tool) {
        return false;
    }
    // PLAN: assumed `Wheel::zoom_points: Vec2`, the zoom share in points (viewport-w1's framework fixup, decision 56).
    let ctrl = -wheel.zoom_points.y;
    let points = if ctrl != 0.0 {
        ctrl
    } else if wheel.mods.shift {
        wheel.scroll.x + wheel.scroll.y
    } else {
        return false;
    };
    if !points.is_finite() || points == 0.0 {
        return false;
    }
    let brush = &mut app.session.tool.brush;
    brush.size = (brush.size * (1.0 + points * WHEEL_BRUSH_SIZE_PER_POINT)).clamp(MIN_BRUSH_SIZE, MAX_BRUSH_SIZE);
    true
}

/// Writes a resize's `dimensions` to the brush values `axes` moves: the size from the diameter (through `scale`, the
/// document units of diameter per unit of brush size) and the hardness, or the flow and the angle.
fn apply(app: &mut TextureCraftApp, axes: ResizeAxes, scale: f64, dimensions: BrushDimensions) {
    let brush = &mut app.session.tool.brush;
    match axes {
        ResizeAxes::DiameterLevel => {
            brush.size = ((dimensions.diameter / scale) as f32).clamp(MIN_BRUSH_SIZE, MAX_BRUSH_SIZE);
            brush.hardness = dimensions.level.clamp(0.0, MAX_HARDNESS) as f32;
        }
        _ => {
            brush.flow = dimensions.level.clamp(0.0, 1.0) as f32;
            brush.angle = ((dimensions.angle + 180.0).rem_euclid(360.0) - 180.0) as f32;
        }
    }
}

/// Document units of brush diameter per unit of brush size in the `target` view of `space` for a press on `surface`.
/// 2D: the stamp's diameter in texels (`brush_tip`, which painting's stamp radius also gives). 3D: the on-screen
/// width of the brush lying at the press's depth, measured across the screen so a slanted surface does not shrink
/// it; a press off the model measures at the model's centre. `None` for a degenerate measure.
fn scale(app: &TextureCraftApp, target: ViewTarget, space: &CanvasSpace, surface: Option<(Vec3, Vec3)>) -> Option<f64> {
    let size = app.session.tool.brush.size;
    let per_size = match target {
        ViewTarget::Uv => brush_tip(app, 1.0).diameter / f64::from(size),
        ViewTarget::Scene => {
            let rect: Rect = space.view.rect;
            let (lo, hi) = app.viewport_mesh_bounds.get(&app.session.mesh);
            let depth = surface.map_or((lo + hi) * 0.5, |(position, _)| position);
            let forward = app.session.camera.forward();
            let right = forward.cross(Vec3::Y).try_normalize().unwrap_or(Vec3::X);
            let radius = PROBE_SIZE * (hi - lo).length();
            let (left, right) = (project(app, rect, depth - right * radius)?, project(app, rect, depth + right * radius)?);
            let (left, right) = (space.view.to_doc(left), space.view.to_doc(right));
            left.distance(right) / f64::from(PROBE_SIZE)
        }
    };
    (per_size.is_finite() && per_size > 0.0).then_some(per_size)
}
