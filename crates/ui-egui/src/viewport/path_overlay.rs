//! The Path tool in a view: the edited path's points and curve and the selected layer's other stored paths as parts
//! of the canvas's arena ([`PathOverlay`]), the background presses that place points and the path keys
//! ([`PathTool`]), and the view hint ([`hint`]).
//!
//! A path lives in one view's coordinates: surface positions in the 3D view, texture coordinates (z = 0) in the 2D
//! view. [`PathView`] maps them to the screen and back for the view that shows the overlay.
// PLAN: `mod path_overlay;` in viewport.rs and the callers (the 3D view's body, viewport-w6; the 2D view's body,
// viewport-w10; `PathTool` delegated from `ViewportTool`, viewport-w7, which keeps the `PathToolDrag`) are theirs

use std::hash::{DefaultHasher, Hash, Hasher};

use craft::behavior::{
    CancelReason, Cursor, CursorBadge, CursorIcon, GesturePhase, HitLevel, HitPriority, HitShape, Metrics, PaintedCursor, PartKey, PointerButton, PressPhase,
    Sense,
};
use craft::keymap::Mods;
use craft::ui::canvas::{CanvasSpace, CanvasTool, ToolAction, ToolClaims, ToolContext, ToolKey, ToolPath, ToolPointer};
use craft::ui::contract::{Common, Component, Cx, MeasureCx, NoValue, Outcome, PaintUi, PartsCx, Pointer as _, Props as _, Remember as _, Role, Show as _};
use craft::ui::display::{Shade, Text};
use craft::ui::layout::Placed;
use craft::ui::primitives::{Draw, PaintShape, StrokeWidth, ToolIcon};
use craft::ui::style::{ComponentStyle, StyleColor, StyleCx};
use egui::{CornerRadius, Pos2, Rect, Response, Ui, Vec2, pos2};
use serde_json::json;
use texturecraft_engine::core::LayerId;
use texturecraft_engine::geom::glam::{Vec2 as GlamVec2, Vec3};
use texturecraft_engine::{PathState, Tool};

use crate::TextureCraftApp;
use crate::i18n::tr;
use crate::uv_view::UvLayout;

/// Control point and curve grab radius (points)
const HANDLE_GRAB: f32 = 8.0;
/// Opacity of the selected layer's other stored paths
const PATH_STORED_OPACITY: f32 = 0.55;
/// Opacity of a curve where the mesh hides it
const PATH_HIDDEN_OPACITY: f32 = 0.5;
/// A control point counts as hidden when the surface under it is this much closer (relative)
const PATH_HIDDEN_DEPTH: f32 = 0.01;
/// How much a control point marker grows under the pointer, and when selected (points)
const PATH_POINT_HOVER_GROWTH: f32 = 1.5;
const PATH_POINT_SELECTED_GROWTH: f32 = 0.5;
/// Control point marker radius (points)
const PATH_POINT_RADIUS: f32 = 3.0;
/// Opacity of a control point's outline away from the pointer
const PATH_POINT_IDLE_OUTLINE: f32 = 0.65;
/// Opacity of the insert marker on the curve
const PATH_INSERT_OPACITY: f32 = 0.45;
/// Curve sampling step on screen (points)
const PATH_SCREEN_STEP: f32 = 3.0;
/// The side of the box the tool icons are drawn in; the pen's nib is its bottom left corner
const ICON_BOX: f32 = 24.0;

/// A control point of the edited path: `POINT.at(index)`
const POINT: PartKey = PartKey::new("point");
/// A run of the edited curve's samples between two points: `SEGMENT.at(segment_index(segment, run))`
const SEGMENT: PartKey = PartKey::new("segment");
/// A run of another stored path's curve: `STORED.at(stored_index(effect, index, run))`
const STORED: PartKey = PartKey::new("stored");

/// Where a path point shows on screen, read from the app (`None` behind the camera)
type ToScreen = Box<dyn Fn(&TextureCraftApp, Vec3) -> Option<Pos2>>;

/// The path point under a screen point, read from the app (`None` off the mesh)
type ToPath = Box<dyn Fn(&TextureCraftApp, Pos2) -> Option<Vec3>>;

/// How a path's points show in one view and where a pointer places one
pub(crate) struct PathView {
    /// The view's points are texture coordinates (the 2D view)
    pub(crate) uv: bool,
    /// The canvas on screen
    pub(crate) rect: Rect,
    /// A path point on screen (`None` behind the camera)
    // PLAN: vp.A8's note gives `show: &dyn Fn(Vec3) -> Option<Pos2>`; the 3D mapping reads the session's camera, and
    // the host holds `&mut TextureCraftApp` while it shows the overlay, so each mapping takes the app it reads
    show: ToScreen,
    /// The path point under a screen point (`None` off the mesh)
    // PLAN: vp.A8's note gives `Option<(Vec3, bool)>`; no caller reads the flag, production's place is `Option<Vec3>`
    place: ToPath,
}

impl PathView {
    /// The 3D view on screen at `rect`: points project through the camera and a pointer places a point on the
    /// surface under it
    pub(crate) fn view_3d(rect: Rect) -> Self {
        PathView {
            uv: false,
            rect,
            show: Box::new(move |app: &TextureCraftApp, point: Vec3| super::project(app, rect, point)),
            place: Box::new(move |app: &TextureCraftApp, at: Pos2| app.session.pick(local(rect, at), app.session.viewport).map(|hit| hit.pos)),
        }
    }

    /// The 2D view whose canvas `space` shows the texture laid out by `layout`: a path point is a packed texture
    /// coordinate, shown in the full tile grid of the canvas's document
    pub(crate) fn view_2d(space: CanvasSpace, layout: UvLayout) -> Self {
        let view = space.view;
        let place_layout = layout.clone();
        PathView {
            uv: true,
            rect: view.rect,
            show: Box::new(move |_: &TextureCraftApp, point: Vec3| Some(view.to_screen(layout.point_of(point.truncate())))),
            place: Box::new(move |_: &TextureCraftApp, at: Pos2| Some(place_layout.uv_at(view.to_doc(at)).extend(0.0))),
        }
    }

    fn show(&self, app: &TextureCraftApp, point: Vec3) -> Option<Pos2> {
        (self.show)(app, point)
    }

    fn place(&self, app: &TextureCraftApp, at: Pos2) -> Option<Vec3> {
        (self.place)(app, at)
    }
}

/// `at` in the 3D view `rect`'s own coordinates, as the session picks
fn local(rect: Rect, at: Pos2) -> GlamVec2 {
    GlamVec2::new(at.x - rect.left(), at.y - rect.top())
}

/// Whether the Path tool takes the views' presses and keys now
fn path_tool_on(app: &TextureCraftApp) -> bool {
    app.session.tool.tool == Tool::Path && super::paint_tool::tool_acts(app)
}

/// Why a press in the view `uv` keeps the path where it is: its points live in the other view's coordinates
fn busy_elsewhere(app: &TextureCraftApp, uv: bool) -> Option<&'static str> {
    let path = &app.session.tool.path;
    let placed = !path.points.is_empty() || path.editing.is_some();
    (placed && path.uv != uv).then_some(if path.uv {
        "Finish or cancel the path first; it is in the 2D view"
    } else {
        "Finish or cancel the path first; it is in the 3D view"
    })
}

/// Whether a point drag cancelled for `reason` puts the point back where the press found it: Escape and a window
/// blur do (a blur never brings the release), as do a dismissal, a removal or a refusal. A change of the document
/// under the drag (an Undo) keeps it, since a revert would take that change back too.
fn restores(reason: CancelReason) -> bool {
    !reason.document_moved() && reason != CancelReason::Unchanged
}

/// A path's curve in a view per segment: screen position and whether the mesh leaves it visible (None off the mesh
/// or screen)
type ScreenCurve = Vec<Vec<Option<(Pos2, bool)>>>;

/// The screen curve through `points` per segment, each starting on its first point
fn screen_segments(points: &[Pos2], corners: &[bool], closed: bool) -> Vec<Vec<Pos2>> {
    let pts: Vec<GlamVec2> = points.iter().map(|p| GlamVec2::new(p.x, p.y)).collect();
    texturecraft_engine::paint::spline_segments_with_corners(&pts, corners, closed, PATH_SCREEN_STEP)
        .into_iter()
        .zip(points)
        .map(|(samples, first)| std::iter::once(*first).chain(samples.into_iter().map(|v| pos2(v.x, v.y))).collect())
        .collect()
}

/// The point of the segment `a`–`b` nearest to `p`
fn closest_on_line(a: Pos2, b: Pos2, p: Pos2) -> Pos2 {
    let ab = b - a;
    let t = if ab.length_sq() > 0.0 { ((p - a).dot(ab) / ab.length_sq()).clamp(0.0, 1.0) } else { 0.0 };
    a + ab * t
}

/// The point of the polyline `line` nearest to `at`
fn nearest_on(line: &[Pos2], at: Pos2) -> Pos2 {
    line.windows(2).map(|pair| closest_on_line(pair[0], pair[1], at)).min_by(|a, b| a.distance(at).total_cmp(&b.distance(at))).unwrap_or(at)
}

/// The unbroken runs of a segment's samples: a sample off the mesh or the screen ends one
fn runs(segment: &[Option<(Pos2, bool)>]) -> Vec<Vec<Pos2>> {
    let mut runs = vec![Vec::new()];
    for sample in segment {
        match sample {
            Some((at, _)) => {
                if let Some(run) = runs.last_mut() {
                    run.push(*at);
                }
            }
            None if runs.last().is_some_and(|run| !run.is_empty()) => runs.push(Vec::new()),
            None => {}
        }
    }
    runs.retain(|run| run.len() > 1);
    runs
}

/// The part index of run `run` of segment `segment` of the edited curve: the segment in the high bits, the run in
/// the low 16, so a segment keeps its part while the curve moves (segment 2's second run is `2 << 16 | 1`)
fn segment_index(segment: usize, run: usize) -> u64 {
    ((segment as u64) << 16) | (run as u64 & 0xFFFF)
}

/// The part index of run `run` of the stored path `index` of path sublayer `effect`: a hash of the three, so a press
/// keeps its part when other stored paths come or go. `DefaultHasher::new` has fixed keys, so the index is the same
/// in every pass.
fn stored_index(effect: LayerId, index: usize, run: usize) -> u64 {
    let mut hasher = DefaultHasher::new();
    (effect.0, index, run).hash(&mut hasher);
    hasher.finish()
}

/// The selected layer's stored paths except the edited one: (path sublayer, index, path)
fn other_paths(app: &TextureCraftApp) -> Vec<(LayerId, usize, PathState)> {
    let s = &app.session;
    let Some(layer) = s.selected_layer().and_then(|id| s.doc.project.layer(id).ok()) else { return Vec::new() };
    let effects = layer.content_effects.iter().chain(layer.mask.iter().flat_map(|m| m.effects.iter()));
    effects
        .flat_map(|e| s.stored_path_states(e.id).into_iter().enumerate().map(move |(i, path)| (e.id, i, path)))
        .filter(|(e, i, _)| s.tool.path.editing != Some((*e, *i)))
        .collect()
}

/// Is path point `p` (on screen at `at`) in front of the mesh in the 3D view `rect`?
fn path_point_visible(app: &TextureCraftApp, rect: Rect, p: Vec3, at: Pos2) -> bool {
    let eye = app.session.camera.eye();
    app.session.pick(local(rect, at), app.session.viewport).is_none_or(|hit| hit.pos.distance(eye) >= p.distance(eye) * (1.0 - PATH_HIDDEN_DEPTH))
}

/// `path`'s curve in `view`; a 3D curve lies where its paint lands. A stored path (`stored`) reads the samples the
/// session holds for it; the edited path is sampled from its points as they are now.
fn curve_on_screen(app: &TextureCraftApp, view: &PathView, path: &PathState, stored: Option<(LayerId, usize)>) -> ScreenCurve {
    if view.uv {
        let Some(points) = path.points.iter().map(|point| view.show(app, *point)).collect::<Option<Vec<_>>>() else { return Vec::new() };

        return screen_segments(&points, &path.corners, path.closed)
            .into_iter()
            .map(|segment| segment.into_iter().map(|at| Some((at, true))).collect())
            .collect();
    }

    let on_screen = |surface: &[Vec<Option<Vec3>>]| -> ScreenCurve {
        surface
            .iter()
            .map(|segment| {
                segment
                    .iter()
                    .map(|sample| sample.and_then(|point| view.show(app, point).map(|at| (at, path_point_visible(app, view.rect, point, at)))))
                    .collect()
            })
            .collect()
    };
    let session = &app.session;
    match stored {
        // PLAN: assumed `Session::stored_path_samples(&self, eid: LayerId, index: usize) -> Option<Arc<Vec<Vec<Option<Vec3>>>>>`
        // (tools-w5; decision 44 renames vp.A8's accessor)
        Some((effect, index)) => session.stored_path_samples(effect, index).map_or_else(Vec::new, |surface| on_screen(&surface)),
        None => on_screen(&session.live_path_surface(path, session.camera, session.viewport)),
    }
}

/// A stored path the view shows, ready to hit and paint
struct StoredCurve {
    effect: LayerId,
    index: usize,
    curve: ScreenCurve,
}

/// What the overlay shows this pass, taken from the app once
struct Scene {
    /// The edited path's points on screen by index (`None` behind the camera); empty when the path is in the other
    /// view
    points: Vec<Option<Pos2>>,
    /// Per point of the edited path: drawn as a corner
    corners: Vec<bool>,
    /// The selected point of the edited path
    selected: Option<usize>,
    /// A click on point 0 closes the path: it is open with three points or more
    closes: bool,
    /// The edited path's curve
    curve: ScreenCurve,
    /// The edited path takes a next point: open, with points, in this view
    open_end: bool,
    /// The selected layer's other stored paths in this view; none while the path is in the other view, so a press on
    /// them reaches the tool, which says why it keeps the path
    stored: Vec<StoredCurve>,
}

impl Scene {
    fn of(app: &TextureCraftApp, view: &PathView) -> Self {
        let path = &app.session.tool.path;
        let here = path.uv == view.uv;
        let stored = if busy_elsewhere(app, view.uv).is_some() {
            Vec::new()
        } else {
            other_paths(app)
                .into_iter()
                .filter(|(_, _, other)| other.uv == view.uv)
                .map(|(effect, index, other)| StoredCurve { effect, index, curve: curve_on_screen(app, view, &other, Some((effect, index))) })
                .collect()
        };
        if !here {
            return Scene { points: Vec::new(), corners: Vec::new(), selected: None, closes: false, curve: Vec::new(), open_end: false, stored };
        }

        Scene {
            points: path.points.iter().map(|point| view.show(app, *point)).collect(),
            corners: (0..path.points.len()).map(|index| path.is_corner(index)).collect(),
            selected: path.selected,
            closes: !path.closed && path.points.len() >= 3,
            curve: curve_on_screen(app, view, path, None),
            open_end: !path.closed && !path.points.is_empty(),
            stored,
        }
    }

    /// The edited curve's runs: (segment, run, samples)
    fn segment_runs(&self) -> Vec<(usize, usize, Vec<Pos2>)> {
        self.curve
            .iter()
            .enumerate()
            .flat_map(|(segment, samples)| runs(samples).into_iter().enumerate().map(move |(run, line)| (segment, run, line)))
            .collect()
    }

    /// The stored paths' runs: (position in `stored`, part index, samples)
    fn stored_runs(&self) -> Vec<(usize, u64, Vec<Pos2>)> {
        self.stored
            .iter()
            .enumerate()
            .flat_map(|(at, stored)| {
                stored
                    .curve
                    .iter()
                    .flat_map(|samples| runs(samples))
                    .enumerate()
                    .map(move |(run, line)| (at, stored_index(stored.effect, stored.index, run), line))
            })
            .collect()
    }
}

/// What a press on the overlay's parts asks of the path
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum PathPress {
    /// Select the point at this index
    Select(usize),
    /// Close the path: a click on its first point
    Close,
    /// Insert a point on the curve at `index`; a corner with Shift held
    Insert {
        /// Where the point goes among the points
        index: usize,
        /// The point
        point: Vec3,
        /// The point is a corner
        corner: bool,
    },
    /// Edit the stored path `index` of path sublayer `effect`
    OpenStored {
        /// The path sublayer
        effect: LayerId,
        /// The path among the sublayer's paths
        index: usize,
    },
    /// A press on the curve where no point can go: off the mesh
    // PLAN: vp.A8 lists four presses; production's curve press that misses the mesh says so (viewport.rs:1598)
    OffMesh,
}

/// One step of a drag on a point: the point to put at `index` (`None` where the pointer is off the mesh, or on a
/// cancel that keeps the point where the drag left it)
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PathDrag {
    /// The point dragged
    pub(crate) index: usize,
    /// Where it goes
    pub(crate) point: Option<Vec3>,
    /// The drag's phase: `Begin` checkpoints the curve for undo, `Cancel` puts the press position back
    pub(crate) phase: GesturePhase,
}

/// What [`PathOverlay`] reports
pub(crate) struct PathOverlayOutput {
    /// The control's response
    pub(crate) response: Response,
    /// What a press asked this pass
    pub(crate) press: Option<PathPress>,
    /// The step of a point drag this pass; with `press` in the pass a curve press inserts the point it drags
    pub(crate) drag: Option<PathDrag>,
}

impl Outcome for PathOverlayOutput {
    type Value = NoValue;

    fn response(&self) -> &Response {
        &self.response
    }
}

/// The look of the overlay: it paints through the overlay colour tokens
#[derive(Clone, Debug, PartialEq, ComponentStyle)]
#[non_exhaustive]
pub(crate) struct PathOverlayStyle {
    #[style(metrics)]
    metrics: Metrics,
}

/// A point drag under way: the point, where the press found it, and whether a step with a point has checkpointed the
/// curve for undo yet (a drag that starts off the mesh checkpoints with its first step on it)
#[derive(Clone, Copy, Debug, PartialEq)]
struct PointDrag {
    index: usize,
    start: Vec3,
    moved: bool,
}

/// The press slot: `Some` once a press on a point (or on the curve, which inserts one) became a drag; a press within
/// slop holds nothing, so a click with no drag moves nothing
#[derive(Clone, Copy, Debug, Default)]
struct PointSlot(Option<PointDrag>);

/// What the pointer lights this pass
#[derive(Clone, Copy, Debug, PartialEq)]
enum Lit {
    /// A point of the edited path
    Point(usize),
    /// The edited curve, where a click inserts its point
    Insert(Pos2),
    /// A stored path, by its place in `Scene::stored`
    Stored(usize),
}

#[derive(Default)]
struct Report {
    press: Option<PathPress>,
    drag: Option<PathDrag>,
    lit: Option<Lit>,
    dragged: Option<usize>,
}

/// The Path tool's parts on a view's canvas: the edited path's points and curve and the selected layer's other stored
/// paths, ranked point above curve above stored path, and what they paint (the curves, the point markers, the insert
/// marker and the next segment's dashed preview).
///
/// - Pointer: a click on a point selects it (on the first point of an open path with three or more, closes the
///   path); a drag on a point moves it, Escape or a window blur putting it back; a click on the curve inserts a point
///   there (a corner with Shift), a drag there inserts it and moves it; a click on a stored path opens it for editing.
/// - Keyboard: none here; [`PathTool`] takes Enter, Delete, Backspace and Escape on the canvas, and the `tool.path`
///   and `path.*` commands do what every part does.
#[derive(craft::ui::contract::Component, craft::ui::contract::Props)]
#[component(canvas_control, content_painter, unregistered)]
pub(crate) struct PathOverlay<'a> {
    #[common]
    common: Common,
    app: &'a TextureCraftApp,
    view: &'a PathView,
    /// The modifiers held: Shift places a corner, Ctrl or Cmd hides the pen
    mods: Mods,
    /// The pointer over the canvas
    pointer: Option<Pos2>,
    scene: Scene,
    report: Report,
}

impl<'a> PathOverlay<'a> {
    /// The path parts of `view` for `app`'s Path tool, with `mods` held and the pointer at `pointer`
    pub(crate) fn new(app: &'a TextureCraftApp, view: &'a PathView, mods: Mods, pointer: Option<Pos2>) -> Self {
        let scene = Scene::of(app, view);
        PathOverlay { common: Common::new(), app, view, mods, pointer, scene, report: Report::default() }.label(tr("Path").to_owned())
    }

    /// The pen over the canvas, with a plus where a click inserts a point; the system arrow while Ctrl or Cmd is held
    fn pen(&self, insert: bool) -> Cursor {
        pen_cursor(self.mods, insert)
    }
}

/// The Path tool's pointer: a pen with its nib on the pointer, and a plus where a click inserts a point; the system
/// arrow while Ctrl or Cmd is held
fn pen_cursor(mods: Mods, insert: bool) -> Cursor {
    if mods.cmd {
        return Cursor::System(CursorIcon::Default);
    }
    Cursor::Painted(PaintedCursor::tool(ToolIcon::Pen.icon(), Vec2::Y * ICON_BOX, insert.then_some(CursorBadge::Add)))
}

/// Follows the held drag through a phase on whichever part holds the press: a move reports `Update`, the release
/// `Commit` and a cancel `Cancel`, with the press position when the cancel restores
fn follow(phase: &PressPhase, held: &mut Option<PointDrag>, place: impl Fn(Pos2) -> Option<Vec3>) -> Option<PathDrag> {
    let drag = held.as_mut()?;
    match *phase {
        PressPhase::Drag { pos, .. } => {
            let point = place(pos);
            let step = if drag.moved || point.is_none() { GesturePhase::Update } else { GesturePhase::Begin };
            drag.moved |= point.is_some();
            Some(PathDrag { index: drag.index, point, phase: step })
        }
        PressPhase::Release { .. } => {
            let index = drag.index;
            *held = None;
            Some(PathDrag { index, point: None, phase: GesturePhase::Commit })
        }
        PressPhase::Cancel { reason, .. } => {
            let (index, start, moved) = (drag.index, drag.start, drag.moved);
            *held = None;
            let point = (moved && restores(CancelReason::from(reason))).then_some(start);
            Some(PathDrag { index, point, phase: GesturePhase::Cancel })
        }
        _ => None,
    }
}

impl Component for PathOverlay<'_> {
    const ROLE: Role = Role::GROUP;
    const STOPS: bool = false;
    const SHOWS_LABEL: bool = false;
    const OVERLAYS: bool = false;
    type Style = PathOverlayStyle;
    type Output = PathOverlayOutput;

    fn style(_: &StyleCx<'_>, _: Self::StyleKey) -> PathOverlayStyle {
        PathOverlayStyle { metrics: Metrics::new() }
    }

    fn measure(&mut self, _: &MeasureCx<'_, Self>) -> Vec2 {
        Vec2::ZERO
    }

    fn parts(&mut self, _rect: Rect, cx: &mut PartsCx<'_, Self>) {
        const KEYS: &str = "the tool.path and path.removePoint commands, and Enter, Delete and Escape on the view, edit the points";
        let pen = self.pen(false);
        let insert = self.pen(true);

        for (index, at) in self.scene.points.iter().enumerate() {
            let Some(at) = *at else { continue };
            cx.part(POINT.at(index as u64), HitShape::circle(at, HANDLE_GRAB))
                .sense(Sense::PRESS)
                .priority(HitPriority::new(HitLevel::Handle, 0))
                .cursor(pen.clone())
                .pointer_only(KEYS);
        }
        for (segment, run, line) in self.scene.segment_runs() {
            cx.part(SEGMENT.at(segment_index(segment, run)), HitShape::polyline_within(line, false, HANDLE_GRAB))
                .sense(Sense::PRESS)
                .priority(HitPriority::new(HitLevel::Edge, 1))
                .cursor(insert.clone())
                .pointer_only(KEYS);
        }
        for (_, index, line) in self.scene.stored_runs() {
            cx.part(STORED.at(index), HitShape::polyline_within(line, false, HANDLE_GRAB))
                .sense(Sense::PRESS)
                .priority(HitPriority::new(HitLevel::Edge, 0))
                .cursor(pen.clone())
                .pointer_only("path.edit opens a stored path");
        }
    }

    /// The press phases reach only the pass that has the frame's input, so a second pass of the frame reports no
    /// press or drag step and the host applies each once
    fn update(&mut self, cx: &mut Cx<'_, Self>) {
        let (app, view) = (self.app, self.view);
        let place = |at: Pos2| view.place(app, at);
        let mut held = cx.press_slot::<PointSlot>().as_ref().and_then(|slot| slot.0);
        let mut report = Report::default();
        let primary = |button: PointerButton| button == PointerButton::Primary;

        for (index, at) in self.scene.points.iter().enumerate() {
            if at.is_none() {
                continue;
            }
            let Some(result) = cx.part_if_declared(POINT.at(index as u64)) else { continue };
            if result.hovered {
                report.lit = Some(Lit::Point(index));
            }
            match result.press.phase {
                PressPhase::Release { start, click: true, .. } if primary(start.button) => {
                    report.press = Some(if index == 0 && self.scene.closes { PathPress::Close } else { PathPress::Select(index) });
                }
                PressPhase::DragStart { start, pos, .. } if primary(start.button) && held.is_none() => {
                    let Some(&from) = app.session.tool.path.points.get(index) else { continue };
                    report.press = Some(PathPress::Select(index));
                    let point = place(pos);
                    report.drag = Some(PathDrag { index, point, phase: GesturePhase::Begin });
                    held = Some(PointDrag { index, start: from, moved: point.is_some() });
                }
                ref phase => report.drag = report.drag.or(follow(phase, &mut held, place)),
            }
        }

        for (segment, run, line) in self.scene.segment_runs() {
            let index = segment_index(segment, run);
            let Some(result) = cx.part_if_declared(SEGMENT.at(index)) else { continue };
            if result.hovered
                && let Some(at) = cx.hover_pos(SEGMENT.at(index))
            {
                report.lit = report.lit.or(Some(Lit::Insert(nearest_on(&line, at))));
            }
            let corner = result.press.mods.shift;
            match result.press.phase {
                PressPhase::Release { start, click: true, .. } if primary(start.button) => {
                    report.press = Some(match place(nearest_on(&line, start.origin)) {
                        Some(point) => PathPress::Insert { index: segment + 1, point, corner },
                        None => PathPress::OffMesh,
                    });
                }
                PressPhase::DragStart { start, pos, .. } if primary(start.button) && held.is_none() => match place(nearest_on(&line, start.origin)) {
                    Some(point) => {
                        report.press = Some(PathPress::Insert { index: segment + 1, point, corner });
                        let moved_to = place(pos);
                        report.drag = Some(PathDrag { index: segment + 1, point: moved_to, phase: GesturePhase::Begin });
                        held = Some(PointDrag { index: segment + 1, start: point, moved: moved_to.is_some() });
                    }
                    None => report.press = Some(PathPress::OffMesh),
                },
                ref phase => report.drag = report.drag.or(follow(phase, &mut held, place)),
            }
        }

        for (at, index, _) in self.scene.stored_runs() {
            let Some(result) = cx.part_if_declared(STORED.at(index)) else { continue };
            if result.hovered {
                report.lit = report.lit.or(Some(Lit::Stored(at)));
            }
            let opens = match result.press.phase {
                PressPhase::Release { start, click: true, .. } | PressPhase::DragStart { start, .. } => primary(start.button) && held.is_none(),
                _ => false,
            };
            if opens && let Some(stored) = self.scene.stored.get(at) {
                report.press = Some(PathPress::OpenStored { effect: stored.effect, index: stored.index });
            }
        }

        report.dragged = held.map(|drag| drag.index);
        *cx.press_slot::<PointSlot>() = held.map(|drag| PointSlot(Some(drag)));
        self.report = report;
    }

    fn paint(&mut self, ui: &mut PaintUi<'_>, _: &Cx<'_, Self>) {
        let draw = ui.draw();
        let scene = &self.scene;
        let report = &self.report;
        let stroke = draw.role(|c| c.overlay.stroke);
        let line = draw.role(|c| c.overlay.line);
        let halo = draw.role(|c| c.overlay.halo);

        // The stored paths, the one a click opens lit
        for (at, stored) in scene.stored.iter().enumerate() {
            if report.lit == Some(Lit::Stored(at)) {
                draw_curve(&draw, &stored.curve, stroke);
            } else {
                draw.faded(PATH_STORED_OPACITY, |faded| draw_curve(faded, &stored.curve, stroke));
            }
        }

        draw_curve(&draw, &scene.curve, line);

        // The next segment's preview, from the last placed point (which may be a corner) to the pointer over the
        // canvas's background
        if scene.open_end
            && report.lit.is_none()
            && report.dragged.is_none()
            && let Some(to) = self.pointer.filter(|at| self.view.rect.contains(*at))
        {
            let placed: Vec<(Pos2, bool)> = scene.points.iter().zip(&scene.corners).filter_map(|(at, corner)| Some(((*at)?, *corner))).collect();
            let mut next: Vec<Pos2> = placed.iter().map(|(at, _)| *at).collect();
            next.push(to);
            let corners: Vec<bool> = placed.iter().map(|(_, corner)| *corner).collect();
            if let Some(segment) = screen_segments(&next, &corners, false).last() {
                draw.dashed(segment, draw.dashes(), StrokeWidth::Thick, halo);
                draw.dashed(segment, draw.dashes(), StrokeWidth::Thin, stroke);
            }
        }

        for (index, at) in scene.points.iter().enumerate() {
            let Some(at) = *at else { continue };
            let lit = report.lit == Some(Lit::Point(index)) || report.dragged == Some(index);
            let radius = if lit { PATH_POINT_RADIUS + PATH_POINT_HOVER_GROWTH } else { PATH_POINT_RADIUS };

            // A corner point is drawn as a square, a smooth one as a circle
            let corner = scene.corners.get(index).copied().unwrap_or(false);
            let marker = |radius: f32| {
                if corner {
                    PaintShape::Rect(Rect::from_center_size(at, Vec2::splat(radius * 2.0)), CornerRadius::ZERO)
                } else {
                    PaintShape::Circle(at, radius)
                }
            };
            if scene.selected == Some(index) {
                let shape = marker(radius + PATH_POINT_SELECTED_GROWTH);
                draw.fill(&shape, draw.role(|c| c.accent.indicator));
                draw.stroke(&shape, StrokeWidth::Thin, halo);
            } else {
                let shape = marker(radius);
                draw.fill(&shape, draw.role(|c| c.overlay.handle_fill));
                let outline = draw.role(|c| c.overlay.handle_stroke);
                if lit {
                    draw.stroke(&shape, StrokeWidth::Thin, outline);
                } else {
                    draw.faded(PATH_POINT_IDLE_OUTLINE, |faded| faded.stroke(&shape, StrokeWidth::Thin, outline));
                }
            }
        }

        // Where a click inserts its point
        if let Some(Lit::Insert(on)) = report.lit
            && !self.mods.cmd
        {
            let shape = PaintShape::Circle(on, PATH_POINT_RADIUS);
            draw.faded(PATH_INSERT_OPACITY, |faded| {
                faded.fill(&shape, faded.role(|c| c.overlay.handle_fill));
                faded.stroke(&shape, StrokeWidth::Thin, faded.role(|c| c.overlay.handle_stroke));
            });
        }
    }

    fn finish(self, cx: Cx<'_, Self>) -> PathOverlayOutput {
        let Report { press, drag, .. } = self.report;
        PathOverlayOutput { response: cx.response.clone(), press, drag }
    }
}

/// Draws `curve` in `color` over the halo, as a faint line with no halo where the mesh hides it
fn draw_curve(draw: &Draw<'_>, curve: &ScreenCurve, color: StyleColor) {
    let halo = draw.role(|c| c.overlay.halo);
    let stroke = |run: &mut Vec<Pos2>, shown: bool| {
        if run.len() > 1 {
            let line = PaintShape::Path(std::mem::take(run));
            if shown {
                draw.stroke(&line, StrokeWidth::Heavy, halo);
                draw.stroke(&line, StrokeWidth::Medium, color);
            } else {
                draw.faded(PATH_HIDDEN_OPACITY, |faded| faded.stroke(&line, StrokeWidth::Medium, color));
            }
        }
        run.clear();
    };
    for segment in curve {
        // Runs of samples the view shows (or hides) alike, joined at the sample where that changes
        let (mut run, mut shown) = (Vec::new(), true);
        for sample in segment {
            match *sample {
                Some((at, visible)) => {
                    if visible != shown && !run.is_empty() {
                        run.push(at);
                        stroke(&mut run, shown);
                    }
                    shown = visible;
                    run.push(at);
                }
                None => stroke(&mut run, shown),
            }
        }
        stroke(&mut run, shown);
    }
}

/// The id the overlay of the view `uv` is shown under
fn overlay_id(uv: bool) -> egui::Id {
    egui::Id::unique(("texturecraft.path_overlay", uv))
}

/// Shows the Path tool's parts on the canvas whose body `ui` is, which `view` maps, and applies what a press or a
/// point drag on them did this pass. Nothing while another tool is active or the tool cannot act.
pub(crate) fn show(app: &mut TextureCraftApp, ui: &mut Ui, view: &PathView) {
    if !path_tool_on(app) {
        return;
    }

    let mods = Mods::from_egui(&ui.input(|input| input.modifiers), craft::keymap::egui::platform(ui.ctx()));
    let pointer = ui.input(|input| input.pointer.hover_pos());
    let output = PathOverlay::new(app, view, mods, pointer).id(overlay_id(view.uv)).show_at(ui, view.rect);
    apply(app, &output);
}

/// Applies a pass's press and point drag step to the path: the press first, so a curve press inserts the point its
/// drag then moves
fn apply(app: &mut TextureCraftApp, output: &PathOverlayOutput) {
    match output.press {
        Some(PathPress::Select(index)) => app.session.select_path_point(index),
        Some(PathPress::Close) => {
            app.run("tool.path", json!({"closed": true}));
        }
        Some(PathPress::Insert { index, point, corner: true }) => {
            app.session.insert_path_corner(index, point);
        }
        Some(PathPress::Insert { index, point, corner: false }) => {
            app.session.insert_path_point(index, point);
        }
        Some(PathPress::OpenStored { effect, index }) => {
            app.run("path.edit", json!({"effect": effect.0, "index": index}));
        }
        Some(PathPress::OffMesh) => app.toast(tr("Place path points on the mesh"), false),
        None => {}
    }
    if let Some(drag) = output.drag {
        move_point(app, drag);
    }
}

/// Applies one step of a point drag: `Begin` checkpoints the curve for undo with its first move, a later move joins
/// that step, `Cancel` puts back the point it carries, and `Commit` leaves the point where the drag left it
fn move_point(app: &mut TextureCraftApp, drag: PathDrag) {
    let Some(point) = drag.point else { return };
    match drag.phase {
        GesturePhase::Begin => {
            app.session.move_path_point(drag.index, point, true);
        }
        GesturePhase::Update | GesturePhase::Cancel => {
            app.session.move_path_point(drag.index, point, false);
        }
        GesturePhase::Commit => {}
        _ => {}
    }
}

/// The Path tool's view hint as a furniture member on the bottom-start line, while the tool can act
pub(crate) fn hint<'c>(app: &'c TextureCraftApp) -> Option<Placed<'c>> {
    path_tool_on(app).then(|| {
        let text = tr("Path: click adds a point, click the curve inserts one, drag moves it, Enter applies, Esc cancels");
        Placed::new("path-hint", Text::new(text.to_owned()).shade(Shade::Muted))
    })
}

/// The point drag the [`PathTool`] runs from a background press, kept by the tool's owner between passes
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PathToolDrag(Option<PointDrag>);

/// The Path tool on a view's canvas: a background press places a point at the end of the path (a corner with
/// Shift) and a drag from it moves that point; Enter applies the path, Delete or Backspace removes the selected (or
/// last) point and Escape cancels the path. The points, the curve and the stored paths are [`PathOverlay`]'s parts,
/// so a press on them never reaches the tool.
pub(crate) struct PathTool<'a> {
    app: &'a mut TextureCraftApp,
    view: &'a PathView,
    drag: &'a mut PathToolDrag,
}

impl<'a> PathTool<'a> {
    /// The tool for `app`'s path in `view`, its drag kept in `drag` between passes
    pub(crate) fn new(app: &'a mut TextureCraftApp, view: &'a PathView, drag: &'a mut PathToolDrag) -> Self {
        PathTool { app, view, drag }
    }

    fn has_points(&self) -> bool {
        !self.app.session.tool.path.points.is_empty()
    }
}

impl CanvasTool for PathTool<'_> {
    fn press(&mut self, pointer: &ToolPointer, _cx: &mut ToolContext<'_>) -> ToolAction {
        if pointer.button != PointerButton::Primary {
            return ToolAction::Ignored;
        }
        // Points live in one view's coordinates; a press in the other view keeps them and says why
        if let Some(hint) = busy_elsewhere(self.app, self.view.uv) {
            // A run of presses says it once
            self.app.post_once(tr(hint), false);
            return ToolAction::Done;
        }
        let Some(point) = self.view.place(self.app, pointer.pos) else {
            self.app.toast(tr("Place path points on the mesh"), false);
            return ToolAction::Done;
        };

        // Shift+click places a corner point
        let session = &mut self.app.session;
        let placed = if pointer.mods.shift { session.append_path_corner(point, self.view.uv) } else { session.append_path_point(point, self.view.uv) };
        match placed {
            Some(index) => {
                self.drag.0 = Some(PointDrag { index, start: point, moved: false });
                ToolAction::Claimed
            }
            None => ToolAction::Done,
        }
    }

    fn drag(&mut self, pointer: &ToolPointer, _cx: &mut ToolContext<'_>) {
        let Some(held) = self.drag.0.as_mut() else { return };
        let Some(point) = self.view.place(self.app, pointer.pos) else { return };
        let phase = if held.moved { GesturePhase::Update } else { GesturePhase::Begin };
        held.moved = true;
        move_point(self.app, PathDrag { index: held.index, point: Some(point), phase });
    }

    fn release(&mut self, _pointer: &ToolPointer, _cx: &mut ToolContext<'_>) {
        self.drag.0 = None;
    }

    fn cancel(&mut self, reason: CancelReason, _cx: &mut ToolContext<'_>) {
        let Some(held) = self.drag.0.take() else { return };
        if held.moved && restores(reason) {
            move_point(self.app, PathDrag { index: held.index, point: Some(held.start), phase: GesturePhase::Cancel });
        }
    }

    /// The deletes while the path has points, so Delete and Backspace remove one instead of clearing the layer
    fn claims(&self) -> ToolClaims {
        if self.has_points() { ToolClaims::NONE.deletes() } else { ToolClaims::NONE }
    }

    /// The keys reach the tool only while the canvas has the keyboard and no text field keeps it, so they need no
    /// check of their own. Enter and Backspace act bare only; Delete (`forward`) removes nothing here. Escape is the
    /// window's: in the Painting mode it ends the stroke and the path together (`menus::window_intents`).
    // PLAN: production left a bare Delete to the app's Delete action; `claims().deletes()` claims it with Backspace and
    // a refused claimed key reaches no one, so it does nothing while points exist (a framework claim for Backspace
    // alone would be viewport-w1's, `canvas/tool.rs`)
    fn key(&mut self, key: &ToolKey, cx: &mut ToolContext<'_>) -> bool {
        let bare = cx.mods.is_none();
        match key {
            ToolKey::Submit if bare && self.has_points() => {
                self.app.run("tool.path", json!({"commit": true}));
                true
            }
            ToolKey::Delete { forward: false, .. } if bare && self.has_points() => {
                self.app.run("path.removePoint", json!({}));
                true
            }
            _ => false,
        }
    }

    /// The overlay paints the path; the tool adds nothing over it
    fn paint(&self, _draw: &Draw<'_>, _cx: &ToolContext<'_>) {}

    fn cursor(&self, cx: &ToolContext<'_>) -> Cursor {
        pen_cursor(cx.mods, false)
    }

    fn command_form(&self) -> ToolPath {
        ToolPath::Command("tool.path")
    }
}

#[cfg(test)]
mod tests {
    use egui::{Event, Key, Modifiers, PointerButton, Pos2, pos2, vec2};
    use egui_kittest::Harness;
    use serde_json::json;
    use texturecraft_engine::execute;

    use crate::TextureCraftApp;
    use crate::state::ViewLayout;

    type AppHarness<'a> = Harness<'a, TextureCraftApp>;

    // Three points left to right across the middle of the 2D view's texture
    const A: Pos2 = pos2(600.0, 500.0);
    const B: Pos2 = pos2(700.0, 500.0);
    const C: Pos2 = pos2(800.0, 500.0);

    /// A Path tool session whose texture fills the test pointer coordinates in the 2D view
    fn harness() -> AppHarness<'static> {
        let mut session = texturecraft_engine::sample_session(256, 64).unwrap();
        execute(&mut session, "layer.add.paint", &serde_json::Value::Null).unwrap();
        execute(&mut session, "tool.select", &json!({"tool": "path"})).unwrap();
        let mut h = Harness::builder()
            .with_size(egui::vec2(1600.0, 1500.0))
            .with_context_setup(crate::framework::install_headless)
            .build_eframe(|cc| TextureCraftApp::new(cc, session));
        h.state_mut().ui.layout = ViewLayout::Only2D;
        h.run_steps(4);
        h
    }

    fn pointer(h: &mut AppHarness<'_>, pos: Pos2, pressed: Option<bool>) {
        let events = &mut h.input_mut().events;
        events.push(Event::PointerMoved(pos));
        if let Some(pressed) = pressed {
            events.push(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        }
        h.step();
    }

    fn click(h: &mut AppHarness<'_>, at: Pos2) {
        pointer(h, at, Some(true));
        pointer(h, at, Some(false));
        h.run_steps(2);
    }

    /// Presses on `from` and moves to `to` over several frames, the button still down; the frame the press passes
    /// slop in runs a second pass, which must not apply the drag's first step again
    fn press_and_move(h: &mut AppHarness<'_>, from: Pos2, to: Pos2) {
        pointer(h, from, Some(true));
        for step in 1..=4 {
            if step == 1 {
                h.ctx.request_discard("the frame the drag starts in runs a second pass");
            }
            pointer(h, from + (to - from) * (step as f32 / 4.0), None);
        }
    }

    fn key(h: &mut AppHarness<'_>, key: Key, modifiers: Modifiers) {
        h.input_mut().events.push(Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers });
        h.run_steps(2);
    }

    fn points(h: &AppHarness<'_>) -> Vec<texturecraft_engine::geom::glam::Vec3> {
        h.state().session.tool.path.points.clone()
    }

    #[test]
    fn delete_leaves_the_path_alone_and_backspace_removes_a_point() {
        let mut h = harness();
        for at in [A, B, C] {
            click(&mut h, at);
        }
        let placed = points(&h);
        assert_eq!(placed.len(), 3);

        key(&mut h, Key::Delete, Modifiers::NONE);
        assert_eq!(points(&h), placed, "Delete is not the path's key");
        key(&mut h, Key::Backspace, Modifiers::SHIFT);
        assert_eq!(points(&h), placed, "a modified Backspace is not either");
        key(&mut h, Key::Backspace, Modifiers::NONE);
        assert_eq!(points(&h).len(), 2, "a bare Backspace removes a point");
    }

    #[test]
    fn escape_mid_drag_puts_a_path_point_back() {
        let mut h = harness();
        for at in [A, B, C] {
            click(&mut h, at);
        }
        let placed = points(&h);
        assert_eq!(placed.len(), 3, "three background clicks place three points");
        let to = B + vec2(0.0, 60.0);

        // Escape mid-drag: the point is back where the press found it, and the release after it moves nothing
        press_and_move(&mut h, B, to);
        let half_moved = points(&h);
        assert_ne!(half_moved[1], placed[1], "the drag moves the point live");
        key(&mut h, Key::Escape, Modifiers::NONE);
        assert_eq!(points(&h), placed, "Escape puts the point back");
        pointer(&mut h, to, Some(false));
        h.run_steps(2);
        assert_eq!(points(&h), placed, "the release after Escape moves nothing");
        assert_eq!(h.state().session.tool.path.selected, Some(1), "the pressed point stays selected");

        // Undo never lands on the half-moved curve
        key(&mut h, Key::Z, Modifiers::COMMAND);
        assert_ne!(points(&h), half_moved, "Undo after the cancelled drag never shows the half-moved point");
        key(&mut h, Key::Y, Modifiers::COMMAND);
        assert_eq!(points(&h), placed);

        // A window blur mid-drag puts the point back too
        press_and_move(&mut h, B, to);
        assert_ne!(points(&h)[1], placed[1]);
        h.input_mut().events.push(Event::WindowFocused(false));
        h.run_steps(1);
        assert_eq!(points(&h), placed, "the blur puts the point back");
        for step in 1..=3 {
            pointer(&mut h, to + vec2(20.0, 0.0) * step as f32, None);
        }
        assert_eq!(points(&h), placed, "moves after the blur leave the point alone");
        h.input_mut().events.push(Event::WindowFocused(true));
        pointer(&mut h, to, Some(false));
        h.run_steps(2);
        assert_eq!(points(&h), placed, "and so does the release");
    }
}
