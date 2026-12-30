//! The axis gizmo in a view's corner: which way the scene's X, Y and Z, or the texture's U and V, point on screen.

use craft::behavior::kurbo::Vec2 as DocVec;
use craft::behavior::{CanvasView, Metrics};
use craft::ui::contract::{Common, Component, Cx, MeasureCx, PaintUi, Props as _, Role};
use craft::ui::primitives::{PaintShape, StrokeWidth, TextRun};
use craft::ui::style::{ComponentStyle, StyleColor, StyleCx, TypeRole};
use egui::{Response, Vec2, vec2};
use texturecraft_engine::geom::glam::{Mat4, Vec3};

use crate::i18n::tr;

/// The gizmo's look: the length of its axis lines and the data colours of its axes.
#[derive(Clone, Debug, PartialEq, ComponentStyle)]
#[non_exhaustive]
pub struct AxisGizmoStyle {
    #[style(metrics)]
    metrics: Metrics,
    /// The length of an axis seen side on, from the centre to the start of its letter.
    arm: f32,
    /// X and U.
    red: StyleColor,
    /// Y and V.
    green: StyleColor,
    /// Z.
    blue: StyleColor,
    /// The axis letters.
    text: StyleColor,
}

/// Which data colour an axis takes.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Hue {
    Red,
    Green,
    Blue,
}

/// One axis as the gizmo draws it: its colour, its letter and its screen direction, at most one point long (a scene
/// axis seen end on is shorter).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Axis {
    hue: Hue,
    letter: &'static str,
    direction: Vec2,
}

/// A display-only gizmo naming the directions of a view's axes: X, Y and Z of the 3D view's camera, or U and V of the
/// 2D view's texture, turned and mirrored with the view.
#[derive(craft::ui::contract::Component, craft::ui::contract::Props)]
#[component(canvas_control, content_painter, sample = AxisGizmo::sample)]
pub(crate) struct AxisGizmo {
    #[common]
    common: Common,
    axes: Vec<Axis>,
}

impl AxisGizmo {
    /// The scene's X, Y and Z axes as the camera `view` (world to view) shows them: foreshortened as they turn
    /// towards or away from the viewer.
    pub(crate) fn scene(view: Mat4) -> Self {
        let axes = [(Vec3::X, Hue::Red, "X"), (Vec3::Y, Hue::Green, "Y"), (Vec3::Z, Hue::Blue, "Z")]
            .into_iter()
            .map(|(axis, hue, letter)| {
                let d = view.transform_vector3(axis);
                // View space has y up; the screen has y down
                Axis { hue, letter, direction: finite_or_zero(vec2(d.x, -d.y)) }
            })
            .collect();
        AxisGizmo { common: Common::new(), axes }.label(tr("World axes").to_owned())
    }

    /// The texture's U and V axes as the 2D `view` shows them.
    pub(crate) fn uv(view: &CanvasView) -> Self {
        let (u, v) = uv_directions(view);
        let axes = vec![Axis { hue: Hue::Red, letter: "U", direction: u }, Axis { hue: Hue::Green, letter: "V", direction: v }];
        AxisGizmo { common: Common::new(), axes }.label(tr("Texture axes").to_owned())
    }

    /// The gizmo of an upright camera, for the suite.
    fn sample() -> Self {
        AxisGizmo::scene(Mat4::IDENTITY)
    }
}

/// The screen directions, one point long, of the texture's U axis (along the atlas's top edge, document +x) and V axis
/// (up the atlas, document −y, since texels count down from the top) in the 2D `view`: they follow the view's turn,
/// which is clockwise degrees, and its mirror.
pub(crate) fn uv_directions(view: &CanvasView) -> (Vec2, Vec2) {
    let unit = |doc: DocVec| finite_or_zero(view.map_vec(doc).normalized());
    (unit(DocVec::new(1.0, 0.0)), unit(DocVec::new(0.0, -1.0)))
}

/// The text of an axis letter.
fn letter_run(letter: &str, color: StyleColor) -> TextRun<'_> {
    TextRun::new(letter).role(TypeRole::Caption).color(color)
}

/// The side of the gizmo's square: space for the arm and its letter in either direction from the centre.
fn gizmo_side(arm_length: f32, letter_size: f32) -> f32 {
    2.0 * (arm_length + letter_size)
}

/// Where an axis pointing along `direction` (at most one point long) ends and where its letter, `letter_size` across, is
/// centred, in a gizmo centred on `center` that reaches `reach` from it: the letter at the end of the reach, the line
/// stopping short of it.
fn axis_mark(center: egui::Pos2, reach: f32, letter_size: f32, direction: Vec2) -> (egui::Pos2, egui::Pos2) {
    let arm_length = (reach - letter_size).max(0.0);
    (center + direction * arm_length, center + direction * (arm_length + letter_size * 0.5))
}

/// `v`, or zero when a degenerate view made it not a number.
fn finite_or_zero(v: Vec2) -> Vec2 {
    if v.is_finite() { v } else { Vec2::ZERO }
}

impl Component for AxisGizmo {
    const ROLE: Role = Role::IMAGE;
    const PARTS: bool = false;
    const STOPS: bool = false;
    const INPUT: craft::behavior::Input = craft::behavior::Input::Display;
    const SHOWS_LABEL: bool = false;
    const OVERLAYS: bool = false;
    type Style = AxisGizmoStyle;
    type Output = Response;

    fn style(cx: &StyleCx<'_>, _: AxisGizmoStyleKey) -> AxisGizmoStyle {
        AxisGizmoStyle {
            metrics: Metrics::new(),
            // A standard icon long, as the old gizmo's lines were
            arm: cx.tokens.size.icon.md,
            red: cx.color(cx.tokens.color.data.red),
            green: cx.color(cx.tokens.color.data.green),
            blue: cx.color(cx.tokens.color.data.blue),
            text: cx.color(cx.tokens.color.text.normal),
        }
    }

    /// A square that holds an axis line `arm` long and its letter after it, in any direction
    fn measure(&mut self, cx: &MeasureCx<'_, Self>) -> Vec2 {
        let largest_letter_size = self.axes.iter().map(|axis| cx.layout(&letter_run(axis.letter, cx.style.text)).size().max_elem()).fold(0.0, f32::max);
        Vec2::splat(gizmo_side(cx.style.arm, largest_letter_size))
    }

    fn paint(&mut self, ui: &mut PaintUi<'_>, cx: &Cx<'_, Self>) {
        let rect = cx.core.rect;
        let draw = ui.draw();
        let center = rect.center();
        let reach = rect.width().min(rect.height()) * 0.5;

        for axis in &self.axes {
            let color = match axis.hue {
                Hue::Red => cx.style.red,
                Hue::Green => cx.style.green,
                Hue::Blue => cx.style.blue,
            };
            let letter = draw.layout(&letter_run(axis.letter, cx.style.text), f32::INFINITY);
            let (end, letter_center) = axis_mark(center, reach, letter.size().max_elem(), axis.direction);
            draw.stroke(&PaintShape::Path(vec![center, end]), StrokeWidth::Medium, color);
            draw.galley(letter_center - letter.size() * 0.5, &letter);
        }
    }

    fn finish(self, cx: Cx<'_, Self>) -> Response {
        cx.response.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft::behavior::kurbo::Point;
    use egui::{Pos2, Rect};

    #[test]
    fn each_axis_shows_a_line_as_long_as_the_arm_before_its_letter_inside_the_square() {
        let arm = 16.0;
        for letter in [6.0, 9.0, 14.0, 20.0] {
            let side = gizmo_side(arm, letter);
            let square = Rect::from_center_size(Pos2::ZERO, Vec2::splat(side));
            for direction in [vec2(1.0, 0.0), vec2(0.0, -1.0), vec2(-0.6, 0.8), vec2(0.2, 0.1)] {
                let (end, letter_center) = axis_mark(square.center(), side * 0.5, letter, direction);
                let line = (end - square.center()).length();

                assert!((line - arm * direction.length()).abs() < 1e-3, "{letter}: the line runs the arm, foreshortened ({line})");
                let letter_box = Rect::from_center_size(letter_center, Vec2::splat(letter));
                assert!(square.expand(1e-3).contains_rect(letter_box), "{letter}: the letter stays in the square");
            }
        }
    }

    #[test]
    fn the_axis_gizmo_points_along_the_texture_s_u_and_v_edges_at_any_rotation() {
        let atlas = (2048.0, 1024.0);
        for rotation in [0.0, 34.0, 90.0, 143.0, 229.0, 300.0] {
            for flip in [false, true] {
                let view =
                    CanvasView::new(Rect::from_min_size(Pos2::ZERO, egui::vec2(500.0, 300.0)), Point::new(900.0, 400.0), 0.3).rotation(rotation).flip_x(flip);
                let (u, v) = uv_directions(&view);
                let u_edge = (view.to_screen(Point::new(atlas.0, 0.0)) - view.to_screen(Point::new(0.0, 0.0))).normalized();
                let v_edge = (view.to_screen(Point::new(0.0, 0.0)) - view.to_screen(Point::new(0.0, atlas.1))).normalized();
                assert!((u - u_edge).length() < 1e-4, "{rotation}° {flip}: U {u:?} runs along the top edge {u_edge:?}");
                assert!((v - v_edge).length() < 1e-4, "{rotation}° {flip}: V {v:?} runs up the atlas {v_edge:?}");
            }
        }
    }
}
