//! What the 3D view draws for symmetry: the plane or axis, where they meet the mesh and the manipulator

use craft::ui::primitives::{DataWidth, Draw, PaintShape};
use craft::ui::style::{DataChannel, DataColor};
use egui::{Color32, Pos2, Rect};
use texturecraft_engine::geom::glam::Vec3;
use texturecraft_render::OverlayQuad;

use super::ribbons::Ribbons;
use super::shown;
use super::symmetry_drag::SymmetryHandles;
use super::symmetry_manipulator::SymmetryManipulator;
use super::symmetry_manipulator_arrow::SymmetryManipulatorArrow;
use crate::TextureCraftApp;
use crate::theme::{SHAFT_HALO, SHAFT_HALO_EXTRA_WIDTH, SHAFT_WIDTH};

/// The plane reaches this far past the mesh, as a fraction of its size
const PLANE_MARGIN: f32 = 0.05;
const PLANE_OPACITY: f32 = 0.18;

/// The radial axis line's width (points) and opacity
const AXIS_WIDTH: f32 = 1.5;
const AXIS_OPACITY: f32 = 0.85;

/// The intersection line's opacity
const LINE_OPACITY: f32 = 0.9;

/// A point counts as visible when nothing is in front of it by more than this fraction of the mesh diagonal
pub(crate) const VISIBILITY_TOLERANCE: f32 = 2e-3;

/// Width of the cut line and radius of the radial axis points (points)
const INTERSECTION_WIDTH: f32 = 1.5;
const INTERSECTION_POINT_RADIUS: f32 = 3.0;

/// Faces around a cone
const CONE_SEGMENTS: usize = 20;

/// Cone faces facing the camera more than this (cosine) are tinted toward white, the others toward black
const CONE_LIT_FROM: f32 = 0.55;

/// How strongly the cone faces' tint follows their facing, toward white and toward black
const CONE_LIGHTEN: f32 = 0.9;
const CONE_DARKEN: f32 = 0.8;

/// The center: a small disc in the arrows' material, its rim shaded and its middle lit like the cones
const CENTER_RADIUS: f32 = 4.0;
const CENTER_LIT_RADIUS: f32 = 0.6;
const CENTER_SHADE: f32 = 0.3;
const CENTER_LIGHT: f32 = 0.25;

/// The radial square at rest and the opacity of its accent fill when active
const SQUARE_EDGE_WIDTH: f32 = 1.3;
const SQUARE_FILL: Color32 = Color32::from_rgba_premultiplied(40, 40, 40, 40);
const SQUARE_EDGE: Color32 = Color32::from_rgba_premultiplied(190, 190, 190, 190);
const SQUARE_ACTIVE_OPACITY: f32 = 0.45;

/// The data channels that tint the X, Y and Z handles
const AXIS_CHANNELS: [DataChannel; 3] = [DataChannel::Red, DataChannel::Green, DataChannel::Blue];

/// `linear` RGB as a screen color with `alpha`
pub(super) fn color(linear: [f32; 3], alpha: u8) -> Color32 {
    let [r, g, b] = linear.map(|channel| (texturecraft_engine::texel::linear_to_srgb(channel.clamp(0.0, 1.0)) * 255.0 + 0.5) as u8);
    Color32::from_rgba_unmultiplied(r, g, b, alpha)
}

/// The planes, the axis and where the planes cut the mesh, drawn by the renderer: the mesh hides them pixel by pixel where it is in front
pub(crate) fn scene_overlay(app: &TextureCraftApp, rect: Rect) -> Vec<OverlayQuad> {
    if !shown(app) {
        return Vec::new();
    }

    let symmetry = app.session.tool.brush.symmetry;
    let display = app.ui.symmetry;
    let (lo, hi) = app.viewport_mesh_bounds.get(&app.session.mesh);
    let origin = symmetry.origin((lo + hi) * 0.5);
    let ribbon = Ribbons::new(app, rect);
    let mut quads = Vec::new();

    for (axis, on) in [symmetry.x, symmetry.y, symmetry.z].into_iter().enumerate() {
        if !on {
            continue;
        }

        if display.show_plane {
            let margin = (hi - lo) * PLANE_MARGIN;
            let (lo, hi) = (lo - margin, hi + margin);
            let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
            let corner = |at_u: f32, at_v: f32| {
                let mut point = origin;
                (point[u], point[v]) = (at_u, at_v);
                point
            };
            let corners = [corner(lo[u], lo[v]), corner(hi[u], lo[v]), corner(hi[u], hi[v]), corner(lo[u], hi[v])];
            quads.push(OverlayQuad { corners, color: display.color, opacity: PLANE_OPACITY });
        }
        if display.show_intersection {
            // The session keeps the cut at the plane's own offset, refreshed when the mesh or the offset changes
            let segments = app.session.symmetry_cut_lines(axis);
            quads.extend(segments.iter().map(|[from, to]| ribbon.quad(*from, *to, INTERSECTION_WIDTH, display.color, LINE_OPACITY)));
        }
    }

    if display.show_axis && symmetry.radial_mode() {
        let direction = symmetry.radial_axis();
        let reach = (hi - lo).length() * 0.5;
        quads.push(ribbon.quad(origin - direction * reach, origin + direction * reach, AXIS_WIDTH, display.color, AXIS_OPACITY));
    }

    quads
}

/// Whether `point` is on the mesh's surface where the camera sees it: in the air (a copy that missed the mesh) or hidden behind the mesh, it is not
pub(crate) fn on_visible_surface(app: &TextureCraftApp, rect: Rect, point: Vec3, tolerance: f32) -> bool {
    let camera = &app.session.camera;
    let aspect = rect.width() / rect.height().max(1.0);
    let Some(ndc) = camera.project(point, aspect) else { return false };

    let ray = camera.ray(ndc.truncate(), aspect);
    let distance = (point - ray.origin).dot(ray.dir);
    app.session.bvh.closest(ray.origin, ray.dir, f32::MAX).is_some_and(|hit| (hit.t - distance).abs() <= tolerance)
}

/// Over the 3D view `rect`: where the radial axis enters the mesh and the manipulator, the dragged handle in the accent.
/// The brush cursor's copies are the brush cursor's own
pub(crate) fn overlay(app: &TextureCraftApp, draw: &Draw, rect: Rect, handles: &SymmetryHandles) {
    if !shown(app) {
        return;
    }

    let symmetry = app.session.tool.brush.symmetry;
    let display = app.ui.symmetry;
    let (lo, hi) = app.viewport_mesh_bounds.get(&app.session.mesh);
    let origin = symmetry.origin((lo + hi) * 0.5);
    let diagonal = (hi - lo).length();
    let tolerance = diagonal * VISIBILITY_TOLERANCE;
    let line = DataColor::new(color(display.color, u8::MAX));

    draw.clipped(rect, |draw| {
        // The scene draws plane lines; show where either end of the radial axis enters the mesh
        if display.show_intersection && symmetry.radial_mode() {
            let axis = symmetry.radial_axis();
            let reach = diagonal;
            for (start, direction) in [(origin - axis * reach, axis), (origin + axis * reach, -axis)] {
                if let Some(hit) = app.session.bvh.closest(start, direction, reach * 2.0)
                    && let point = start + direction * hit.t
                    && on_visible_surface(app, rect, point, tolerance)
                    && let Some(at) = crate::viewport::project(app, rect, point)
                {
                    draw.data_fill(&PaintShape::Circle(at, INTERSECTION_POINT_RADIUS), line);
                }
            }
        }

        if let Some(manipulator) = SymmetryManipulator::of(app, rect) {
            draw_manipulator(app, draw, rect, &manipulator, handles);
        }
    });
}

/// The manipulator: the radial square, the arrows with their cones and the center; the accent where dragged
fn draw_manipulator(app: &TextureCraftApp, draw: &Draw, rect: Rect, manipulator: &SymmetryManipulator, handles: &SymmetryHandles) {
    // The framework theme has no view-scope accent (production used the accent's dark variant), so the theme accent lights the handle
    let accent = draw.role(|colors| colors.accent.indicator).egui();
    let highlighted = handles.drag.map(|drag| drag.axes).or(handles.hover).unwrap_or_default();
    let all_highlighted = manipulator.arrows.iter().all(|arrow| highlighted[arrow.axis]);
    let axis_color = |axis: usize| draw.data_channel(AXIS_CHANNELS[axis]);
    let tint = |axis: usize| if highlighted[axis] { accent } else { axis_color(axis) };

    if let Some(square) = manipulator.square {
        let fill = if all_highlighted { accent.gamma_multiply(SQUARE_ACTIVE_OPACITY) } else { SQUARE_FILL };
        let edge = if all_highlighted { accent } else { SQUARE_EDGE };
        let shape = PaintShape::Polygon(square.to_vec());
        draw.data_fill(&shape, DataColor::new(fill));
        draw.stroke(&shape, DataWidth::points(SQUARE_EDGE_WIDTH * manipulator.scale), DataColor::new(edge));
    }

    for arrow in &manipulator.arrows {
        let color = tint(arrow.axis);
        let shaft = PaintShape::Path(vec![arrow.start, arrow.base]);
        draw.stroke(&shaft, DataWidth::points((SHAFT_WIDTH + SHAFT_HALO_EXTRA_WIDTH) * manipulator.scale), DataColor::new(SHAFT_HALO));
        draw.stroke(&shaft, DataWidth::points(SHAFT_WIDTH * manipulator.scale), DataColor::new(color));
        cone(app, draw, rect, arrow, manipulator.world_per_point * super::symmetry_manipulator::CONE_RADIUS * manipulator.scale, color);
    }

    let center_color = if all_highlighted { accent } else { manipulator.arrows.first().map_or_else(|| axis_color(0), |arrow| axis_color(arrow.axis)) };
    let shade = DataColor::new(center_color.lerp_to_gamma(Color32::BLACK, CENTER_SHADE));
    let light = DataColor::new(center_color.lerp_to_gamma(Color32::WHITE, CENTER_LIGHT));
    draw.data_fill(&PaintShape::Circle(manipulator.center, CENTER_RADIUS * manipulator.scale), shade);
    draw.data_fill(&PaintShape::Circle(manipulator.center, CENTER_RADIUS * CENTER_LIT_RADIUS * manipulator.scale), light);
}

/// A flat-shaded 3D cone over `arrow`'s head: faces facing the camera lighter, painted back to front
fn cone(app: &TextureCraftApp, draw: &Draw, rect: Rect, arrow: &SymmetryManipulatorArrow, radius: f32, color: Color32) {
    let camera = &app.session.camera;
    let (eye, forward) = (camera.eye(), camera.forward());
    let side = arrow.direction.any_orthonormal_vector();
    let up = arrow.direction.cross(side);
    let rim: Vec<Vec3> = (0..CONE_SEGMENTS)
        .map(|segment| {
            let angle = segment as f32 / CONE_SEGMENTS as f32 * std::f32::consts::TAU;
            arrow.base_world + (side * angle.cos() + up * angle.sin()) * radius
        })
        .collect();

    // Each face: its corners, its depth and how much it faces the camera
    let mut faces: Vec<(Vec<Vec3>, f32, f32)> = (0..CONE_SEGMENTS)
        .map(|segment| {
            let (rim_start, rim_end) = (rim[segment], rim[(segment + 1) % CONE_SEGMENTS]);
            let middle = (rim_start + rim_end + arrow.tip_world) / 3.0;
            let normal = (rim_end - rim_start).cross(arrow.tip_world - rim_start).normalize_or_zero();
            (vec![arrow.tip_world, rim_start, rim_end], (middle - eye).dot(forward), normal.dot((eye - middle).normalize_or_zero()))
        })
        .collect();
    faces.push((rim.clone(), (arrow.base_world - eye).dot(forward), (-arrow.direction).dot((eye - arrow.base_world).normalize_or_zero())));
    faces.sort_by(|(_, nearer, _), (_, farther, _)| farther.total_cmp(nearer));

    for (corners, _, facing) in faces {
        let Some(points) = corners.iter().map(|corner| crate::viewport::project(app, rect, *corner)).collect::<Option<Vec<Pos2>>>() else {
            continue;
        };

        let facing = facing.max(0.0);
        let fill = if facing > CONE_LIT_FROM {
            color.lerp_to_gamma(Color32::WHITE, (facing - CONE_LIT_FROM) * CONE_LIGHTEN)
        } else {
            color.lerp_to_gamma(Color32::BLACK, (CONE_LIT_FROM - facing) * CONE_DARKEN)
        };
        // One unfeathered mesh per face: anti-aliased polygons smear thin edge-on faces into long hairlines
        draw.data_fill_tiled(std::slice::from_ref(&points), DataColor::new(fill));
    }
}
