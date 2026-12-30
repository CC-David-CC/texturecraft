//! Pictures of what a fill's settings do: one per projection, filtering and UV wrap choice, the window preview and the ring of radial copies

use craft::behavior::IconId;
use craft::ui::primitives::{ContentPainterCx, Draw, IconSpec, PaintShape, StrokeWidth};
use craft::ui::style::{DataChannel, StyleColor};
use egui::{CornerRadius, Pos2, Rect, pos2, vec2};
use texturecraft_engine::core::{FillSymmetry, Filtering, ShapeCrop, UvWrap};
use texturecraft_engine::paint::FULL_TURN_DEGREES;

use crate::placement::Placement;
use crate::projection_kind::ProjectionKind;
use crate::projection_preview::{edge_markers, passed_sides};
use crate::warp_checker::warp_checker;

/// The theme colours every fill picture paints with
#[derive(Clone, Copy)]
struct Ink {
    /// The shape a setting picture shows, and the lattice's tile borders
    accent: StyleColor,
    /// The darker accent a picture fills its hidden or cut part with
    accent_shade: StyleColor,
    /// A repeated tile beside the image's own
    accent_soft: StyleColor,
    /// The ground a preview is laid on
    field: StyleColor,
    /// Lines and the original copy
    text: StyleColor,
    /// A tile that does not repeat, and the ring of radial copies
    divider: StyleColor,
    /// The edge round a preview
    edge: StyleColor,
    /// The edge round the Angle picture's disc
    border: StyleColor,
    /// The checker's light and dark cells
    light: StyleColor,
    dark: StyleColor,
}

impl Ink {
    fn of(draw: &Draw<'_>) -> Self {
        Ink {
            accent: draw.role(|colors| colors.accent.indicator),
            accent_shade: draw.role(|colors| colors.accent.indicator_pressed),
            accent_soft: draw.role(|colors| colors.accent.soft),
            field: draw.role(|colors| colors.surface.sunken),
            text: draw.role(|colors| colors.text.normal),
            divider: draw.role(|colors| colors.line.divider),
            edge: draw.role(|colors| colors.line.control_edge),
            border: draw.role(|colors| colors.line.border),
            light: draw.role(|colors| colors.overlay.checker_light),
            dark: draw.role(|colors| colors.overlay.checker_dark),
        }
    }
}

/// `rect` with square corners, as a shape
fn square(rect: Rect) -> PaintShape {
    PaintShape::Rect(rect, CornerRadius::ZERO)
}

/// The projection glyph's height, as a share of its picture's
const PROJECTION_GLYPH_SHARE: f32 = 0.85;

/// The shape a projection wraps around, as an icon in the accent colour
pub(crate) fn projection_picture(cx: &ContentPainterCx, rect: Rect, kind: ProjectionKind) {
    let icon = match kind {
        ProjectionKind::UvTile | ProjectionKind::Uv => "square",
        ProjectionKind::Triplanar => "cube",
        ProjectionKind::Planar | ProjectionKind::Warp => "rect_dashed",
        ProjectionKind::Spherical => "globe",
        ProjectionKind::Cylindrical => "cylinder",
    };
    let glyph = Rect::from_center_size(rect.center(), vec2(rect.height(), rect.height()) * PROJECTION_GLYPH_SHARE);
    cx.with_draw(|draw| draw.icon(glyph, &IconSpec::svg(IconId::new(icon)).color(Ink::of(draw).accent)));
}

/// Cells across a magnified edge in the Filtering picture
const EDGE_CELLS: usize = 6;

/// How steeply Bilinear Sharp ramps across the magnified edge: nearly a step
const SHARP_EDGE_RAMP: f32 = 3.0;

/// How steeply Bilinear HQ ramps across the magnified edge: a soft blend
const HQ_EDGE_RAMP: f32 = 1.2;

/// A magnified diagonal edge: smooth (HQ), crisp (Sharp) or stair-stepped (Nearest); each cell is the accent laid over the field as much as the filter blends it
pub(crate) fn filtering_picture(cx: &ContentPainterCx, rect: Rect, filtering: Filtering) {
    let cell = rect.width() / EDGE_CELLS as f32;
    cx.with_draw(|draw| {
        let ink = Ink::of(draw);
        draw.fill(&square(rect), ink.field);
        for i in 0..EDGE_CELLS {
            for j in 0..EDGE_CELLS {
                let across = (i as f32 - j as f32) / EDGE_CELLS as f32;
                let amount = match filtering {
                    Filtering::Nearest => f32::from(u8::from(i >= j)),
                    Filtering::BilinearSharp => (0.5 + across * SHARP_EDGE_RAMP).clamp(0.0, 1.0),
                    Filtering::BilinearHq => (0.5 + across * HQ_EDGE_RAMP).clamp(0.0, 1.0),
                };
                let min = pos2(rect.left() + i as f32 * cell, rect.top() + j as f32 * cell);
                draw.faded(amount, |draw| draw.fill(&square(Rect::from_min_size(min, vec2(cell, cell))), ink.accent));
            }
        }
    });
}

/// Cells of the UV Wrap picture's grid
const WRAP_CELLS: usize = 3;

/// The gap kept around each Wrap tile, in points
const WRAP_TILE_INSET: f32 = 0.75;

/// Corner radius of a Wrap tile
const WRAP_TILE_CORNER_RADIUS: u8 = 1;

/// A 3 × 3 grid: the middle tile is the image's own; filled tiles are where it repeats
pub(crate) fn wrap_picture(cx: &ContentPainterCx, rect: Rect, wrap: UvWrap) {
    let (across, down) = wrap.repeats();
    let cell = rect.width() / WRAP_CELLS as f32;
    let middle = WRAP_CELLS / 2;
    cx.with_draw(|draw| {
        let ink = Ink::of(draw);
        for i in 0..WRAP_CELLS {
            for j in 0..WRAP_CELLS {
                let own = i == middle && j == middle;
                let repeated = own || (across && j == middle) || (down && i == middle) || (across && down);
                let tile = Rect::from_min_size(pos2(rect.left() + i as f32 * cell, rect.top() + j as f32 * cell), vec2(cell, cell)).shrink(WRAP_TILE_INSET);
                let shape = PaintShape::Rect(tile, CornerRadius::same(WRAP_TILE_CORNER_RADIUS));
                if own {
                    draw.fill(&shape, ink.accent);
                } else if repeated {
                    draw.fill(&shape, ink.accent_soft);
                } else {
                    draw.stroke(&shape, StrokeWidth::Thin, ink.divider);
                }
            }
        }
    });
}

/// Most tiles drawn across the window preview: beyond this the pattern is too fine to read
const PREVIEW_MAX_TILES: f32 = 24.0;

/// The fewest tiles a preview shows, so a zero Tiling cannot divide by zero
pub(crate) const PREVIEW_MIN_TILES: f32 = 1e-3;

/// Most tiles drawn along one direction of a lattice preview, whatever its map
const PREVIEW_MAX_SPAN: i32 = 64;

/// How opaque the light cells lie over the dark ones where the checker is too fine to draw: halfway, their mean
const CHECKER_MEAN: f32 = 0.5;

/// A lattice preview tile's checker cells, each half a tile wide, by the corner they start at in halves of a tile; even ones light
const TILE_CELLS: [(u8, u8); 4] = [(0, 0), (1, 0), (0, 1), (1, 1)];

/// A checker cell's side in tiles: two cells across a tile
const CELL_SIDE: f32 = 0.5;

/// The window's centre (0..1) before any slide
const WINDOW_MIDDLE: f32 = 0.5;

/// A flatter map shows nothing: the window could not be undone from it
const MIN_MAP_DETERMINANT: f32 = 1e-9;

/// A window on the surface that never moves: a UV checker (2 × 2 cells per tile, accent tile borders) tiled, turned and slid as the fill is, the ring in the middle where Offset 0 puts the projection, the filled dot where its Offset carried that point
pub(crate) fn window_preview(cx: &ContentPainterCx, rect: Rect, placement: Placement) {
    let (columns, carried) = slid_window(placement);
    lattice_preview(cx, rect, (columns, placement.offset), true);
    let position = pos2(rect.left() + carried[0] * rect.width(), rect.top() + carried[1] * rect.height());
    cx.clipped(rect, |cx| {
        crate::preview_dots::preview_dots(cx, rect.center(), position);
        edge_markers(cx, rect, passed_sides(std::iter::once(position), rect));
    });
}

/// The window preview's map, and where the Offset carried the window's middle (0..1): the checker slides with it, so a drag right moves both right
fn slid_window(placement: Placement) -> ([[f32; 2]; 2], [f32; 2]) {
    let tiling = placement.tiling.map(|tiles| tiles.clamp(PREVIEW_MIN_TILES, PREVIEW_MAX_TILES));
    let (sin, cos) = placement.rotation.to_radians().sin_cos();

    // Turn, scale, then offset: one step across the window moves (cos, sin) scaled in the texture
    let columns = [[cos * tiling[0], sin * tiling[1]], [-sin * tiling[0], cos * tiling[1]]];
    let [[a, b], [c, d]] = columns;
    let det = a * d - c * b;
    let [x, y] = placement.offset;

    // The window step the Offset is worth: the map undone; the image moves against the Offset it samples at
    let moved = [(d * x - c * y) / det, (a * y - b * x) / det];
    let carried = if moved.iter().all(|value| value.is_finite()) { [WINDOW_MIDDLE - moved[0], WINDOW_MIDDLE - moved[1]] } else { [WINDOW_MIDDLE; 2] };
    (columns, carried)
}

/// How a piece of the lattice preview is shaded
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shade {
    Light,
    Dark,
    /// Too fine to draw cell by cell: the mean of the light and dark cells
    Mean,
}

/// The lattice preview's pieces in window points, in paint order: the checker's cells with their shade (first the whole window in the mean shade where the repeats are finer than the tiles drawn), then each tile's outline
#[derive(Default)]
struct Lattice {
    cells: Vec<(Vec<Pos2>, Shade)>,
    tiles: Vec<Vec<Pos2>>,
}

/// The pieces of the lattice preview of `rect`: window point (u, v) shows the texture at `columns[0] · u + columns[1] · v + shift`; without `repeat` only tile 0..1. A map too flat to undo has none
fn lattice(rect: Rect, (columns, shift): ([[f32; 2]; 2], [f32; 2]), repeat: bool) -> Lattice {
    let mut lattice = Lattice::default();
    let [[a, b], [c, d]] = columns;
    let det = a * d - c * b;
    if !(det.abs() > MIN_MAP_DETERMINANT && det.is_finite() && shift.iter().all(|value| value.is_finite())) {
        return lattice;
    }

    // Texture coordinates → the window: undo the shift, then the map
    let to_window = |t: [f32; 2]| -> Pos2 {
        let (x, y) = (t[0] - shift[0], t[1] - shift[1]);
        let (u, v) = ((d * x - c * y) / det, (a * y - b * x) / det);
        pos2(rect.left() + u * rect.width(), rect.top() + v * rect.height())
    };
    let to_texture = |u: f32, v: f32| -> [f32; 2] { [a * u + c * v + shift[0], b * u + d * v + shift[1]] };
    let corners = [to_texture(0.0, 0.0), to_texture(1.0, 0.0), to_texture(0.0, 1.0), to_texture(1.0, 1.0)];
    let low = |axis: usize| corners.iter().map(|corner| corner[axis]).fold(f32::INFINITY, f32::min).floor() as i32;
    let high = |axis: usize| corners.iter().map(|corner| corner[axis]).fold(f32::NEG_INFINITY, f32::max).ceil() as i32;
    let span = |first: i32, last: i32| if repeat { first..last.min(first.saturating_add(PREVIEW_MAX_SPAN)) } else { first.max(0)..last.min(1) };

    // Subpixel repeats use the mean checker shade across the window
    if repeat && (0..2).any(|axis| high(axis).saturating_sub(low(axis)) > PREVIEW_MAX_SPAN) {
        lattice.cells.push((vec![rect.left_top(), rect.right_top(), rect.right_bottom(), rect.left_bottom()], Shade::Mean));
    }
    for tile_x in span(low(0), high(0)) {
        for tile_y in span(low(1), high(1)) {
            for (cell_x, cell_y) in TILE_CELLS {
                let (x0, y0) = (tile_x as f32 + f32::from(cell_x) * CELL_SIDE, tile_y as f32 + f32::from(cell_y) * CELL_SIDE);
                let cell = [[x0, y0], [x0 + CELL_SIDE, y0], [x0 + CELL_SIDE, y0 + CELL_SIDE], [x0, y0 + CELL_SIDE]].map(to_window);
                let shade = if (cell_x + cell_y) % 2 == 0 { Shade::Light } else { Shade::Dark };
                lattice.cells.push((cell.to_vec(), shade));
            }
            let (x, y) = (tile_x as f32, tile_y as f32);
            lattice.tiles.push([[x, y], [x + 1.0, y], [x + 1.0, y + 1.0], [x, y + 1.0]].map(to_window).to_vec());
        }
    }
    lattice
}

/// The window preview for any linear map: window point (u, v) shows the texture at `columns[0] · u + columns[1] · v + shift`; without `repeat` only tile 0..1
pub(crate) fn lattice_preview(cx: &ContentPainterCx, rect: Rect, map: ([[f32; 2]; 2], [f32; 2]), repeat: bool) {
    let pieces = lattice(rect, map, repeat);
    cx.clipped(rect, |cx| {
        cx.with_draw(|draw| {
            let ink = Ink::of(draw);
            draw.fill(&square(rect), ink.field);
            for (cell, shade) in pieces.cells {
                let shape = PaintShape::Polygon(cell);
                match shade {
                    Shade::Light => draw.fill(&shape, ink.light),
                    Shade::Dark => draw.fill(&shape, ink.dark),
                    Shade::Mean => {
                        draw.fill(&shape, ink.dark);
                        draw.faded(CHECKER_MEAN, |draw| draw.fill(&shape, ink.light));
                    }
                }
            }
            for tile in pieces.tiles {
                draw.stroke(&PaintShape::Polygon(tile), StrokeWidth::Thin, ink.accent);
            }
            draw.stroke(&square(rect), StrokeWidth::Thin, ink.edge);
        });
    });
}

/// The margin inside a small setting picture, in points
const PICTURE_INSET: f32 = 3.0;

/// Depth culling's hidden part, as a share of its picture's height
const DEPTH_UNDER_SHARE: f32 = 0.45;

/// The arrow glyph's size in the Depth picture
const DEPTH_ARROW_SIZE: f32 = 9.0;

/// The Angle picture's radius, as a share of its width
const ANGLE_RADIUS_SHARE: f32 = 0.45;

/// Corner radius of the crop picture's shape
const CROP_SHAPE_CORNER_RADIUS: u8 = 3;

/// Corner radius of a fill that reaches a picture's edges
const PICTURE_CORNER_RADIUS: u8 = 2;

/// Where the depth picture's surface sits, as a share of its height from the top
const DEPTH_SURFACE_SHARE: f32 = 0.25;

/// Points what lies under the surface reaches past its share, so it still reads at small sizes
const DEPTH_UNDER_EXTRA: f32 = 2.0;

/// How far the backface picture's face stays inside the picture's sides
const BACKFACE_SIDE_INSET: f32 = 2.0;

/// Shape crop: the projection inside its shape only, or past it too
pub(crate) fn crop_picture(cx: &ContentPainterCx, rect: Rect, crop: ShapeCrop) {
    let inner = PaintShape::Rect(rect.shrink(PICTURE_INSET), CornerRadius::same(CROP_SHAPE_CORNER_RADIUS));
    cx.with_draw(|draw| {
        let ink = Ink::of(draw);
        match crop {
            ShapeCrop::Cropped => draw.fill(&inner, ink.accent_shade),
            ShapeCrop::ExtendsOutside => draw.fill(&PaintShape::Rect(rect, CornerRadius::same(PICTURE_CORNER_RADIUS)), ink.accent_shade),
        }
        draw.stroke(&inner, StrokeWidth::Thin, ink.text);
    });
}

/// Depth culling, seen from the side: the surface the projection lands on and what lies under it
pub(crate) fn depth_picture(cx: &ContentPainterCx, rect: Rect) {
    let top = rect.top() + rect.height() * DEPTH_SURFACE_SHARE;
    let under = Rect::from_min_max(pos2(rect.left(), top), pos2(rect.right(), top + rect.height() * DEPTH_UNDER_SHARE + DEPTH_UNDER_EXTRA));
    let arrow = Rect::from_center_size(pos2(rect.center().x, rect.top() + PICTURE_INSET), vec2(DEPTH_ARROW_SIZE, DEPTH_ARROW_SIZE));
    cx.with_draw(|draw| {
        let ink = Ink::of(draw);
        draw.fill(&PaintShape::Rect(under, CornerRadius::same(PICTURE_CORNER_RADIUS)), ink.accent_shade);
        draw.stroke(&PaintShape::Path(vec![pos2(rect.left(), top), pos2(rect.right(), top)]), StrokeWidth::Thin, ink.text);
        draw.icon(arrow, &IconSpec::svg(IconId::new("arrow_down")).color(ink.accent));
    });
}

/// Backface culling: a face turned away, darker while culled
pub(crate) fn backface_picture(cx: &ContentPainterCx, rect: Rect, on: bool) {
    let (left, apex, right) = (
        pos2(rect.left() + BACKFACE_SIDE_INSET, rect.bottom() - PICTURE_INSET),
        pos2(rect.center().x, rect.top() + PICTURE_INSET),
        pos2(rect.right() - BACKFACE_SIDE_INSET, rect.bottom() - PICTURE_INSET),
    );
    cx.with_draw(|draw| {
        let ink = Ink::of(draw);
        draw.fill(&PaintShape::Polygon(vec![left, apex, right]), if on { ink.accent_shade } else { ink.accent });
        draw.stroke(&PaintShape::Path(vec![apex, right]), StrokeWidth::Thin, ink.text);
    });
}

/// Points around the Angle picture's arc per full turn
const ARC_POINTS: usize = 48;

/// The angle and ring pictures start at the top: a quarter turn back from +x (egui's y points down), in turns
const TOP_START_TURNS: f32 = 0.25;

/// A cylindrical projection's Angle seen from above: the slice of a turn one repeat spans
pub(crate) fn angle_picture(cx: &ContentPainterCx, rect: Rect, degrees: f32) {
    let center = rect.center();
    let radius = rect.width() * ANGLE_RADIUS_SHARE;
    let sweep = degrees.clamp(0.0, FULL_TURN_DEGREES) / FULL_TURN_DEGREES;
    cx.with_draw(|draw| {
        let ink = Ink::of(draw);
        if sweep >= 1.0 {
            draw.fill(&PaintShape::Circle(center, radius), ink.accent);
        } else {
            let steps = ((ARC_POINTS as f32 * sweep).ceil() as usize).max(1);
            let mut points = vec![center];
            for step in 0..=steps {
                let turn = (step as f32 / steps as f32 * sweep - TOP_START_TURNS) * std::f32::consts::TAU;
                points.push(pos2(center.x + radius * turn.cos(), center.y + radius * turn.sin()));
            }

            // A slice wider than half a turn is not convex: fill it as a fan from the centre
            for pair in points[1..].windows(2) {
                draw.fill(&PaintShape::Polygon(vec![center, pair[0], pair[1]]), ink.accent);
            }
        }
        draw.stroke(&PaintShape::Circle(center, radius), StrokeWidth::Thin, ink.border);
    });
}

/// How much of the preview an unpulled frame spans per mesh diagonal of its side (a new warp's frame round a ball spans about 0.62)
const WARP_SPAN_PER_DIAGONAL: f32 = 1.07;
/// The least and most of the preview a frame's side spans
const WARP_SPAN_RANGE: std::ops::RangeInclusive<f32> = 0.05..=0.95;

/// Radius of a warp preview's corner handle
const WARP_HANDLE_RADIUS: f32 = 3.5;

/// A warp's frame with its corners where they are pulled, the checker bending with them and laid as `placement` lays the image (tiling, rotation, offset); `size` is the frame's width and height in mesh diagonals, `turn` its turn round its normal (degrees), so resizing or turning the frame shows
pub(crate) fn warp_preview(cx: &ContentPainterCx, rect: Rect, corners: [[f32; 2]; 4], size: [f32; 2], turn: f32, placement: Placement) {
    let span = size.map(|side| (side * WARP_SPAN_PER_DIAGONAL).clamp(*WARP_SPAN_RANGE.start(), *WARP_SPAN_RANGE.end()));
    let (sin, cos) = turn.to_radians().sin_cos();

    // Across and up in frame sizes from its centre -> turned -> the square
    let edge = corners.map(|[x, y]| {
        let (x, y) = (x * span[0], y * span[1]);
        let (x, y) = (x * cos - y * sin, x * sin + y * cos);
        pos2(rect.center().x + x * rect.width(), rect.center().y - y * rect.height())
    });
    cx.clipped(rect, |cx| {
        cx.with_draw(|draw| {
            let ink = Ink::of(draw);
            draw.fill(&square(rect), ink.field);
            for (outline, lit) in warp_checker(edge, placement) {
                draw.fill(&PaintShape::Polygon(outline), if lit { ink.light } else { ink.dark });
            }
            draw.stroke(&PaintShape::Polygon(edge.to_vec()), StrokeWidth::Medium, ink.accent);
            for corner in edge {
                let handle = PaintShape::Circle(corner, WARP_HANDLE_RADIUS);
                draw.fill(&handle, ink.text);
                draw.stroke(&handle, StrokeWidth::Thin, ink.accent);
            }
            draw.stroke(&square(rect), StrokeWidth::Thin, ink.edge);
        });
    });
}

/// The ring's radius, in the picture's widths
const RING_RADIUS: f32 = 0.34;

/// The radius of the axis's dot at the ring's centre
const RING_AXIS_DOT: f32 = 2.0;

/// The radius of each copy's dot on the ring
const RING_COPY_DOT: f32 = 3.5;

/// The straight pieces the ring is drawn with
const RING_SEGMENTS: usize = 64;

/// Radial copies seen along their axis: the axis at the centre (its data colour), the original at the top and the other copies (accent) round the ring, spaced as the engine spaces them
pub(crate) fn ring_picture(cx: &ContentPainterCx, rect: Rect, symmetry: &FillSymmetry, axis: DataChannel) {
    let center = rect.center();
    let radius = rect.width() * RING_RADIUS;
    let at = |degrees: f32| {
        let turn = (degrees - TOP_START_TURNS * FULL_TURN_DEGREES).to_radians();
        center + vec2(turn.cos(), turn.sin()) * radius
    };

    // Use the engine's clamped span for the radial ring
    let ring_end = symmetry.span.clamp(0.0, FULL_TURN_DEGREES);
    let ring: Vec<Pos2> = (0..=RING_SEGMENTS).map(|k| at(ring_end * k as f32 / RING_SEGMENTS as f32)).collect();
    cx.with_draw(|draw| {
        let ink = Ink::of(draw);
        draw.fill(&square(rect), ink.field);
        draw.stroke(&PaintShape::Path(ring), StrokeWidth::Thin, ink.divider);
        draw.fill(&PaintShape::Circle(center, RING_AXIS_DOT), draw.role(|colors| axis.token(&colors.data)));
        for (k, degrees) in copy_angles(symmetry).enumerate() {
            draw.fill(&PaintShape::Circle(at(degrees), RING_COPY_DOT), if k == 0 { ink.text } else { ink.accent });
        }
    });
}

/// The degrees each radial copy of `symmetry` turns, the original's 0 first, from the engine's count and spacing
fn copy_angles(symmetry: &FillSymmetry) -> impl Iterator<Item = f32> {
    let step = symmetry.step();
    (0..symmetry.copies()).map(move |k| k as f32 * step)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A repeating map far denser than the tiles drawn (Scaling 64 turned 45°) still fills the whole window, its far corner too
    #[test]
    fn a_dense_repeating_preview_leaves_no_bare_field() {
        use texturecraft_engine::core::TileTransform;

        let transform = TileTransform { scaling: [64.0, 64.0], rotation: 45.0, ..TileTransform::LIBRARY };
        let rect = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(100.0, 100.0));
        let pieces = lattice(rect, transform.affine(), true);

        // Whether a shaded piece covers `point`: it lies on the same side of every edge of a convex piece
        let covered = |point: Pos2| {
            pieces.cells.iter().any(|(corners, _)| {
                let side = |index: usize| {
                    let (from, to) = (corners[index], corners[(index + 1) % corners.len()]);
                    (to - from).x * (point - from).y - (to - from).y * (point - from).x
                };
                let sides: Vec<f32> = (0..corners.len()).map(side).collect();
                sides.iter().all(|side| *side >= 0.0) || sides.iter().all(|side| *side <= 0.0)
            })
        };
        for corner in [pos2(1.0, 1.0), pos2(99.0, 1.0), pos2(1.0, 99.0), pos2(99.0, 99.0)] {
            assert!(covered(corner), "the preview fills {corner:?}");
        }
    }

    /// The UV view stands still: the checker slides with the Offset as on the model, and the filled dot (the window's middle, carried) slides with it, the way a drag moves them
    #[test]
    fn the_uv_view_stands_still_and_the_dot_slides_with_the_checker() {
        let placement = |offset: [f32; 2]| Placement { tiling: [2.0, 2.0], rotation: 30.0, offset };
        let (still, rest) = slid_window(placement([0.0, 0.0]));

        assert_eq!(rest, [0.5, 0.5], "at Offset 0 the dot sits in the ring");

        let slid = placement([-0.25, 0.0]);
        let (columns, dot) = slid_window(slid);
        assert_eq!(columns, still, "the view never zooms or turns for the Offset");

        // A pad drag right lowers the Offset: the dot goes right, an eighth of the window along the turned U
        let expected = [0.5 + 0.125 * 30f32.to_radians().cos(), 0.5 - 0.125 * 30f32.to_radians().sin()];
        assert!((dot[0] - expected[0]).abs() < 1e-5 && (dot[1] - expected[1]).abs() < 1e-5, "{dot:?} vs {expected:?}");

        // The checker point under the middle at Offset 0 shows under the dot now
        let [[a, b], [c, d]] = columns;
        let texture_at = |[u, v]: [f32; 2], offset: [f32; 2]| [a * u + c * v + offset[0], b * u + d * v + offset[1]];
        let (before, after) = (texture_at([0.5, 0.5], [0.0, 0.0]), texture_at(dot, slid.offset));
        assert!((before[0] - after[0]).abs() < 1e-5 && (before[1] - after[1]).abs() < 1e-5, "{before:?} vs {after:?}");
    }
}
