//! The brush's pointer in both views, its outline on the model in the 3D view, and the Clone tool's source marker.
//!
//! The 2D view asks the host for a painted brush cursor ([`BrushCursor`]) in texels; the 3D view hides the pointer
//! over the model and draws the outline projected onto the surface itself ([`paint`]), as the stamp lies there.

use craft::behavior::{CanvasView, Cursor, CursorIcon, PaintedCursor};
use craft::ui::canvas::{CanvasSpace, ToolContext};
use craft::ui::canvas_controls::brush::{BrushCursor, BrushCursorOptions, BrushTip, BrushTipOutline, PaintingCursor, SourceMarker, TipRings};
use craft::ui::contract::Show as _;
use craft::ui::primitives::{Draw, PaintShape, StrokeWidth};
use egui::{Pos2, Rect, Ui};
use texturecraft_engine::Tool;
use texturecraft_engine::geom::glam::{Mat4, Vec2, Vec3};
use texturecraft_engine::paint::{BrushAlpha, BrushSettings};

use super::paint_tool::{Gesture, ViewTarget, brush_tool, clone_source_held, layer_pick_held, tool_acts};
use super::view_3d::project_with_view_projection;
use crate::TextureCraftApp;
use crate::i18n::tr;
use crate::uv_view::UvLayout;
use crate::viewport::project;

/// Segments of the brush outline and hardness ring
const CURSOR_OUTLINE_SEGMENTS: usize = 48;

/// Below this hardness the hardness ring would sit on the centre mark, so it is left out
const MIN_RING_HARDNESS: f32 = 0.05;

/// The radius of the outline's centre dot, in points
const CENTRE_DOT_RADIUS: f32 = 1.5;

/// The pointer over the canvas of `target` while the brush is equipped: the brush tip in the 2D view (through `view`,
/// at the pointer's pen pressure, which shrinks it towards the brush's minimum size as painting does), the hidden
/// pointer over the model in the 3D view (where [`paint`] draws the outline), and the hidden pointer while a Ctrl+drag
/// changes the brush (its outline stays at the press). The system pointer stays where the outline does not apply: a
/// tool that cannot act or does not paint with the brush, the Path tool, a waiting pick, a held Move on model, Alt
/// (the view chords), the clone source hold in the 2D view and the layer pick hold in the 3D view.
pub(crate) fn cursor(app: &TextureCraftApp, target: ViewTarget, cx: &ToolContext<'_>, view: &CanvasView) -> Cursor {
    if app.viewport_tool.resize.active() {
        return Cursor::Painted(PaintedCursor::Hidden);
    }

    let system = Cursor::System(CursorIcon::Default);
    if !outline_shown(app, target, cx) {
        return system;
    }

    let Some(pointer) = cx.pointer else { return system };
    match target {
        ViewTarget::Scene => {
            if surface_at(app, cx.rect, pointer.pos).is_some() {
                Cursor::Painted(PaintedCursor::Hidden)
            } else {
                system
            }
        }
        ViewTarget::Uv => {
            let tip = brush_tip(app, pointer.sample.pressure);
            let brush = &app.session.tool.brush;
            let mut brush_cursor = BrushCursor::new(&tip);
            if let Some(radius) = hardness_ring(brush, tip.diameter / 2.0) {
                brush_cursor = brush_cursor.inner_ring(radius);
            }

            // Keep the pose upright because the rings already include the brush and alpha angles
            let options = BrushCursorOptions::new(PaintingCursor::NormalBrushTip).caps_lock_precise(false);
            brush_cursor.cursor(cx, &options, view)
        }
    }
}

/// Whether the brush outline replaces the pointer in `target` this pass (see [`cursor`]).
fn outline_shown(app: &TextureCraftApp, target: ViewTarget, cx: &ToolContext<'_>) -> bool {
    let tool = app.session.tool.tool;
    let pick_waiting = app.screen_pick.armed().is_some() || app.picking_id_color.is_some();
    let held = |chord: &craft::keymap::Chord, also| cx.held_chord(chord, also);
    let key_held = match target {
        ViewTarget::Scene => layer_pick_held(app, &held),
        ViewTarget::Uv => clone_source_held(app, &held),
    };
    tool_acts(app) && brush_tool(tool) && tool != Tool::Path && !pick_waiting && app.moving_on_model.is_none() && !cx.mods.alt && !key_held
}

/// The texture coordinates of the active texture set under the 3D view's brush outline: at the pointer while the
/// outline shows there ([`outline_shown`]), or at the press of a Ctrl+drag that changes the brush. `None` elsewhere, so
/// the GPU material warmup prepares the area under the brush first and nothing for a pointer that does not paint.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn hover_uv(app: &TextureCraftApp, cx: &ToolContext<'_>) -> Option<Vec2> {
    let at = match &app.viewport_tool.gesture {
        Some(Gesture::Resize(adjust)) if app.viewport_tool.resize.active() => adjust.at,
        _ if outline_shown(app, ViewTarget::Scene, cx) => cx.pointer?.pos,
        _ => return None,
    };
    let hit = app.session.pick(Vec2::new(at.x - cx.rect.left(), at.y - cx.rect.top()), app.session.viewport)?;
    (app.session.texture_set_of_material(hit.material) == Some(app.session.ts())).then_some(hit.uv)
}

/// Draws the brush outline on the model in the 3D view: at the surface under the pointer, or where a Ctrl+drag that
/// changes the brush was pressed, and at each symmetry copy of that point the camera sees. The outline is the stamp's
/// shape laid on the surface ([`outline_3d`]) in the overlay's halo and line, the hardness ring dashed inside it, and a
/// dot at the centre. The 2D view's outline is the host's painted cursor ([`cursor`]).
pub(crate) fn paint(app: &TextureCraftApp, draw: &Draw<'_>, cx: &ToolContext<'_>) {
    let rect = cx.rect;

    // A resize keeps its outline on the surface found at its press without another pick
    let (position, normal) = if app.viewport_tool.resize.active() {
        let Some(Gesture::Resize(adjust)) = &app.viewport_tool.gesture else { return };
        let Some(surface) = adjust.surface else { return };
        surface
    } else {
        if !outline_shown(app, ViewTarget::Scene, cx) {
            return;
        }

        let Some(pointer) = cx.pointer else { return };
        let Some((position, normal, _)) = surface_at(app, rect, pointer.pos) else { return };
        (position, normal)
    };

    let radius = surface_radius(app);
    let view_projection = app.session.camera.view_proj(rect.width() / rect.height().max(1.0));
    outline_at(app, draw, rect, view_projection, position, normal, radius);

    let display = app.ui.symmetry;
    if !crate::symmetry::shown(app) || !display.show_cursor || (display.hide_while_painting && app.session.stroke_active()) {
        return;
    }

    let symmetry = app.session.tool.brush.symmetry;
    let (lo, hi) = app.viewport_mesh_bounds.get(&app.session.mesh);
    let origin = symmetry.origin((lo + hi) * 0.5);
    let tolerance = (hi - lo).length() * crate::symmetry::view_overlay::VISIBILITY_TOLERANCE;
    for map in symmetry.transforms().iter().skip(1) {
        let copy = origin + *map * (position - origin);
        if crate::symmetry::view_overlay::on_visible_surface(app, rect, copy, tolerance) {
            outline_at(app, draw, rect, view_projection, copy, (*map * normal).normalize_or_zero(), radius);
        }
    }
}

/// One outline on the model at `position` with surface `normal` and world `radius`.
fn outline_at(app: &TextureCraftApp, draw: &Draw<'_>, rect: Rect, view_projection: Mat4, position: Vec3, normal: Vec3, radius: f32) {
    // The cursor color stays independent of the chosen accent
    let halo = draw.role(|colors| colors.overlay.halo);
    let line = draw.role(|colors| colors.overlay.cursor);
    let outline = PaintShape::Path(outline_3d(app, rect, view_projection, position, normal, radius, 1.0));
    draw.stroke(&outline, StrokeWidth::Thick, halo);
    draw.stroke(&outline, StrokeWidth::Thin, line);

    let hardness = app.session.tool.brush.hardness;
    if hardness > MIN_RING_HARDNESS {
        draw.dashed(&outline_3d(app, rect, view_projection, position, normal, radius, hardness), draw.dashes(), StrokeWidth::Thin, line);
    }

    if let Some(centre) = project_with_view_projection(rect, view_projection, position) {
        draw.fill(&PaintShape::Circle(centre, CENTRE_DOT_RADIUS), line);
    }
}

/// The world radius of the brush on the model: its size as a share of the mesh's diagonal, as the stroke stamps it.
pub(crate) fn surface_radius(app: &TextureCraftApp) -> f32 {
    let (lo, hi) = app.viewport_mesh_bounds.get(&app.session.mesh);
    app.session.tool.brush.size * (hi - lo).length()
}

/// The model under the screen point `at` of the 3D view `rect`: its position, normal and texture coordinates.
pub(crate) fn surface_at(app: &TextureCraftApp, rect: Rect, at: Pos2) -> Option<(Vec3, Vec3, Vec2)> {
    let hit = app.session.pick(Vec2::new(at.x - rect.left(), at.y - rect.top()), app.session.viewport)?;
    Some((hit.pos, hit.nrm, hit.uv))
}

/// The stamp's outline laid on the surface at `position` (normal `normal`, world `radius`) and projected into the 3D
/// view `rect`, scaled by `scale` (the hardness ring's share of the radius). The stamp's frame is the one the stroke
/// builds: the camera's up direction seen along the surface. Points behind the camera are left out.
fn outline_3d(app: &TextureCraftApp, rect: Rect, view_projection: Mat4, position: Vec3, normal: Vec3, radius: f32, scale: f32) -> Vec<Pos2> {
    let forward = app.session.camera.forward();
    let camera_up = forward.cross(Vec3::Y).try_normalize().unwrap_or(Vec3::X).cross(forward);
    let up = (camera_up - normal * normal.dot(camera_up)).try_normalize().unwrap_or_else(|| normal.any_orthonormal_vector());
    let tangent = up.cross(normal).try_normalize().unwrap_or_else(|| normal.any_orthonormal_vector());
    let bitangent = normal.cross(tangent);

    cursor_outline(&app.session.tool.brush, scale)
        .into_iter()
        .filter_map(|local| project_with_view_projection(rect, view_projection, position + (tangent * local.x + bitangent * local.y) * radius))
        .collect()
}

/// The brush tip of the 2D view at pen `pressure`, in texels of the active texture set's atlas: the stamp radius
/// painting uses (`uv_stamp_radius`, a share of the atlas width), as a circle when the outline is one and otherwise
/// as the traced outline (y down, as the document runs).
pub(crate) fn brush_tip(app: &TextureCraftApp, pressure: f32) -> BrushTip {
    let brush = &app.session.tool.brush;
    let radius = f64::from(brush.uv_stamp_radius(pressure)) * f64::from(atlas(app).0);
    let diameter = 2.0 * radius;
    if cursor_is_circle(brush) {
        let ring = radius * f64::from(brush.alpha_params.size_x);
        BrushTip::new(diameter, BrushTipOutline::round(ring, ring))
    } else {
        let ring = cursor_outline(brush, 1.0).into_iter().map(|point| [point.x, -point.y]).collect();
        let rings = TipRings::new(vec![ring]);
        BrushTip::new(diameter, BrushTipOutline::traced(rings.clone(), rings))
    }
}

/// The radius of the hardness ring for a tip of stamp `radius`, or `None` below [`MIN_RING_HARDNESS`]. The ring is
/// round; it fits inside the alpha's narrower side.
fn hardness_ring(brush: &BrushSettings, radius: f64) -> Option<f64> {
    let side = brush.alpha_params.size_x.min(brush.alpha_params.size_y);
    (brush.hardness > MIN_RING_HARDNESS).then(|| radius * f64::from(brush.hardness * side))
}

/// The active texture set's atlas in texels: the 2D view's document size.
pub(crate) fn atlas(app: &TextureCraftApp) -> (u32, u32) {
    app.session.doc.project.texture_sets.get(app.session.ts()).map_or((1, 1), |set| set.size())
}

/// The Clone tool's source marker over the canvas of `target` in `space`: where the tool reads from for the pointer's
/// place. 3D: the source point of the model under the pointer, projected. 2D: the engine's marker point, which also
/// shows a source on the far edge of the texture (`clone_source_marker_uv`), through the view in texels. Nothing
/// while another tool is equipped or the tool cannot act.
pub(crate) fn clone_marker(app: &TextureCraftApp, ui: &mut Ui, target: ViewTarget, space: &CanvasSpace) {
    if !tool_acts(app) || app.session.tool.tool != Tool::Clone {
        return;
    }
    let view = &space.view;
    let hover = ui.input(|input| input.pointer.hover_pos()).filter(|at| view.rect.contains(*at));
    let at = match target {
        ViewTarget::Scene => {
            let Some((_, _, uv)) = hover.and_then(|pointer| surface_at(app, view.rect, pointer)) else { return };
            let Some(source) = app.session.clone_source_point(Some(uv)) else { return };
            let Some(screen) = project(app, view.rect, source) else { return };
            view.to_doc(screen)
        }
        ViewTarget::Uv => {
            let layout = UvLayout::of(app.session.doc.project.texture_sets.get(app.session.ts()));
            let pointer_uv = hover.map(|pointer| layout.uv_at(view.to_doc(pointer)));
            let Some(source) = app.session.clone_source_marker_uv(pointer_uv) else { return };
            layout.point_of(source)
        }
    };
    let _ = SourceMarker::new(tr("Clone source").to_owned(), at).show_at(ui, view.rect);
}

/// The roundness the cursor shows: only the procedural Round alpha has one
fn cursor_roundness(brush: &BrushSettings) -> f32 {
    let round = brush.alpha == BrushAlpha::Round && brush.alpha_image.is_none() && brush.alpha_library.is_none();
    if round { brush.alpha_params.roundness } else { 1.0 }
}

/// Whether the outline is a plain circle (equal sizes, full roundness), drawn as one
fn cursor_is_circle(brush: &BrushSettings) -> bool {
    brush.alpha_params.size_x == brush.alpha_params.size_y && cursor_roundness(brush) >= 1.0
}

/// The stamp's outline scaled by `scale` (the hardness ring's share of the radius), as points around the
/// stamp center in a y-up frame in units of the stamp radius: the alpha's extent (Size X and Y), the
/// squarer corners of a Round alpha with low roundness, then turned by the brush and alpha angles.
fn cursor_outline(brush: &BrushSettings, scale: f32) -> Vec<Vec2> {
    let params = brush.alpha_params;
    let roundness = cursor_roundness(brush);
    let (sin, cos) = (brush.angle + params.rotation).to_radians().sin_cos();
    (0..=CURSOR_OUTLINE_SEGMENTS)
        .map(|segment| {
            let angle = segment as f32 / CURSOR_OUTLINE_SEGMENTS as f32 * std::f32::consts::TAU;
            let direction = Vec2::new(angle.cos(), angle.sin());

            // Distance of the unit direction in the Round alpha's metric: between the square's and the circle's
            let square = direction.x.abs().max(direction.y.abs());
            let reach = 1.0 / (square + (1.0 - square) * roundness);
            let point = direction * reach * scale * Vec2::new(params.size_x, params.size_y);
            Vec2::new(point.x * cos - point.y * sin, point.x * sin + point.y * cos)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use texturecraft_engine::paint::AlphaParams;

    fn extent(points: &[Vec2]) -> Vec2 {
        let (low, high) = points.iter().fold((Vec2::splat(f32::MAX), Vec2::splat(f32::MIN)), |(low, high), point| (low.min(*point), high.max(*point)));
        high - low
    }

    #[test]
    fn the_cursor_outline_follows_size_roundness_and_angle() {
        let plain = cursor_outline(&BrushSettings::default(), 1.0);
        assert!(extent(&plain).abs_diff_eq(Vec2::splat(2.0), 1e-3), "a circle at the defaults: {:?}", extent(&plain));
        assert!(plain.iter().all(|point| (point.length() - 1.0).abs() < 1e-3));

        let params = AlphaParams { size_x: 0.5, size_y: 0.25, ..AlphaParams::default() };
        let narrow = BrushSettings { alpha_params: params, ..BrushSettings::default() };
        assert!(extent(&cursor_outline(&narrow, 1.0)).abs_diff_eq(Vec2::new(1.0, 0.5), 1e-3));
        assert!(extent(&cursor_outline(&narrow, 0.5)).abs_diff_eq(Vec2::new(0.5, 0.25), 1e-3), "the hardness ring scales with it");

        let turned = BrushSettings { angle: 90.0, ..narrow.clone() };
        assert!(extent(&cursor_outline(&turned, 1.0)).abs_diff_eq(Vec2::new(0.5, 1.0), 1e-3), "the brush angle turns the extent");

        let square = BrushSettings { alpha_params: AlphaParams { roundness: 0.0, ..AlphaParams::default() }, ..BrushSettings::default() };
        let corner = cursor_outline(&square, 1.0).into_iter().map(Vec2::length).fold(0.0, f32::max);
        assert!((corner - 2f32.sqrt()).abs() < 0.05, "roundness 0 reaches the corners: {corner}");

        let star = BrushSettings { alpha: BrushAlpha::Star, ..square };
        assert!(cursor_outline(&star, 1.0).iter().all(|point| (point.length() - 1.0).abs() < 1e-3), "only the Round alpha has a roundness");
    }

    #[test]
    fn the_projected_outline_matches_individual_camera_projections() {
        let session = texturecraft_engine::sample_session(256, 64).unwrap();
        let mut harness =
            egui_kittest::Harness::builder().with_context_setup(crate::framework::install_headless).build_eframe(|cc| TextureCraftApp::new(cc, session));
        let app = harness.state_mut();
        app.session.camera.set_angles(0.0, 0.0);
        app.session.tool.brush.angle = 23.0;
        let rect = Rect::from_min_size(egui::pos2(12.0, 40.0), egui::vec2(640.0, 480.0));
        let radius = 0.2;
        let eye = app.session.camera.eye();

        for ortho in [false, true] {
            app.session.camera.ortho = ortho;
            let view_projection = app.session.camera.view_proj(rect.width() / rect.height());
            for (position, normal, tangent) in [(Vec3::ZERO, Vec3::Z, Vec3::X), (eye - Vec3::Z * 0.05, Vec3::X, Vec3::NEG_Z)] {
                for scale in [1.0, 0.5] {
                    let local_points = cursor_outline(&app.session.tool.brush, scale);
                    let expected: Vec<_> =
                        local_points.iter().filter_map(|point| project(app, rect, position + (tangent * point.x + Vec3::Y * point.y) * radius)).collect();
                    let actual = outline_3d(app, rect, view_projection, position, normal, radius, scale);

                    assert!(!expected.is_empty());
                    if !ortho && normal == Vec3::X {
                        assert!(expected.len() < local_points.len(), "the outline crosses the camera plane");
                    }
                    assert_eq!(actual, expected, "projection and point clipping agree for every ring");
                }
            }
        }
    }
}
