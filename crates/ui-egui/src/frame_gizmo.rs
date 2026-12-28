//! The frame of the selected planar or warp projection in the 3D view: the centre square slides it, the axis arrows move it along its across, up and out directions, the ring turns it round its normal, a planar's corners scale it, the edge dots stretch one side, a warp's corners pull freely

use craft::behavior::{CursorIcon, HitLevel, HitPriority, HitShape};
use craft::keymap::Mods;
use craft::theme::State;
use craft::ui::canvas::CanvasSpace;
use craft::ui::primitives::{Dashes, DataWidth, Draw, HandleShape, PaintShape, StrokeWidth};
use craft::ui::style::{StateSet, StyleColor, StyleCx};
use egui::{Pos2, Rect, vec2};
use serde_json::{Value, json};
use texturecraft_engine::compose::axis_frame::{placed_from_axis, placing_moves_pattern};
use texturecraft_engine::compose::frame_placement::folded;
use texturecraft_engine::compose::pattern::{decal_axes, decal_corners};
use texturecraft_engine::core::{Decal, EffectKind, Fill, LayerId, LayerKind, Projection, Source};
use texturecraft_engine::geom::glam::{Vec2, Vec3};

use crate::TextureCraftApp;
use crate::projection_gizmo::Gizmo;
// PLAN: the shaft widths stay read from theme.rs (the sheet drops `SHAFT_*` here): `ring_open` measures a ring against the width it is drawn at, and no theme token names a shaft width
use crate::theme::{SHAFT_HALO_EXTRA_WIDTH, SHAFT_WIDTH};
use crate::viewport::{project, view_ray};

mod frame_grab;
pub(crate) mod warp_toolbar;

pub(crate) use frame_grab::FrameGrab;
use warp_toolbar::{GizmoMode, GizmoSpace, WarpToolbarSettings};

/// The selected fill's frame as the 3D view shows it
#[derive(Clone, Copy, Debug)]
pub(crate) struct FrameGizmo {
    pub layer: LayerId,
    /// The selected mask fill effect projecting from the frame, when it is in a mask
    pub effect: Option<LayerId>,
    /// The frame; an axis planar shows the frame it is placed as on its first drag
    pub decal: Decal,
    /// A warp's corners, across and up in frame sizes from its centre
    pub warp: Option<[[f32; 2]; 4]>,
    /// An axis planar shown as the frame its first drag places it as: it has no frame of its own yet
    unplaced: bool,
    /// On screen: the corners (a warp's pulled ones), the edge dots and the centre
    pub corners: [Pos2; 4],
    pub sides: [Pos2; 4],
    pub center: Pos2,
    /// On screen, the tips of the across, up and out arrows (None when one points at the camera)
    pub arrows: [Option<Pos2>; 3],
    /// On screen, the turn ring round the centre in the frame's plane (None when it is edge on)
    pub ring: Option<[Pos2; TURN_RING_POINTS]>,
    /// A warp's tool bar settings: which handles show, their size and snapping, and the space the arrows move in
    pub tools: Option<WarpToolbarSettings>,
    /// In the world: the frame's centre, and its across, up and out directions
    origin: Vec3,
    axes: [Vec3; 3],
    /// Screen movement per world unit along each direction at the centre
    steps: [Option<egui::Vec2>; 3],
    /// The directions the arrows move along (the frame's own, or the world's in World space) and their screen movement per world unit
    move_axes: [Vec3; 3],
    move_steps: [Option<egui::Vec2>; 3],
    /// The canvas the frame shows on: Place on surface takes a press anywhere in it
    view: Rect,
}

/// Screen length of the axis arrows, and their heads (points): long enough to grab each one apart from the others
// PLAN: the reach, arm and shaft sizes below are still literals: vp.A7's `of` and `handles` get no tokens, so a hit shape cannot read the overlay handle size; viewport-w11 owns the trait and would pass the resolved tokens (the manipulator scale stays the user's)
pub(crate) const ARROW: f32 = 56.0;
const ARROW_HEAD: f32 = 14.0;
/// The centre square's side (points)
pub(crate) const CENTER_SQUARE: f32 = 16.0;
/// How near a handle or arrow a press grabs it (points)
pub(crate) const GRAB: f32 = 11.0;
/// The ranks of the handles where their reaches overlap: the centre square and the dots above the arrows, the arrows above the rings; between two of one rank the nearer centre wins, so a small frame's corners stay grabbable beside its square
pub(crate) const DOT_RANK: HitPriority = HitPriority::new(HitLevel::Handle, 3);
pub(crate) const ARROW_RANK: HitPriority = HitPriority::new(HitLevel::Handle, 2);
pub(crate) const RING_RANK: HitPriority = HitPriority::new(HitLevel::Handle, 1);
/// Place on surface takes any press in the view the handles do not
const PLACE_RANK: HitPriority = HitPriority::new(HitLevel::Background, 0);
/// Screen radius of the turn rings (frames and round projectors alike): past the arrow heads, so a ring is grabbed apart from the arrows
pub(crate) const TURN_RING: f32 = 84.0;
/// Points on a frame's turn ring, the first repeated at the end to close it
pub(crate) const TURN_RING_POINTS: usize = 49;
/// The smallest share of its size a dragged side keeps
const MIN_SIDE_STRETCH: f32 = 0.02;
/// The least distance from the centre a resize drag measures from, so a press on the centre never divides by zero (points)
pub(crate) const MIN_HANDLE_REACH: f32 = 1.0;

/// An unplaced axis planar can acquire a frame only if placing it preserves its pattern.
fn placeable_projection<'a>(projection: &'a Projection, sources: impl Iterator<Item = &'a Source>) -> Option<&'a Projection> {
    let unplaced = matches!(projection, Projection::Planar { placed: None, .. });
    if unplaced && placing_moves_pattern(sources) {
        return None;
    }

    Some(projection)
}

impl FrameGizmo {
    /// The frame of the selected fill layer, or of the selected mask fill effect, with a planar or warp projection, on the canvas `space` shows
    fn shown(app: &TextureCraftApp, space: &CanvasSpace) -> Option<FrameGizmo> {
        let rect = space.view.rect;
        let (layer, effect, projection) = selected_fill_projection(app)?;
        let placed = placed_from_axis(projection, app.viewport_mesh_bounds.get(&app.session.mesh));

        // Match the panel by folding the projector transform into the frame first
        let landed = folded(placed.as_ref().unwrap_or(projection))?;
        let decal = *landed.frame()?;
        let warp = match projection {
            Projection::Warp { corners, .. } => Some(*corners),
            _ => None,
        };
        let (origin, across, up, out) = decal_axes(&decal)?;

        // Warp corners can sit away from the frame corners
        let at = |[x, y]: [f32; 2]| project(app, rect, origin + across * x * decal.size[0] + up * y * decal.size[1]);
        let corners = match warp {
            Some([top_left, top_right, bottom_right, bottom_left]) => [at(top_left)?, at(top_right)?, at(bottom_right)?, at(bottom_left)?],
            None => {
                let [top_left, top_right, bottom_right, bottom_left] = decal_corners(&decal)?.map(|corner| project(app, rect, corner));
                [top_left?, top_right?, bottom_right?, bottom_left?]
            }
        };

        let sides = [0, 1, 2, 3].map(|side| corners[side].lerp(corners[(side + 1) % 4], 0.5));
        let center = project(app, rect, origin)?;

        let tools = warp.map(|_| app.ui.warp_toolbar);
        let manipulator_scale = tools.map_or(1.0, |tools| tools.gizmo_scale());
        let show_move = tools.is_none_or(|tools| tools.mode == GizmoMode::Move);
        let show_ring = tools.is_none_or(|tools| tools.mode == GizmoMode::Rotate);

        // Arrows use the same screen steps as the drag
        let reach = decal.size[0].max(decal.size[1]);
        let axes = [across, up, out];
        let step_along = |axis: Vec3| Some((project(app, rect, origin + axis * reach)? - center) / reach.max(f32::MIN_POSITIVE));
        let steps = axes.map(step_along);
        let (move_axes, move_steps) = if show_move && tools.is_some_and(|tools| tools.space == GizmoSpace::World) {
            let world_axes = [Vec3::X, Vec3::Y, Vec3::Z];
            (world_axes, world_axes.map(step_along))
        } else {
            (axes, steps)
        };
        let arrows = if show_move {
            move_steps
                .map(|step| step.filter(|step| step.length() * reach > MIN_SCREEN_SPAN).map(|step| center + step.normalized() * ARROW * manipulator_scale))
        } else {
            [None; 3]
        };

        // The ring can still project when an arrow's endpoint is behind the camera
        let ring_radius = TURN_RING * manipulator_scale;
        let ring =
            if show_ring && ring_open(app, rect, center, out, ring_radius) { turn_ring(app, rect, center, origin, across, up, ring_radius) } else { None };

        let unplaced = placed.is_some();
        Some(FrameGizmo {
            layer,
            effect,
            decal,
            warp,
            unplaced,
            corners,
            sides,
            center,
            arrows,
            ring,
            tools,
            origin,
            axes,
            steps,
            move_axes,
            move_steps,
            view: rect,
        })
    }

    /// Every handle the tool bar's mode offers, where a press grabs it and its rank where reaches overlap
    fn offered_handles(&self) -> Vec<(FrameGrab, HitShape, HitPriority)> {
        let mut handles = Vec::new();
        let mut offer = |grab: FrameGrab, shape: HitShape, rank: HitPriority| {
            if self.offers(grab) {
                handles.push((grab, shape, rank));
            }
        };

        offer(FrameGrab::Slide, center_square(self.center), DOT_RANK);
        for (axis, tip) in self.arrows.into_iter().enumerate() {
            if let Some(tip) = tip {
                offer(FrameGrab::Axis(axis), arrow_shape(self.center, tip), ARROW_RANK);
            }
        }
        for (index, corner) in self.corners.into_iter().enumerate() {
            let grab = if self.warp.is_some() { FrameGrab::Corner(index) } else { FrameGrab::Scale };
            offer(grab, HitShape::circle(corner, GRAB), DOT_RANK);
        }
        for (index, side) in self.sides.into_iter().enumerate() {
            offer(FrameGrab::Side(index), HitShape::circle(side, GRAB), DOT_RANK);
        }
        if let Some(ring) = &self.ring {
            offer(FrameGrab::Turn, HitShape::polyline_within(ring.to_vec(), false, GRAB), RING_RANK);
        }
        offer(FrameGrab::Place, HitShape::Rect(self.view), PLACE_RANK);
        handles
    }

    /// The frame's offset after sliding it across its plane by screen movement `delta` (None when the frame is edge-on)
    pub(crate) fn slid_on_screen(&self, delta: egui::Vec2) -> Option<[f32; 2]> {
        let [across, up] = solve(self.steps[0]?, self.steps[1]?, delta)?;
        Some(self.slid(across, up))
    }

    /// The tool bar's grid step and angle step (0: no snapping) while a drag snaps
    fn snap_steps(&self, snapping: bool) -> (f32, f32) {
        self.tools.filter(|_| snapping).map_or((0.0, 0.0), |tools| (tools.grid_step(), tools.angle_step()))
    }

    /// The command and params a drag of `grab` from `from` to `to` runs on the canvas `rect`; with `snapping` a warp's moves and turns jump by the tool bar's grid and angle steps
    fn edit_on(&self, app: &TextureCraftApp, rect: Rect, grab: FrameGrab, from: Pos2, to: Pos2, snapping: bool) -> Option<(&'static str, Value)> {
        let delta = to - from;
        let center = self.center;
        let (grid_step, angle_step) = self.snap_steps(snapping);
        let world = self.tools.is_some_and(|tools| tools.space == GizmoSpace::World);

        let mut params = match grab {
            FrameGrab::Slide => {
                let [across, up] = solve(self.steps[0]?, self.steps[1]?, delta)?;
                json!({"offset": self.slid(to_step(across, grid_step), to_step(up, grid_step))})
            }
            FrameGrab::Axis(axis) => {
                let step = (*self.move_steps.get(axis)?)?;
                let distance_world = to_step(delta.dot(step) / step.length_sq().max(f32::MIN_POSITIVE), grid_step);
                match axis {
                    0 if !world => json!({"offset": self.slid(distance_world, 0.0)}),
                    1 if !world => json!({"offset": self.slid(0.0, distance_world)}),
                    _ => json!({"position": (self.origin + self.move_axes[axis] * distance_world).to_array(), "normal": self.axes[2].to_array()}),
                }
            }
            FrameGrab::Scale => {
                let scale = (to - center).length() / (from - center).length().max(MIN_HANDLE_REACH);
                json!({"size": [self.decal.size[0] * scale, self.decal.size[1] * scale]})
            }
            FrameGrab::Side(side) => {
                let direction = (*self.sides.get(side)? - center).normalized();
                let stretch = ((to - center).dot(direction) / (from - center).dot(direction).max(MIN_HANDLE_REACH)).max(MIN_SIDE_STRETCH);
                let mut size = self.decal.size;
                size[1 - side % 2] *= stretch;
                json!({"size": size})
            }
            FrameGrab::Place => {
                let on_view = to - rect.min;
                let hit = app.session.pick(Vec2::new(on_view.x, on_view.y), app.session.viewport)?;
                let project = &app.session.doc.project;
                let (owner_set, _, _) = project.locate(self.layer)?;

                // A world-space placement must belong to the edited fill's texture set
                if hit.material != project.texture_set(owner_set).ok()?.material {
                    return None;
                }

                json!({"position": hit.pos.to_array(), "normal": hit.nrm.to_array()})
            }
            FrameGrab::Turn => {
                // Measure the turn in the frame's own plane so a tilted frame follows the pointer
                let angle = |p: Pos2| self.on_plane(app, rect, p).map(|[across, up]| (up * self.decal.size[1]).atan2(across * self.decal.size[0]).to_degrees());
                let swept = angle(to)? - angle(from)?;
                let swept = (swept + HALF_TURN).rem_euclid(2.0 * HALF_TURN) - HALF_TURN;
                json!({"rotation": self.decal.rotation + to_step(swept, angle_step)})
            }
            FrameGrab::Corner(corner) => {
                let mut corners = self.warp?;
                let dragged_corner = *self.corners.get(corner)? + delta;
                *corners.get_mut(corner)? = self.on_plane(app, rect, dragged_corner)?;

                json!({"warpCorners": corners})
            }
        };

        params["layer"] = json!(self.layer.0);
        if let Some(effect) = self.effect {
            params["effect"] = json!(effect.0);
        }

        let command = if matches!(grab, FrameGrab::Corner(_)) { "layer.fill.projection" } else { "layer.decal.set" };
        Some((command, params))
    }

    /// Whether the tool bar's mode offers `grab` (a planar's frame, with no tool bar, offers every handle but Place on surface's)
    fn offers(&self, grab: FrameGrab) -> bool {
        self.tools.map_or(grab != FrameGrab::Place, |tools| grab.offered_in(tools.mode))
    }

    /// Where screen point `p` meets the frame's plane, across and up in frame sizes from its centre
    fn on_plane(&self, app: &TextureCraftApp, rect: Rect, p: Pos2) -> Option<[f32; 2]> {
        let ray = view_ray(app, rect, p);
        let [across, up, out] = self.axes;
        let facing = ray.dir.dot(out);
        if facing.abs() < EDGE_ON_FACING {
            return None;
        }

        let hit = ray.origin + ray.dir * ((self.origin - ray.origin).dot(out) / facing);
        let local = [(hit - self.origin).dot(across) / self.decal.size[0], (hit - self.origin).dot(up) / self.decal.size[1]];
        local.iter().all(|value| value.is_finite()).then_some(local)
    }

    /// The frame's offset after moving `across` and `up` world units along its turned directions, unturned as `layer.decal.set` stores it
    fn slid(&self, across: f32, up: f32) -> [f32; 2] {
        let (sin, cos) = self.decal.rotation.to_radians().sin_cos();
        [self.decal.offset[0] + across * cos - up * sin, self.decal.offset[1] + across * sin + up * cos]
    }
}

/// The selected fill layer or mask effect and its projection, if eligible to show a frame in Painting mode
fn selected_fill_projection(app: &TextureCraftApp) -> Option<(LayerId, Option<LayerId>, &Projection)> {
    use texturecraft_engine::StackTarget;

    if app.ui.mode != crate::state::Mode::Painting {
        return None;
    }

    let layers = &app.session.doc.project;
    let selected = app.session.selected_layer()?;
    match app.session.target {
        StackTarget::Content => {
            let layer = layers.content_layer(selected)?;
            let LayerKind::Fill(Fill { projection, sources, .. }) = &layer.kind else { return None };

            Some((layer.id, None, placeable_projection(projection, sources.values())?))
        }
        StackTarget::Effect(effect) => {
            // Only the selected layer's effective mask may supply a frame, including an instance's inherited mask
            let owner = layers.mask_owner(selected);
            let mask = layers.layer(owner).ok()?.mask.as_ref()?;
            let mask_effect = mask.effects.iter().find(|candidate| candidate.id == effect)?;
            let EffectKind::Fill { projection, source, .. } = &mask_effect.kind else { return None };

            Some((owner, Some(effect), placeable_projection(projection, std::iter::once(source))?))
        }
        StackTarget::Mask => None,
    }
}

/// Half a turn in degrees: a ring drag's sweep is kept within one either way
const HALF_TURN: f32 = 180.0;

/// The smallest determinant of two screen steps (points² per world unit²) that still tells them apart: below it they run parallel on screen
const PARALLEL_DETERMINANT: f32 = 1e-6;

/// The smallest cosine between a view ray and a plane's normal for the ray to meet the plane: nearer edge on, the hit runs off far away
pub(crate) const EDGE_ON_FACING: f32 = 1e-4;

/// The smallest length a direction spans on screen to point somewhere (points): shorter, it points at the camera
pub(crate) const MIN_SCREEN_SPAN: f32 = 1.0;

/// A ring seen edge-on reads as a line until its foreshortened radius clears its stroke.
// PLAN: the sheet lists `ring_open` among what `handles()` replaces, but it decides in `of` whether a ring is shown at all (both gizmos read it), so it stays the one place of that rule
pub(crate) fn ring_open(app: &TextureCraftApp, rect: Rect, center: Pos2, axis: Vec3, radius_points: f32) -> bool {
    view_ray(app, rect, center).dir.dot(axis).abs() >= (SHAFT_WIDTH + SHAFT_HALO_EXTRA_WIDTH) / radius_points
}

/// Project a circle in the frame's plane with the requested screen reach in points
fn turn_ring(app: &TextureCraftApp, rect: Rect, center: Pos2, origin: Vec3, across: Vec3, up: Vec3, radius_points: f32) -> Option<[Pos2; TURN_RING_POINTS]> {
    const RING_SEGMENTS: usize = TURN_RING_POINTS - 1;

    let view_projection = app.session.camera.view_proj(rect.width() / rect.height().max(1.0));
    let center_clip = view_projection * origin.extend(1.0);
    let center_ndc = center_clip / center_clip.w;
    let half_size = rect.size() * 0.5;

    // The z component tracks how the perspective divisor changes per world unit
    let screen_step = |axis: Vec3| {
        let clip_step = (view_projection * axis.extend(0.0)) / center_clip.w;
        let ndc_numerator = clip_step - center_ndc * clip_step.w;
        Vec3::new(ndc_numerator.x * half_size.x, -ndc_numerator.y * half_size.y, clip_step.w)
    };
    let across_step = screen_step(across);
    let up_step = screen_step(up);
    let ring_steps: [Vec3; RING_SEGMENTS] = std::array::from_fn(|index| {
        let (sin, cos) = (index as f32 / RING_SEGMENTS as f32 * std::f32::consts::TAU).sin_cos();
        across_step * cos + up_step * sin
    });

    // Solve radius * length(xy) / (1 + radius * z) <= radius_points for every sample
    let limiting_growth = ring_steps.iter().map(|step| step.truncate().length() - radius_points * step.z).fold(0.0, f32::max);
    if !limiting_growth.is_finite() || limiting_growth <= f32::EPSILON {
        return None;
    }

    let radius = radius_points / limiting_growth;
    let mut ring = [center; TURN_RING_POINTS];
    for (point, step) in ring.iter_mut().zip(ring_steps) {
        let depth = 1.0 + radius * step.z;
        if !depth.is_finite() || depth <= f32::EPSILON {
            return None;
        }

        *point += vec2(step.x, step.y) * (radius / depth);
    }

    ring[RING_SEGMENTS] = ring[0];

    Some(ring)
}

/// `delta` as a mix of screen steps `across_step` and `up_step` (None when they are parallel on screen)
fn solve(across_step: egui::Vec2, up_step: egui::Vec2, delta: egui::Vec2) -> Option<[f32; 2]> {
    let determinant = across_step.x * up_step.y - across_step.y * up_step.x;
    if determinant.abs() < PARALLEL_DETERMINANT {
        return None;
    }

    Some([(delta.x * up_step.y - delta.y * up_step.x) / determinant, (across_step.x * delta.y - across_step.y * delta.x) / determinant])
}

/// `value` rounded to the nearest multiple of `step`; a step of 0 (no snapping) leaves it as it is
fn to_step(value: f32, step: f32) -> f32 {
    if step > 0.0 { (value / step).round() * step } else { value }
}

/// Where a press grabs the centre square: the square grown by `GRAB` on every side
// PLAN: `distance_to_segment` goes with the hit tests it served: `HitShape::polyline_within` measures a shaft's, a ring's and a double arrow's reach
pub(crate) fn center_square(center: Pos2) -> HitShape {
    HitShape::Rect(Rect::from_center_size(center, egui::Vec2::splat(CENTER_SQUARE + 2.0 * GRAB)))
}

/// Where a press grabs the arrow from `center` to `tip`: within `GRAB` of its shaft or its head
pub(crate) fn arrow_shape(center: Pos2, tip: Pos2) -> HitShape {
    HitShape::polyline_within(vec![center, tip + (tip - center).normalized() * ARROW_HEAD], false, GRAB)
}

impl Gizmo for FrameGizmo {
    type Grab = FrameGrab;

    fn of(app: &TextureCraftApp, space: &CanvasSpace) -> Option<FrameGizmo> {
        FrameGizmo::shown(app, space)
    }

    fn handles(&self) -> Vec<(FrameGrab, HitShape, HitPriority)> {
        self.offered_handles()
    }

    fn same_projection(&self, other: &FrameGizmo) -> bool {
        self.layer == other.layer && self.effect == other.effect && self.warp.is_some() == other.warp.is_some()
    }

    /// The command and params a drag of `grab` from `from` to `to` runs; with Ctrl (Cmd) held a warp's moves and turns jump by the tool bar's grid and angle steps
    fn edit(&self, app: &TextureCraftApp, space: &CanvasSpace, grab: FrameGrab, from: Pos2, to: Pos2, mods: Mods) -> Option<(&'static str, Value)> {
        self.edit_on(app, space.view.rect, grab, from, to, snaps(mods))
    }

    fn cursor(&self, grab: FrameGrab, dragging: bool) -> CursorIcon {
        grab.cursor(dragging)
    }

    /// The frame put back as the drag found it: its placement, up, size, turn and offset (and a planar's reach), then a
    /// warp's corners. Nothing for an axis planar the drag placed: it had no frame to go back to
    fn restore(&self, _app: &TextureCraftApp) -> Vec<(&'static str, Value)> {
        if self.unplaced {
            return Vec::new();
        }
        let decal = &self.decal;
        let mut frame = json!({
            "position": decal.center,
            "normal": decal.normal,
            "up": decal.up,
            "size": decal.size,
            "rotation": decal.rotation,
            "offset": decal.offset,
        });
        // A warp reaches by its Projection Depth, which no handle moves; `depth` would set it from the frame's own
        if self.warp.is_none() {
            frame["depth"] = json!(decal.depth);
        }
        let mut edits = vec![("layer.decal.set", frame)];
        if let Some(corners) = self.warp {
            edits.push(("layer.fill.projection", json!({"warpCorners": corners})));
        }

        for (_, params) in &mut edits {
            params["layer"] = json!(self.layer.0);
            if let Some(effect) = self.effect {
                params["effect"] = json!(effect.0);
            }
        }
        edits
    }

    /// The dashed outline, the ring, the corner and edge dots, then the centre square with its axis arrows; `state_of` is each handle's own state from the pointer over it or dragging it
    fn paint(&self, draw: &Draw<'_>, style: &StyleCx<'_>, state_of: impl Fn(FrameGrab) -> StateSet) {
        let [first, second, third, fourth] = self.corners;
        dashed_outline(draw, style, &[first, second, third, fourth, first]);

        if let Some(ring) = &self.ring {
            paint_ring(draw, style, ring, axis_colors(style)[2], &state_of(FrameGrab::Turn));
        }

        for (index, corner) in self.corners.into_iter().enumerate() {
            let grab = if self.warp.is_some() { FrameGrab::Corner(index) } else { FrameGrab::Scale };
            handle_dot(draw, style, corner, &state_of(grab));
        }
        for (index, side) in self.sides.into_iter().enumerate().filter(|(index, _)| self.offers(FrameGrab::Side(*index))) {
            handle_dot(draw, style, side, &state_of(FrameGrab::Side(index)));
        }

        if self.offers(FrameGrab::Slide) {
            move_handles(draw, style, self.center, self.arrows, |axis| state_of(FrameGrab::Axis(axis)), &state_of(FrameGrab::Slide));
        }
    }
}

/// Whether a drag with `mods` held snaps to the tool bar's steps: Ctrl, or Cmd on macOS
fn snaps(mods: Mods) -> bool {
    mods.cmd || mods.ctrl
}

/// The theme's data colours the X, Y and Z directions are drawn in
pub(crate) fn axis_colors(style: &StyleCx<'_>) -> [StyleColor; 3] {
    let data = &style.tokens.color.data;
    [data.red, data.green, data.blue].map(|color| style.color(color))
}

/// Whether a handle in `state` is under the pointer or pressed: the arena's own hover and press, not a second record of them
pub(crate) fn is_lit(state: &StateSet) -> bool {
    state.state != State::Rest
}

/// The colour of a shaft or ring in `color`: the accent's hover colour while its handle is lit
fn lit_color(style: &StyleCx<'_>, color: StyleColor, state: &StateSet) -> StyleColor {
    if is_lit(state) { style.color(style.tokens.color.accent.indicator_hover) } else { color }
}

/// A turn ring through `ring` in `color` (lit: the accent) over the overlay halo, so it reads on any model
pub(crate) fn paint_ring(draw: &Draw<'_>, style: &StyleCx<'_>, ring: &[Pos2], color: StyleColor, state: &StateSet) {
    let path = PaintShape::Path(ring.to_vec());
    draw.stroke(&path, DataWidth::points(SHAFT_WIDTH + SHAFT_HALO_EXTRA_WIDTH), style.color(style.tokens.color.overlay.halo));
    draw.stroke(&path, DataWidth::points(SHAFT_WIDTH), lit_color(style, color, state));
}

/// The centre square with its X/Y/Z arrows to `arrows`, each in its axis colour (lit: the accent), shafts and heads over the overlay halo like the symmetry manipulator's
pub(crate) fn move_handles(
    draw: &Draw<'_>,
    style: &StyleCx<'_>,
    center: Pos2,
    arrows: [Option<Pos2>; 3],
    arrow_state: impl Fn(usize) -> StateSet,
    square: &StateSet,
) {
    let colors = axis_colors(style);
    let overlay = &style.tokens.color.overlay;
    for (axis, tip) in arrows.into_iter().enumerate() {
        let Some(tip) = tip else { continue };

        let color = lit_color(style, colors[axis], &arrow_state(axis));
        let direction = (tip - center).normalized();
        let side = direction.rot90() * ARROW_HEAD * ARROW_HEAD_HALF_WIDTH;
        let shaft = PaintShape::Path(vec![center + direction * CENTER_SQUARE * 0.5, tip]);
        draw.stroke(&shaft, DataWidth::points(SHAFT_WIDTH + SHAFT_HALO_EXTRA_WIDTH), style.color(overlay.halo));
        draw.stroke(&shaft, DataWidth::points(SHAFT_WIDTH), color);
        let head = PaintShape::Polygon(vec![tip + direction * ARROW_HEAD, tip + side, tip - side]);
        draw.fill(&head, color);
        draw.stroke(&head, StrokeWidth::Thin, style.color(overlay.handle_stroke));
    }
    draw.handle(&style.handle(), HandleShape::Square, center, square);
}

/// A gizmo's dashed outline through `points`: light dashes (the pointer's colour, `overlay.cursor`, which the theme pins
/// apart from the accent) over the overlay halo, so it reads on any model, as the outline was before the move to
/// craft-libs
pub(crate) fn dashed_outline(draw: &Draw<'_>, style: &StyleCx<'_>, points: &[Pos2]) {
    const DASH_LENGTH_POINTS: f32 = 6.0;
    const GAP_LENGTH_POINTS: f32 = 4.0;

    let overlay = &style.tokens.color.overlay;
    let pattern = Dashes::new(DASH_LENGTH_POINTS, GAP_LENGTH_POINTS);

    draw.dashed(points, pattern, StrokeWidth::Thick, style.color(overlay.halo));
    draw.dashed(points, pattern, StrokeWidth::Thin, style.color(overlay.cursor));
}

/// An arrow head's half width, as a share of its length
const ARROW_HEAD_HALF_WIDTH: f32 = 0.45;

/// A round handle dot at `at` in the theme's handle look and the handle's own `state`
pub(crate) fn handle_dot(draw: &Draw<'_>, style: &StyleCx<'_>, at: Pos2, state: &StateSet) {
    draw.handle(&style.handle(), HandleShape::Circle, at, state);
}

/// The handle of `gizmo` a press at `at` takes: the arena's own resolve rule over the handles it registers, the one winner rule the hit tests and the mode tests both read
#[cfg(test)]
pub(crate) fn grab_at<G: Gizmo>(gizmo: &G, at: Pos2) -> Option<G::Grab> {
    use craft::behavior::{ResolveFor, Sense, Shape, resolve};

    let handles = gizmo.handles();
    let shapes: Vec<Shape<usize>> =
        handles.iter().enumerate().map(|(index, (_, shape, rank))| Shape::new(shape.clone(), Sense::PRESS, index, None, *rank, 0)).collect();
    let winner = resolve(&shapes, at, ResolveFor::Press)?;
    handles.get(winner.owner).map(|(grab, ..)| *grab)
}

#[cfg(test)]
pub(crate) mod tests {
    use egui::{Modifiers, PointerButton, Pos2, vec2};
    use egui_kittest::kittest::Queryable;
    use serde_json::json;
    use texturecraft_engine::Session;
    use texturecraft_engine::core::{LayerId, LayerKind, Projection};

    use super::*;

    pub(crate) use super::grab_at;

    /// The test window: big enough that the docked panels leave the 3D view room for the ball with every gizmo handle round it
    const TEST_WINDOW: egui::Vec2 = vec2(1600.0, 960.0);

    /// The ball in a new project, its first frames run; with `render` the views render through wgpu
    pub(crate) fn ball_app(render: bool) -> egui_kittest::Harness<'static, TextureCraftApp> {
        let session = Session::new_project("Gizmo", texturecraft_engine::geom::primitives::sphere(1.0, 48, 24), "builtin:sphere", None, 128).unwrap();
        let builder = egui_kittest::Harness::builder().with_size(TEST_WINDOW);
        let builder = if render { builder.wgpu() } else { builder };
        let mut harness = builder.with_context_setup(crate::framework::install_headless).build_eframe(|context| TextureCraftApp::new(context, session));
        harness.run_steps(4);
        harness
    }

    /// A warp's gizmo in `mode`, as the tool bar's buttons set it (a planar's has no modes)
    pub(crate) fn show_handles(harness: &mut egui_kittest::Harness<'_, TextureCraftApp>, mode: GizmoMode) {
        harness.state_mut().ui.warp_toolbar.mode = mode;
        harness.run_steps(2);
    }

    /// The ball with a selected fill layer projecting `projection`
    pub(crate) fn fill_app(projection: &str) -> (egui_kittest::Harness<'static, TextureCraftApp>, LayerId) {
        fill_app_with(json!({"projection": projection}))
    }

    /// The ball with a selected fill layer set up by `fields` of layer.fill.projection
    pub(crate) fn fill_app_with(fields: serde_json::Value) -> (egui_kittest::Harness<'static, TextureCraftApp>, LayerId) {
        fill_app_rendered(fields, false)
    }

    /// As [`fill_app_with`]; with `render` the views render through wgpu
    pub(crate) fn fill_app_rendered(mut fields: serde_json::Value, render: bool) -> (egui_kittest::Harness<'static, TextureCraftApp>, LayerId) {
        let mut harness = ball_app(render);
        let layer = harness.state_mut().run("layer.add.fill", json!({})).unwrap()["layer"].as_u64().unwrap();
        fields["layer"] = json!(layer);
        harness.state_mut().run("layer.fill.projection", fields).unwrap();
        harness.run_steps(2);
        (harness, LayerId(layer))
    }

    pub(crate) fn projection(harness: &egui_kittest::Harness<'_, TextureCraftApp>, layer: LayerId) -> Projection {
        match &harness.state().session.doc.project.layer(layer).unwrap().kind {
            LayerKind::Fill(fill) => fill.projection.clone(),
            _ => panic!("a fill layer"),
        }
    }

    /// A primary-button drag from `from` to `to` over a few frames, with `modifiers` held
    pub(crate) fn drag(harness: &mut egui_kittest::Harness<'_, TextureCraftApp>, from: Pos2, to: Pos2, modifiers: Modifiers) {
        press_and_move(harness, from, to, modifiers);
        harness.event_modifiers(egui::Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers }, modifiers);
        harness.run_steps(2);
    }

    /// The press and moves of [`drag`], the button still down at `to`
    pub(crate) fn press_and_move(harness: &mut egui_kittest::Harness<'_, TextureCraftApp>, from: Pos2, to: Pos2, modifiers: Modifiers) {
        harness.event_modifiers(egui::Event::PointerMoved(from), modifiers);
        harness.event_modifiers(egui::Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers }, modifiers);
        harness.run_steps(2);
        for step in 1..=4 {
            harness.event_modifiers(egui::Event::PointerMoved(from.lerp(to, step as f32 / 4.0)), modifiers);
            harness.run_steps(1);
        }
    }

    /// Whether a gizmo handle is held: the 3D canvas's controls hold a press
    pub(crate) fn frame_dragging(harness: &egui_kittest::Harness<'_, TextureCraftApp>) -> bool {
        let canvas = harness.state().scene_canvas.expect("the 3D view was shown");
        craft::ui::canvas::ToolHost::controls_pressing(&harness.ctx, canvas)
    }

    /// The space the 3D canvas was last shown in
    pub(crate) fn scene_space(harness: &egui_kittest::Harness<'_, TextureCraftApp>) -> CanvasSpace {
        harness.state().scene_space.expect("the 3D view was shown")
    }

    /// The colours the preview square's revision is read with: the same for every read, so only the projection and the held level change it
    // PLAN: the decision asks for `PreviewColors::of` of the harness's tokens, but the runtime keeps a context's resolved tokens private; any fixed colours keep the revision's relations
    fn preview_colors() -> crate::projection_preview::PreviewColors {
        crate::projection_preview::PreviewColors {
            field: egui::Color32::from_gray(38),
            text: egui::Color32::from_gray(222),
            accent: egui::Color32::from_rgb(64, 140, 230),
        }
    }

    /// A drag as a mouse sends it, one small move per frame; after each frame `check` looks at the app and (with `preview`) the 3D preview square must have re-rendered
    #[track_caller]
    pub(crate) fn drag_frames(
        harness: &mut egui_kittest::Harness<'_, TextureCraftApp>,
        layer: LayerId,
        from: Pos2,
        to: Pos2,
        modifiers: Modifiers,
        preview: bool,
        mut check: impl FnMut(&egui_kittest::Harness<'_, TextureCraftApp>),
    ) {
        harness.event_modifiers(egui::Event::PointerMoved(from), modifiers);
        harness.event_modifiers(egui::Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers }, modifiers);
        harness.run_steps(2);
        // The revision of the preview square's picture while the button is held, on the open mesh
        let revision = |harness: &egui_kittest::Harness<'_, TextureCraftApp>, shown: &Projection| {
            let app = harness.state();
            let bounds = app.viewport_mesh_bounds.get(&app.session.mesh);
            crate::projection_preview::square(shown, bounds, true, preview_colors()).map(|square| square.revision)
        };
        let mut was = projection(harness, layer);
        let mut shown = revision(&*harness, &was);
        let mut moved = 0;
        for step in 1..=6 {
            harness.event_modifiers(egui::Event::PointerMoved(from.lerp(to, step as f32 / 6.0)), modifiers);
            harness.step();
            let now = projection(harness, layer);

            // Until the pointer passes the drag threshold nothing moves
            if now == was {
                assert_eq!(moved, 0, "frame {step}: once started, every frame of the drag moves it");
                continue;
            }

            moved += 1;
            check(harness);
            let key = revision(&*harness, &now);
            assert!(!preview || key != shown, "frame {step}: the preview square renders again for the new values");
            (shown, was) = (key, now);
        }
        assert!(moved >= 4, "the drag moved it on {moved} frames");
        harness.event_modifiers(egui::Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers }, modifiers);
        harness.run_steps(2);
        check(harness);
    }

    /// The panel's X, Y and Z fields of a 3D projection settings row
    pub(crate) fn panel_xyz(harness: &egui_kittest::Harness<'_, TextureCraftApp>, row: &str) -> [f32; 3] {
        use egui_kittest::kittest::NodeT;
        ["X", "Y", "Z"].map(|tag| harness.get_by_label(&format!("{row} {tag}")).accesskit_node().numeric_value().unwrap() as f32)
    }

    /// The frame the 3D view shows
    pub(crate) fn gizmo(harness: &egui_kittest::Harness<'_, TextureCraftApp>) -> FrameGizmo {
        FrameGizmo::of(harness.state(), &scene_space(harness)).unwrap()
    }

    #[test]
    fn an_axis_planar_is_placed_on_its_first_drag_and_its_handles_move_size_and_stretch_it() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);

        // Repeating three times across the mesh, the frame is smaller than the ball
        let (mut harness, layer) = fill_app_with(json!({"projection": "planar", "scale": 3}));
        let axis = gizmo(&harness);

        assert!(matches!(projection(&harness, layer), Projection::Planar { placed: None, .. }), "a new planar projects along its axis");
        assert!(axis.warp.is_none() && axis.arrows.iter().all(Option::is_some), "a planar frame with its three arrows: {axis:?}");

        drag(&mut harness, axis.center, axis.center + vec2(30.0, 0.0), Modifiers::NONE);
        let Projection::Planar { placed: Some(slid), .. } = projection(&harness, layer) else { panic!("placed on the first drag") };
        assert!(slid.offset[0] > 0.0 && slid.offset[1].abs() < slid.offset[0] * 0.2, "the centre square slides it right: {slid:?}");
        assert_eq!(slid.size, axis.decal.size, "sliding keeps its size");
        assert_eq!(harness.state().session.history_labels().last().map(String::as_str), Some("Edit decal"));

        let steps = harness.state().session.history_labels().len();

        let placed = gizmo(&harness);
        drag(&mut harness, placed.sides[1], placed.center + (placed.sides[1] - placed.center) * 0.5, Modifiers::NONE);
        let Projection::Planar { placed: Some(stretched), .. } = projection(&harness, layer) else { panic!("still placed") };
        assert!(stretched.size[0] < slid.size[0] * 0.75 && stretched.size[1] == slid.size[1], "the right edge dot narrows it only: {stretched:?}");

        let narrowed = gizmo(&harness);
        drag(&mut harness, narrowed.corners[2], narrowed.center + (narrowed.corners[2] - narrowed.center) * 1.5, Modifiers::NONE);
        let Projection::Planar { placed: Some(scaled), .. } = projection(&harness, layer) else { panic!("still placed") };
        assert!(scaled.size[1] > stretched.size[1] * 1.2, "a corner scales it: {scaled:?}");
        assert_eq!(harness.state().session.history_labels().len(), steps + 2, "one undo step per drag");
    }

    #[test]
    fn warp_keys_change_the_live_handles_and_respect_the_current_projection() {
        let (mut harness, _) = fill_app("warp");
        let initial = harness.state().ui.warp_toolbar;
        harness.key_press(egui::Key::E);
        harness.run_steps(2);
        assert_eq!(harness.state().ui.warp_toolbar.mode, GizmoMode::Rotate);
        assert!(gizmo(&harness).tools.is_some_and(|tools| tools.mode == GizmoMode::Rotate));
        harness.key_press(egui::Key::Plus);
        harness.key_press(egui::Key::T);
        harness.run_steps(2);
        let changed = harness.state().ui.warp_toolbar;
        assert!(changed.manipulator_size > initial.manipulator_size);
        assert_ne!(changed.space, initial.space);
        harness.key_press(egui::Key::Q);
        harness.run_steps(2);
        assert!(!harness.state().session.doc.project.display.projection_gizmos);
        let (mut planar, _) = fill_app("planar");
        planar.key_press(egui::Key::E);
        planar.run_steps(2);
        assert_eq!(planar.state().ui.warp_toolbar.mode, initial.mode);
    }

    #[test]
    fn a_warp_corner_follows_the_pointer_on_the_frame_plane() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (mut harness, layer) = fill_app("warp");
        let warp = gizmo(&harness);

        assert_eq!(warp.warp, Some(Projection::FRAME_CORNERS));

        let to = warp.corners[1] + vec2(-40.0, 30.0);
        drag(&mut harness, warp.corners[1], to, Modifiers::NONE);
        let Projection::Warp { corners, frame, .. } = projection(&harness, layer) else { panic!("still a warp") };
        assert_eq!((frame, corners[0], corners[2], corners[3]), (warp.decal, [-0.5, 0.5], [0.5, -0.5], [-0.5, -0.5]), "only that corner moves");
        assert!(corners[1][0] < 0.45 && corners[1][1] < 0.45, "top right pulled in: {corners:?}");
        assert!(gizmo(&harness).corners[1].distance(to) < 1.5, "the corner sits under the pointer");
    }

    #[test]
    fn grabbing_the_side_of_a_warp_corner_does_not_snap_it_to_the_pointer() {
        let (mut harness, _) = fill_app("warp");
        let warp = gizmo(&harness);
        let corner = warp.corners[1];
        let press = corner + vec2(6.0, 2.0);
        let movement = vec2(-40.0, 30.0);

        assert_eq!(
            grab_at(&warp, press),
            Some(FrameGrab::Corner(1)),
            "a press beside the corner's centre is the corner's, not Place on surface's or the square's"
        );

        drag(&mut harness, press, press + movement, Modifiers::NONE);

        let moved = gizmo(&harness).corners[1];
        assert!(moved.distance(corner + movement) < 1.5, "the original grab offset is kept: {moved:?}");
    }

    /// A move that arrives in the same frame as the release still moves the corner: it ends under the pointer, not one step short
    #[test]
    fn a_move_in_the_release_frame_still_moves_the_corner() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (mut harness, _) = fill_app("warp");
        let warp = gizmo(&harness);
        let to = warp.corners[1] + vec2(-40.0, 30.0);
        press_and_move(&mut harness, warp.corners[1], warp.corners[1].lerp(to, 0.5), Modifiers::NONE);

        // Straight into the next frame's input: the harness's queued events would each get a frame of their own
        let release = egui::Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE };
        harness.input_mut().events.extend([egui::Event::PointerMoved(to), release]);
        harness.run_steps(2);

        assert!(gizmo(&harness).corners[1].distance(to) < 1.5, "the corner sits under the release point: {:?} {to:?}", gizmo(&harness).corners[1]);

        harness.event(egui::Event::PointerMoved(to + vec2(30.0, 20.0)));
        harness.run_steps(2);

        assert!(gizmo(&harness).corners[1].distance(to) < 1.5, "the release ended the drag: a later move leaves the corner");
    }

    /// The across and up arrows slide a frame on its own plane and the out arrow moves it along its normal, each following the pointer; one undo step per drag
    #[test]
    fn the_arrows_move_a_frame_along_its_directions() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (mut harness, layer) = fill_app("warp");
        let steps = harness.state().session.history_labels().len();
        let frame = |harness: &egui_kittest::Harness<'_, TextureCraftApp>| match projection(harness, layer) {
            Projection::Warp { frame, .. } => frame,
            other => panic!("still a warp: {other:?}"),
        };

        for axis in 0..3 {
            let start = gizmo(&harness);
            let tip = start.arrows[axis].unwrap_or_else(|| panic!("arrow {axis} shows"));
            let along = (tip - start.center).normalized();
            let before = frame(&harness);
            drag(&mut harness, tip, tip + along * 25.0, Modifiers::NONE);

            let moved = gizmo(&harness);

            assert!(
                (moved.center - start.center).dot(along) > 15.0,
                "arrow {axis}: the centre follows the pointer along it: {:?} -> {:?}",
                start.center,
                moved.center
            );
            assert_eq!(frame(&harness).normal, before.normal, "arrow {axis}: moving never turns the frame");

            // Across and up slide it on its own plane, out moves it along its normal
            let shift = moved.origin - start.origin;
            assert!(shift.normalize().dot(start.axes[axis]) > 0.99, "arrow {axis} moves it along its own direction: {shift:?}");
            assert_eq!(harness.state().session.history_labels().len(), steps + axis + 1, "arrow {axis}: one undo step per drag");
        }
    }

    /// The panel's Rotation turns a frame and its Scale sizes it, so the gizmo does both: the ring turns a planar or warp frame round its normal, following the pointer round the centre; a warp's edge dots size its frame as a planar's do
    #[test]
    fn the_ring_turns_a_frame_and_a_warps_edge_dots_size_it() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for kind in ["warp", "planar"] {
            let (mut harness, _) = fill_app(kind);
            show_handles(&mut harness, GizmoMode::Rotate);
            let start = gizmo(&harness);
            let ring = start.ring.unwrap_or_else(|| panic!("{kind}: a frame facing the camera shows its ring"));
            let on_ring = *ring
                .iter()
                .filter(|at| grab_at(&start, **at) == Some(FrameGrab::Turn))
                .max_by(|a, b| a.y.total_cmp(&b.y))
                .expect("a ring point clear of the other handles");
            let steps = harness.state().session.history_labels().len();
            let quarter = start.center + (on_ring - start.center).rot90();
            drag(&mut harness, on_ring, quarter, Modifiers::NONE);
            let turned = gizmo(&harness);
            let sweep = |from: egui::Vec2, to: egui::Vec2| (to.angle() - from.angle()).to_degrees();
            let pointer = sweep(on_ring - start.center, quarter - start.center);
            let corner = sweep(start.corners[1] - start.center, turned.corners[1] - turned.center);
            let off = (corner - pointer + 180.0).rem_euclid(360.0) - 180.0;

            assert!(off.abs() < 6.0, "{kind}: the frame turns a quarter with the pointer: corner {corner}°, pointer {pointer}°");
            assert!(turned.center.distance(start.center) < 1.0, "{kind}: round its centre");
            assert_eq!(harness.state().session.history_labels().len(), steps + 1, "{kind}: one undo step");
        }

        let (mut harness, layer) = fill_app("warp");
        show_handles(&mut harness, GizmoMode::Scale);
        let warp = gizmo(&harness);
        assert_eq!(grab_at(&warp, warp.sides[1]), Some(FrameGrab::Side(1)));

        drag(&mut harness, warp.sides[1], warp.center + (warp.sides[1] - warp.center) * 0.5, Modifiers::NONE);
        let Projection::Warp { frame, corners, .. } = projection(&harness, layer) else { panic!("still a warp") };
        assert!(frame.size[0] < warp.decal.size[0] * 0.75 && (frame.size[1] - warp.decal.size[1]).abs() < 1e-4, "the right edge dot narrows it: {frame:?}");
        assert_eq!(corners, Projection::FRAME_CORNERS, "its corners stay where they are on the frame");
    }

    /// The longest reach stays near the intended screen radius as the camera orbits.
    #[test]
    fn the_ring_keeps_its_screen_size_at_oblique_angles() {
        const MAX_RING_SHARE: f32 = 1.25;
        const MIN_RING_SHARE: f32 = 0.6;
        const ORBIT_DEGREES: [f32; 6] = [0.0, 40.0, 60.0, 75.0, 80.0, 84.0];
        const ZOOM_OUT_EXPONENT: f32 = 1.5;
        const MAX_FORESHORTENED_ACROSS_TO_UP_RATIO: f32 = 0.4;

        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for kind in ["planar", "warp"] {
            let (mut harness, _) = fill_app(kind);
            show_handles(&mut harness, GizmoMode::Rotate);
            let mut foreshortened_shown = false;

            // A distant view isolates the foreshortening
            harness.state_mut().session.camera.zoom(-ZOOM_OUT_EXPONENT);
            for degrees in ORBIT_DEGREES {
                harness.state_mut().session.camera.set_angles(degrees.to_radians(), 0.0);
                harness.run_steps(2);

                let shown = gizmo(&harness);
                let Some(ring) = shown.ring else { continue };
                let reach = ring.iter().map(|at| at.distance(shown.center)).fold(0.0, f32::max);
                let across_step = shown.steps[0].unwrap().length();
                let up_step = shown.steps[1].unwrap().length();

                assert!(
                    (TURN_RING * MIN_RING_SHARE..=TURN_RING * MAX_RING_SHARE).contains(&reach),
                    "{kind} orbited {degrees} degrees: the ring reaches {reach} points"
                );

                foreshortened_shown |= across_step < up_step * MAX_FORESHORTENED_ACROSS_TO_UP_RATIO;
            }

            assert!(foreshortened_shown, "{kind}: the ring was checked with the across direction foreshortened");
        }
    }

    #[test]
    fn an_oblique_warp_ring_opens_when_its_scaled_height_clears_the_stroke() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (mut harness, _) = fill_app("warp");
        show_handles(&mut harness, GizmoMode::Rotate);
        let camera = &mut harness.state_mut().session.camera;
        camera.ortho = true;
        camera.set_angles(87.0_f32.to_radians(), 0.0);
        let base_size = harness.state().ui.warp_toolbar.manipulator_size;

        harness.state_mut().ui.warp_toolbar.manipulator_size = base_size * 0.5;
        let small = gizmo(&harness);
        harness.state_mut().ui.warp_toolbar.manipulator_size = base_size * 2.0;
        let large = gizmo(&harness);

        assert!(small.ring.is_none(), "a ring narrower than its stroke stays hidden");
        let ring = large.ring.expect("the enlarged ring clears its stroke at the same angle");
        assert!(ring.iter().any(|point| grab_at(&large, *point) == Some(FrameGrab::Turn)), "the opened ring takes a press on it");
    }

    #[test]
    fn the_ring_keeps_its_screen_size_when_the_oblique_frame_is_turning_near_the_camera() {
        const FRAME_SIDE: f32 = 4.0;
        const LARGE_FRAME_SIDE: f32 = 5.0;
        const CAMERA_DISTANCE: f32 = 4.0;
        const ORBIT_DEGREES: f32 = 65.0;
        const EDGE_ON_ANGLE: f32 = std::f32::consts::FRAC_PI_2;
        const MIN_RING_SHARE: f32 = 0.75;
        const MAX_RING_SHARE: f32 = 1.25;

        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for kind in ["planar", "warp"] {
            let (mut harness, layer) = fill_app(kind);
            show_handles(&mut harness, GizmoMode::Rotate);
            let expected_radius = if kind == "warp" {
                harness.state_mut().ui.warp_toolbar.manipulator_size *= 2.0;
                TURN_RING * 2.0
            } else {
                TURN_RING
            };
            let camera = &mut harness.state_mut().session.camera;
            camera.distance = CAMERA_DISTANCE;
            camera.set_angles(ORBIT_DEGREES.to_radians(), 0.0);

            // Reverse the frame axes, then put a large frame's across step behind the camera
            for (rotation_degrees, side) in [(-45.0, FRAME_SIDE), (135.0, FRAME_SIDE), (0.0, LARGE_FRAME_SIDE)] {
                let size = [side; 2];
                harness.state_mut().run("layer.decal.set", json!({"layer": layer.0, "size": size, "rotation": rotation_degrees})).unwrap();
                harness.run_steps(2);

                let shown = gizmo(&harness);
                let ring = shown.ring.unwrap_or_else(|| panic!("{kind} turned {rotation_degrees} degrees: the oblique ring should show"));
                let reach = ring.iter().map(|point| point.distance(shown.center)).fold(0.0, f32::max);

                assert!(
                    (expected_radius * MIN_RING_SHARE..=expected_radius * MAX_RING_SHARE).contains(&reach),
                    "{kind} turned {rotation_degrees} degrees: the ring reaches {reach} points"
                );
            }

            harness.state_mut().session.camera.set_angles(EDGE_ON_ANGLE, 0.0);
            harness.run_steps(2);

            assert!(gizmo(&harness).ring.is_none(), "{kind}: hide the ring when the frame is edge-on");
        }
    }

    /// Losing the focus mid-drag (Alt+Tab) ends a frame drag as a release does: one undo step, and moves after it (egui still has the button down) leave the frame alone
    #[test]
    fn losing_the_window_focus_ends_a_frame_drag() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (mut harness, layer) = fill_app("planar");
        let steps = harness.state().session.history_labels().len();
        let center = gizmo(&harness).center;
        let to = center + vec2(40.0, 0.0);
        press_and_move(&mut harness, center, to, Modifiers::NONE);

        assert!(frame_dragging(&harness), "the centre square is held");

        harness.event(egui::Event::WindowFocused(false));
        harness.run_steps(1);
        let left = projection(&harness, layer);
        assert!(!frame_dragging(&harness), "the focus loss ends the drag");
        assert_eq!(harness.state().session.history_labels().len(), steps + 1, "as one undo step");

        for step in 1..=3 {
            harness.event(egui::Event::PointerMoved(to + vec2(20.0, 10.0) * step as f32));
            harness.run_steps(1);
        }

        assert_eq!(projection(&harness, layer), left, "moves after it leave the frame where it was");

        harness.event(egui::Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
        harness.run_steps(2);

        assert_eq!(harness.state().session.history_labels().len(), steps + 1, "and add no step");
    }

    /// Alt pressed mid-drag ends the frame drag where it is, its edits kept as one undo step, and hands the rest of the press to the camera: the press turns the view and moves the frame no further
    #[test]
    fn alt_mid_drag_ends_a_frame_drag() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (mut harness, layer) = fill_app("planar");
        let steps = harness.state().session.history_labels().len();
        let center = gizmo(&harness).center;
        let to = center + vec2(40.0, 0.0);
        let before = projection(&harness, layer);
        press_and_move(&mut harness, center, to, Modifiers::NONE);
        let slid = projection(&harness, layer);

        assert_ne!(slid, before, "the drag moved the frame before Alt");

        // Alt stays down: the camera takes the press over one pass after the gizmo lets it go
        harness.event(egui::Event::ModifiersChanged(Modifiers::ALT));
        harness.event(egui::Event::PointerMoved(to + vec2(20.0, 0.0)));
        harness.run_steps(1);

        assert_eq!(projection(&harness, layer), slid, "the Alt pass moves no projection");

        let camera = harness.state().session.camera;
        for step in 2..=5 {
            harness.event(egui::Event::PointerMoved(to + vec2(20.0, 5.0) * step as f32));
            harness.run_steps(1);
        }

        assert_ne!(harness.state().session.camera, camera, "the rest of the press turns the camera");
        assert_eq!(projection(&harness, layer), slid, "and leaves the frame where the drag left it");

        let end = to + vec2(20.0, 5.0) * 5.0;
        harness.event(egui::Event::PointerButton { pos: end, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::ALT });
        harness.event(egui::Event::ModifiersChanged(Modifiers::NONE));
        harness.run_steps(2);

        assert_eq!(harness.state().session.history_labels().len(), steps + 1, "the drag's edits stay as one undo step");
    }
    /// The rest of a drag held at `from`: moves to `to` over a few frames and lets go there
    fn move_and_let_go(harness: &mut egui_kittest::Harness<'_, TextureCraftApp>, from: Pos2, to: Pos2) {
        for step in 1..=4 {
            harness.event(egui::Event::PointerMoved(from.lerp(to, step as f32 / 4.0)));
            harness.run_steps(1);
        }
        harness.event(egui::Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
        harness.run_steps(2);
    }

    #[test]
    fn a_place_drag_ends_if_the_project_or_projection_is_replaced() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for replace_project in [true, false] {
            let (mut harness, layer) = fill_app("warp");
            show_handles(&mut harness, GizmoMode::PlaceOnSurface);
            let center = gizmo(&harness).center;
            let held = center + vec2(24.0, 8.0);
            press_and_move(&mut harness, center, held, Modifiers::NONE);

            let next_kind = if replace_project {
                harness.state_mut().run("project.new", json!({"mesh": "sphere", "resolution": 128})).unwrap();
                let new_layer = harness.state_mut().run("layer.add.fill", json!({})).unwrap();
                assert_eq!(new_layer["layer"], layer.0, "the new project reuses the local layer ID");
                "warp"
            } else {
                "planar"
            };
            harness.state_mut().run("layer.fill.projection", json!({"layer": layer.0, "projection": next_kind})).unwrap();
            let before = projection(&harness, layer);
            let steps = harness.state().session.history_labels().len();

            harness.event(egui::Event::PointerMoved(held + vec2(8.0, 8.0)));
            harness.run_steps(2);

            assert_eq!(projection(&harness, layer), before, "the old drag must not move the replacement {next_kind}");
            assert_eq!(harness.state().session.history_labels().len(), steps);

            // PLAN: the base also checked that the captured start gizmo is dropped while the button is held; the host's press slot (viewport-w11) holds it now and no test can reach it, so the release is checked to add nothing instead
            harness.event(egui::Event::PointerButton {
                pos: held + vec2(8.0, 8.0),
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            });
            harness.run_steps(2);

            assert_eq!(projection(&harness, layer), before, "the release leaves the replacement {next_kind} alone");
            assert_eq!(harness.state().session.history_labels().len(), steps, "and adds no step");
        }
    }

    /// A drag whose first edit changes nothing (its arrow pulled further past the offset limit) makes no undo step, so its later edits make the drag's own step instead of joining the edit before it
    #[test]
    fn a_drag_that_first_changes_nothing_keeps_its_own_undo_step() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (mut harness, layer) = fill_app("warp");

        // Offset the frame from the panels and back the camera up to expose its arrows
        harness.state_mut().run("layer.decal.set", json!({"layer": layer.0, "offset": [-100.0, 0.0]})).unwrap();
        harness.state_mut().session.camera.distance *= 3.0;
        harness.run_steps(2);
        let at_limit = projection(&harness, layer);
        let steps = harness.state().session.history_labels().len();
        let start = gizmo(&harness);
        let tip = start.arrows[0].expect("the across arrow shows");
        let inward = (tip - start.center).normalized();

        press_and_move(&mut harness, tip, tip - inward * 25.0, Modifiers::NONE);

        assert_eq!(projection(&harness, layer), at_limit, "past the limit the frame stays where it is");

        move_and_let_go(&mut harness, tip - inward * 25.0, tip + inward * 25.0);

        assert_ne!(projection(&harness, layer), at_limit, "back inside the frame moves");
        assert_eq!(harness.state().session.history_labels().len(), steps + 1, "the drag made its own undo step");

        harness.state_mut().session.undo().unwrap();

        assert_eq!(projection(&harness, layer), at_limit, "undo takes back the drag only");
    }

    /// An axis planar reading a pattern keeps its axis, so it shows no frame to drag; reading an image it shows one
    #[test]
    fn an_axis_planar_reading_a_pattern_has_no_frame() {
        let (mut harness, layer) = fill_app("planar");

        assert!(FrameGizmo::of(harness.state(), &scene_space(&harness)).is_some(), "a uniform fill places as its frame");

        harness.state_mut().run("layer.fill.set", json!({"layer": layer.0, "channel": "roughness", "procedural": "Checker"})).unwrap();
        harness.run_steps(2);

        assert!(FrameGizmo::of(harness.state(), &scene_space(&harness)).is_none(), "placing would move the pattern");
    }

    /// An Undo mid-drag cancels the drag and takes its step away: the frame is where the drag before it left it, and the cancelled drag's later moves and release add nothing
    #[test]
    fn undo_mid_drag_leaves_the_drag_before_its_own_step() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (mut harness, layer) = fill_app("warp");
        let center = gizmo(&harness).center;
        drag(&mut harness, center, center + vec2(30.0, 0.0), Modifiers::NONE);
        let first = projection(&harness, layer);
        let steps = harness.state().session.history_labels().len();

        let center = gizmo(&harness).center;
        press_and_move(&mut harness, center, center + vec2(0.0, 30.0), Modifiers::NONE);

        assert_ne!(projection(&harness, layer), first, "the second drag moved the frame");

        harness.key_press_modifiers(Modifiers::COMMAND, egui::Key::Z);
        harness.run_steps(1);

        assert_eq!(projection(&harness, layer), first, "Ctrl+Z undid the drag so far");

        move_and_let_go(&mut harness, center + vec2(0.0, 30.0), center + vec2(0.0, 40.0));

        assert_eq!(projection(&harness, layer), first, "the cancelled drag's later moves leave the frame where the first drag left it");
        assert_eq!(harness.state().session.history_labels().len(), steps, "and its release adds no step");
    }

    /// A click as a mouse sends it: move there, press, release
    fn click(harness: &mut egui_kittest::Harness<'_, TextureCraftApp>, at: Pos2) {
        harness.event(egui::Event::PointerMoved(at));
        harness.event(egui::Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
        harness.run_steps(1);
        harness.event(egui::Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
        harness.run_steps(2);
    }

    /// The Projection row's eye hides the gizmo: not drawn, a press on where its handle was moves nothing, and the eye brings it back
    #[test]
    fn the_projection_rows_eye_hides_and_shows_the_gizmo() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (mut harness, layer) = fill_app_with(json!({"projection": "planar", "scale": 3}));
        let shown = gizmo(&harness);
        let eye_on = |harness: &egui_kittest::Harness<'_, TextureCraftApp>| {
            egui_kittest::kittest::NodeT::accesskit_node(&harness.get_by_label("Show projection gizmos")).toggled() == Some(egui::accesskit::Toggled::True)
        };
        assert!(eye_on(&harness), "the eye is on while the gizmos show");
        let eye = harness.get_by_label("Show projection gizmos").rect();
        // The Projection row is its dropdown, which shows the planar kind as its value
        let dropdown = harness.get_by_role_and_label(egui::Role::ComboBox, "Projection");
        assert_eq!(egui_kittest::kittest::NodeT::accesskit_node(&dropdown).value().as_deref(), Some("Planar projection"));
        let projection_row = dropdown.rect();

        assert!(eye.left() > projection_row.right() && (eye.center().y - projection_row.center().y).abs() < 0.5, "the eye ends the Projection row");

        click(&mut harness, eye.center());

        assert!(!harness.state().session.doc.project.display.projection_gizmos, "the eye hides the gizmos");
        assert!(!eye_on(&harness), "and is off while they are hidden");
        assert!(
            crate::projection_gizmo::shown_gizmo::ShownGizmo::of(harness.state(), &scene_space(&harness)).is_none(),
            "the 3D view has no frame to draw or grab"
        );

        let before = projection(&harness, layer);
        drag(&mut harness, shown.center, shown.center + vec2(30.0, 0.0), Modifiers::NONE);

        assert_eq!(projection(&harness, layer), before, "a drag where the centre square was moves nothing");

        let eye = harness.get_by_label("Show projection gizmos").rect();
        click(&mut harness, eye.center());

        assert!(harness.state().session.doc.project.display.projection_gizmos, "the eye shows them again");

        drag(&mut harness, shown.center, shown.center + vec2(30.0, 0.0), Modifiers::NONE);

        assert_ne!(projection(&harness, layer), before, "shown, the centre square slides it again");

        // A UV projection has no gizmo: its row keeps the whole width for the dropdown
        harness.state_mut().run("layer.fill.projection", json!({"layer": layer.0, "projection": "uv"})).unwrap();
        harness.run_steps(2);

        assert!(harness.query_by_label("Show projection gizmos").is_none(), "no eye without a gizmo");
    }

    #[test]
    fn round_projections_have_no_frame() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for projection in ["uv", "triplanar", "spherical", "cylindrical"] {
            let (harness, _) = fill_app(projection);

            assert!(FrameGizmo::of(harness.state(), &scene_space(&harness)).is_none(), "{projection}");
        }
    }

    /// A selected mask decal on the ball, with another texture set available for selection tests
    fn decal_frame_app() -> egui_kittest::Harness<'static, TextureCraftApp> {
        let session =
            Session::new_project("Decal selection", texturecraft_engine::geom::primitives::material_ball().unwrap(), "builtin:material_ball", None, 256)
                .unwrap();
        let mut harness = egui_kittest::Harness::builder()
            .with_size(TEST_WINDOW)
            .with_context_setup(crate::framework::install_headless)
            .build_eframe(|context| TextureCraftApp::new(context, session));
        harness.run_steps(4);
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(4, 4, image::Rgba([255, 255, 255, 255])).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let image = harness.state_mut().session.import_resource_bytes("decal.png", png).unwrap();
        harness.state_mut().run("layer.add.decal", json!({"image": image, "channel": "mask", "size": 0.5})).unwrap();
        harness.run_steps(2);
        assert_eq!(harness.state().session.ts(), 0);
        assert!(FrameGizmo::of(harness.state(), &scene_space(&harness)).is_some());
        harness
    }

    /// Move a primary-button drag through enough frames to reach the viewport's decal handles
    fn drag_decal_handle(harness: &mut egui_kittest::Harness<'_, TextureCraftApp>, from: Pos2, to: Pos2) {
        let modifiers = Modifiers::NONE;
        harness.hover_at(from);
        harness.event(egui::Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers });
        harness.run_steps(2);
        for step in 1..=4 {
            harness.hover_at(from.lerp(to, step as f32 / 4.0));
            harness.run_steps(1);
        }
        harness.event(egui::Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers });
        harness.run_steps(2);
    }

    #[test]
    fn decal_frame_rejects_a_stale_effect_after_failed_layer_selection() {
        // Hold the language lock while drawing the harness
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        use texturecraft_engine::{StackTarget, execute};

        for texture_set in [0, 1] {
            let mut harness = decal_frame_app();
            let original = gizmo(&harness);
            let effect = original.effect.unwrap();
            let session = &mut harness.state_mut().session;
            execute(session, "textureSet.select", &json!({"ts": texture_set})).unwrap();
            let other = execute(session, "layer.add.paint", &json!({"name": "Other layer"})).unwrap()["layer"].clone();
            execute(session, "layer.select", &json!({"layer": original.layer.0, "target": effect.0})).unwrap();

            let selected = execute(session, "layer.select", &json!({"layer": other, "target": effect.0}));

            assert!(selected.is_err());
            assert_eq!(session.ts(), texture_set);
            assert_eq!(session.selected_layer().unwrap().0, other.as_u64().unwrap());
            assert_eq!(session.target, StackTarget::Effect(effect), "the failed selection leaves the previous effect target");
            assert!(FrameGizmo::of(harness.state(), &scene_space(&harness)).is_none(), "a stale effect must not show a decal frame");

            drag_decal_handle(&mut harness, original.corners[1], original.center + (original.corners[1] - original.center) * 1.5);
            drag_decal_handle(&mut harness, original.center, original.center + vec2(40.0, 0.0));

            let effect = &harness.state().session.doc.project.effect(effect).unwrap().1.kind;

            assert!(matches!(effect, EffectKind::Fill { projection: Projection::Planar { placed: Some(decal), .. }, .. } if *decal == original.decal));
        }
    }

    #[test]
    fn decal_frame_keeps_an_instances_inherited_mask_effect_editable() {
        // Hold the language lock while drawing the harness
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        use texturecraft_engine::execute;

        let mut harness = decal_frame_app();
        let original = gizmo(&harness);
        let effect = original.effect.unwrap();
        let session = &mut harness.state_mut().session;
        let instance = execute(session, "layer.instance", &json!({"layer": original.layer.0, "ts": 1})).unwrap()["layer"].clone();

        // The source effect is a valid inherited target when selection changes to its instance
        execute(session, "layer.select", &json!({"layer": instance, "target": effect.0})).unwrap();
        assert_eq!(session.target, texturecraft_engine::StackTarget::Effect(effect));

        assert_eq!(session.ts(), 1);
        assert_eq!(session.selected_layer().unwrap().0, instance.as_u64().unwrap());

        let inherited = gizmo(&harness);

        assert_eq!((inherited.layer, inherited.effect, inherited.decal), (original.layer, original.effect, original.decal));

        drag_decal_handle(&mut harness, inherited.corners[1], inherited.center + (inherited.corners[1] - inherited.center) * 1.5);

        let edited = gizmo(&harness);

        assert!(edited.decal.size[0] > original.decal.size[0], "scaling an inherited decal edits its source");
    }

    #[test]
    fn decal_frame_rejects_a_source_mask_overridden_by_the_selected_instance() {
        // Hold the language lock while drawing the harness
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        use texturecraft_engine::execute;

        let mut harness = decal_frame_app();
        let original = gizmo(&harness);
        let effect = original.effect.unwrap();
        let session = &mut harness.state_mut().session;
        let instance = execute(session, "layer.instance", &json!({"layer": original.layer.0, "ts": 1})).unwrap()["layer"].clone();
        execute(session, "mask.add.black", &json!({"layer": instance})).unwrap();
        execute(session, "layer.select", &json!({"layer": original.layer.0, "target": effect.0})).unwrap();

        assert!(execute(session, "layer.select", &json!({"layer": instance, "target": effect.0})).is_err());

        assert!(FrameGizmo::of(harness.state(), &scene_space(&harness)).is_none(), "an override hides the source's mask decal");
    }

    /// The panel's 3D projection settings show the frame the gizmo drags (its centre, turn and size), and the preview square follows, every frame of every drag: resize, stretch, slide, turn, a warp's slide and corners; one undo step per drag
    #[test]
    fn the_panel_and_its_preview_follow_every_frame_of_a_frame_drag() {
        // Dolly exponent stepping the camera back before the corner drag
        const CORNER_ZOOM_OUT: f32 = 0.4;

        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        use texturecraft_engine::compose::frame_placement::placement;

        let check = |layer: LayerId| {
            move |harness: &egui_kittest::Harness<'_, TextureCraftApp>| {
                let Some(shown) = placement(&projection(harness, layer), harness.state().session.mesh.bounds()) else { panic!("placed on its first drag") };
                for (row, value) in [("Offset", shown.offset), ("Rotation", shown.rotation), ("Scale", shown.scale)] {
                    let field = panel_xyz(harness, row);
                    for axis in 0..3 {
                        assert!((field[axis] - value[axis]).abs() < 1e-3, "the panel's {row} shows the frame's {value:?}, not {field:?}");
                    }
                }
            }
        };

        let (mut harness, layer) = fill_app("planar");
        let steps = harness.state().session.history_labels().len();
        let center = gizmo(&harness).center;
        drag_frames(&mut harness, layer, center, center + vec2(30.0, -10.0), Modifiers::NONE, true, check(layer));
        let slid = placement(&projection(&harness, layer), harness.state().session.mesh.bounds()).unwrap();

        // The bottom edge dot and a corner inside the view (the frame starts bigger than the model). The top edge dot
        // lies under the view header's picker, which takes a press drawn over a handle.
        let side = gizmo(&harness);
        drag_frames(&mut harness, layer, side.sides[2], side.center + (side.sides[2] - side.center) * 0.5, Modifiers::NONE, true, check(layer));
        let narrowed = placement(&projection(&harness, layer), harness.state().session.mesh.bounds()).unwrap();

        assert!(narrowed.scale[1] < slid.scale[1] * 0.75 && (narrowed.scale[0] - slid.scale[0]).abs() < 1e-4, "{slid:?} -> {narrowed:?}");

        // The view steps back so a corner shows beside the panels
        harness.state_mut().session.camera.zoom(-CORNER_ZOOM_OUT);
        harness.run_steps(2);
        let corner = gizmo(&harness);
        let view = harness.state().viewport_rect.shrink(10.0);
        let inside = *corner.corners.iter().find(|at| view.contains(**at)).expect("a corner in the view");
        drag_frames(&mut harness, layer, inside, corner.center + (inside - corner.center) * 0.6, Modifiers::NONE, true, check(layer));
        let scaled = placement(&projection(&harness, layer), harness.state().session.mesh.bounds()).unwrap();

        assert!(scaled.scale[1] < narrowed.scale[1] * 0.8 && scaled.scale[0] < narrowed.scale[0] * 0.8, "a corner scales it: {scaled:?}");

        // Move on model held with Shift turns the frame round its normal
        let before = placement(&projection(&harness, layer), harness.state().session.mesh.bounds()).unwrap();
        let button = harness.get_by_label("Move on model").rect().center();
        drag_frames(&mut harness, layer, button, button + vec2(-60.0, 0.0), Modifiers::SHIFT, true, check(layer));
        let turned = placement(&projection(&harness, layer), harness.state().session.mesh.bounds()).unwrap();

        assert!((turned.rotation[2] - before.rotation[2]).abs() > 10.0, "turned: {before:?} -> {turned:?}");
        assert_eq!(harness.state().session.history_labels().len(), steps + 4, "one undo step per drag");

        let (mut harness, layer) = fill_app("warp");
        let warp = gizmo(&harness);
        drag_frames(&mut harness, layer, warp.center, warp.center + vec2(30.0, 25.0), Modifiers::NONE, false, check(layer));
        let warp = gizmo(&harness);
        drag_frames(&mut harness, layer, warp.corners[0], warp.corners[0] + vec2(-25.0, -15.0), Modifiers::NONE, false, check(layer));
        let Projection::Warp { corners, .. } = projection(&harness, layer) else { panic!("a warp") };
        assert_ne!(corners[0], Projection::FRAME_CORNERS[0], "the corner was pulled");
    }
}
