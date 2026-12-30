//! The 2D view's UV tile marks over a UV tile set: the U axis along the bottom of tile 1001 and the V axis up its left
//! edge, an outline round each tile the set paints, and each tile's UDIM number in a small box at its lower-left corner (dimmer for tiles the set does not paint).
//! The grid lines are the framework's `CanvasGrid`, one line per tile; the label naming the tile under the pointer is
//! [`hover_label`], a member of the view's furniture.

use craft::behavior::kurbo::{Point, Rect as DocRect};
use craft::behavior::{CanvasView, Input, Metrics};
use craft::ui::canvas::canvas_space;
use craft::ui::contract::{Access, Common, Component, Cx, MeasureCx, PaintUi, Props as _, Role};
use craft::ui::primitives::{Draw, PaintShape, StrokeWidth, TextRun};
use craft::ui::runtime::env::Label;
use craft::ui::style::{ComponentStyle, StyleColor, StyleCx, TypeRole, UiTokens};
use egui::{CornerRadius, Pos2, Rect, Response, Vec2, pos2};
use texturecraft_engine::Session;
use texturecraft_engine::core::TextureSet;
use texturecraft_engine::core::project::TileGrid;

/// How much of the lettering's strength an empty tile's number keeps
const EMPTY_NUMBER_STRENGTH: f32 = 0.45;

/// The farthest block from the atlas's origin the marks number, so a view far off the atlas stays in `i32`
const MAX_BLOCK_OFFSET: f64 = 100_000.0;

/// UDIM number at the block offset from the atlas’s top left, including valid tiles outside the atlas.
pub(crate) fn udim_of(grid: TileGrid, block_x: i32, block_y: i32) -> Option<u32> {
    let column = (grid.col as i32).checked_add(block_x)?;
    let row = (grid.row as i32).checked_sub(block_y)?;

    ((0..=9).contains(&column) && (0..=99).contains(&row)).then(|| (1001 + column + 10 * row) as u32)
}

/// One tile's size in atlas texels: the atlas split into the grid's blocks.
fn block_texels(set: &TextureSet, grid: TileGrid) -> (f64, f64) {
    let (width, height) = set.size();
    (f64::from(width.max(1)) / f64::from(grid.cols.max(1)), f64::from(height.max(1)) / f64::from(grid.rows.max(1)))
}

/// The UDIM tile the set paints under screen point `pointer` of `view`, a view of the set's atlas in texels. Every
/// tile fills its whole block, whatever its resolution.
pub(crate) fn tile_under(view: &CanvasView, set: &TextureSet, grid: TileGrid, pointer: Pos2) -> Option<u32> {
    let at = view.to_doc(pointer);
    let (block_width, block_height) = block_texels(set, grid);
    let (column, row) = (at.x / block_width, at.y / block_height);
    if !(column.abs() <= MAX_BLOCK_OFFSET && row.abs() <= MAX_BLOCK_OFFSET) {
        return None;
    }
    udim_of(grid, column.floor() as i32, row.floor() as i32).filter(|udim| set.uv_tiles.contains(udim))
}

/// The label in the 2D view's bottom-left corner: the texture set and, in a UV tile set with tile info on, the tile
/// under the pointer ("<set> - <tile>"). A set that is not tiled shows its name alone; a tiled set with tile info off
/// shows none.
pub(crate) fn hover_label(session: &Session, tile_info: bool, view: &CanvasView, hover: Option<Pos2>) -> Option<String> {
    let set = session.doc.project.texture_sets.get(session.ts())?;
    let grid = set.tile_grid();
    let tile = grid.and_then(|grid| tile_under(view, set, grid, hover?));
    hover_label_text(&set.name, grid.is_some(), tile_info, tile)
}

/// [`hover_label`]'s text for a set called `name`
fn hover_label_text(name: &str, tiled: bool, tile_info: bool, tile: Option<u32>) -> Option<String> {
    match (tiled, tile_info, tile) {
        (false, ..) => Some(name.to_owned()),
        (true, false, _) => None,
        (true, true, Some(tile)) => Some(format!("{name} - {tile}")),
        (true, true, None) => Some(name.to_owned()),
    }
}

/// The style of the tile marks: the axes in the theme's red and green data colours, the numbers in the overlay ink on
/// a halo box.
#[derive(Clone, Debug, PartialEq, ComponentStyle)]
#[non_exhaustive]
pub(crate) struct UvTileMarksStyle {
    #[style(metrics)]
    metrics: Metrics,
    /// The U axis.
    u_axis: StyleColor,
    /// The V axis.
    v_axis: StyleColor,
    /// The outline of each tile the set paints.
    outline: StyleColor,
    /// A tile number.
    number: StyleColor,
    /// The box under a tile number, so it reads on any texture.
    halo: StyleColor,
    /// The number box's inset from the tile's corner and its padding around the number.
    inset: f32,
    /// The number box's corners.
    corner: CornerRadius,
}

/// The U and V axes and the UDIM numbers of a UV tile set's tiles over the 2D view, which shows the set's atlas in
/// texels. Display only.
#[derive(craft::ui::contract::Component)]
#[component(canvas_control, content_painter, sample = sample_marks)]
pub(crate) struct UvTileMarks {
    #[common]
    common: Common,
    grid: TileGrid,
    /// One tile's size in atlas texels.
    block: (f64, f64),
    /// The tiles the set paints, by UDIM number.
    tiles: Vec<u32>,
    /// Whether the tiles' numbers show (the view header's tile info).
    numbers: bool,
}

impl UvTileMarks {
    /// The marks of `set`, tiled by `grid`, named `label`; with `numbers` the tiles in view carry their UDIM numbers.
    pub(crate) fn new(label: impl Into<Label>, set: &TextureSet, grid: TileGrid, numbers: bool) -> Self {
        let mut tiles = set.uv_tiles.clone();
        tiles.sort_unstable();
        UvTileMarks { common: Common::new(), grid, block: block_texels(set, grid), tiles, numbers }.label(label)
    }
}

/// The suite's instance: tiles 1001, 1002 and 1011 of a 2 × 2 grid, numbered.
fn sample_marks() -> UvTileMarks {
    let mut set = TextureSet::new("Tiles", 0, 128);
    set.uv_tiles = vec![1001, 1002, 1011];
    let grid = set.tile_grid().unwrap_or(TileGrid { col: 0, row: 1, cols: 2, rows: 2 });
    UvTileMarks::new("UV tiles", &set, grid, true)
}

impl Component for UvTileMarks {
    const ROLE: Role = Role::GROUP;
    const ALT_ROLES: &'static [Role] = &[Role::None];
    const INPUT: Input = Input::Display;
    const PARTS: bool = false;
    const STOPS: bool = false;
    const OVERLAYS: bool = false;
    type Style = UvTileMarksStyle;
    type Output = Response;

    fn style(cx: &StyleCx<'_>, _: UvTileMarksStyleKey) -> UvTileMarksStyle {
        let colors = &cx.tokens.color;
        UvTileMarksStyle {
            metrics: Metrics::new(),
            u_axis: cx.color(colors.data.red),
            v_axis: cx.color(colors.data.green),
            outline: cx.color(colors.overlay.grid),
            number: cx.color(colors.overlay.handle_fill),
            halo: cx.color(colors.overlay.halo),
            inset: cx.tokens.space.gap.tight,
            corner: UiTokens::corner(cx.tokens.shape.radius.sm),
        }
    }

    fn measure(&mut self, _: &MeasureCx<'_, Self>) -> Vec2 {
        Vec2::ZERO
    }

    fn paint(&mut self, ui: &mut PaintUi<'_>, cx: &Cx<'_, Self>) {
        let Some(space) = canvas_space(&cx.env) else { return };
        let view = space.view;
        let visible = view.visible();
        let draw = ui.draw();
        let (block_width, block_height) = self.block;

        // The UV origin is the lower-left corner of tile 1001: the U axis runs along its bottom edge, the V axis up its
        // left edge, each across the whole view
        let origin = self.grid.to_atlas([0.0, 1.0]);
        let origin =
            Point::new(f64::from(origin[0]) * block_width * f64::from(self.grid.cols), f64::from(origin[1]) * block_height * f64::from(self.grid.rows));
        let axis = |from: Point, to: Point, color: StyleColor| {
            draw.stroke(&PaintShape::Path(vec![view.to_screen(from), view.to_screen(to)]), StrokeWidth::Medium, color);
        };
        axis(Point::new(visible.x0, origin.y), Point::new(visible.x1, origin.y), cx.style.u_axis);
        axis(Point::new(origin.x, visible.y0), Point::new(origin.x, visible.y1), cx.style.v_axis);

        // Each tile the set paints, outlined: every tile fills its whole block, whatever its resolution
        for udim in &self.tiles {
            let Some((block_x, block_y)) = self.grid.block(*udim) else { continue };
            let (x0, y0) = (f64::from(block_x) * block_width, f64::from(block_y) * block_height);
            let tile = DocRect::new(x0, y0, x0 + block_width, y0 + block_height);
            draw.stroke(&PaintShape::Polygon(view.quad(tile).to_vec()), StrokeWidth::Thin, cx.style.outline);
        }

        // Numbers only where a tile is wider on screen than a number's box and its inset, which also bounds how many there are
        let box_size = number_box_size(&draw, cx.style);
        if !self.numbers || block_width * view.zoom <= f64::from(box_size.x + cx.style.inset) {
            return;
        }
        let blocks = |low: f64, high: f64, step: f64| {
            let block = |value: f64| (value / step).floor().clamp(-MAX_BLOCK_OFFSET, MAX_BLOCK_OFFSET) as i32;
            block(low)..=block(high)
        };
        let shown = view.rect.expand(box_size.max_elem() + cx.style.inset);
        for block_y in blocks(visible.y0, visible.y1, block_height) {
            for block_x in blocks(visible.x0, visible.x1, block_width) {
                let Some(udim) = udim_of(self.grid, block_x, block_y) else { continue };
                let corner = view.to_screen(Point::new(f64::from(block_x) * block_width, (f64::from(block_y) + 1.0) * block_height));
                if !shown.contains(corner) {
                    continue;
                }
                if self.tiles.binary_search(&udim).is_ok() {
                    number_box(&draw, corner, udim, cx.style);
                } else {
                    draw.faded(EMPTY_NUMBER_STRENGTH, |draw| number_box(draw, corner, udim, cx.style));
                }
            }
        }
    }

    fn access(&self, access: &mut Access, _: &Cx<'_, Self>) {
        access.role(Role::None);
    }

    fn finish(self, cx: Cx<'_, Self>) -> Response {
        cx.response.clone()
    }
}

/// The size of a tile number's box: UDIM numbers are four digits, so one sample sizes them all.
fn number_box_size(draw: &Draw<'_>, style: &UvTileMarksStyle) -> Vec2 {
    let run = TextRun::new("1001").role(TypeRole::Caption).color(style.number);
    draw.layout(&run, f32::INFINITY).size() + Vec2::splat(style.inset) * 2.0
}

/// `udim` in a small box whose lower-left corner is the style's inset from the tile's lower-left corner at `corner`
fn number_box(draw: &Draw<'_>, corner: Pos2, udim: u32, style: &UvTileMarksStyle) {
    let run = TextRun::new(udim.to_string()).role(TypeRole::Caption).color(style.number);
    let layout = draw.layout(&run, f32::INFINITY);
    let padding = Vec2::splat(style.inset);
    let box_size = layout.size() + padding * 2.0;
    let rect = Rect::from_min_size(pos2(corner.x + style.inset, corner.y - style.inset - box_size.y), box_size);
    draw.fill(&PaintShape::Rect(rect, style.corner), style.halo);
    draw.galley(rect.min + padding, &layout);
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft::ui::canvas::{CanvasSpace, with_canvas_space};
    use craft::ui::contract::Show as _;
    use craft::ui::testing::Fixture;
    use egui::vec2;

    fn grid() -> TileGrid {
        // Tiles 1001, 1002 and 1011: two columns, two rows
        TileGrid::of(&[1001, 1002, 1011]).unwrap()
    }

    /// Tiles 1001, 1002 and 1011 of a square atlas
    fn tiled_set() -> TextureSet {
        let mut set = TextureSet::new("Tiles", 0, 128);
        set.uv_tiles = vec![1001, 1002, 1011];
        let (width, height) = set.size();
        assert_eq!(width, height, "the tests' views assume a square atlas");
        set
    }

    /// A 400 × 400 point view with the atlas across its middle 200 points, turned `degrees` clockwise
    fn view_of(set: &TextureSet, degrees: f64) -> CanvasView {
        let (width, height) = set.size();
        let center = Point::new(f64::from(width) / 2.0, f64::from(height) / 2.0);
        CanvasView::new(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 400.0)), center, 200.0 / f64::from(width)).rotation(degrees)
    }

    #[test]
    fn far_offscreen_tiles_do_not_overflow_the_atlas_origin() {
        let offset_grid = TileGrid::of(&[1012]).unwrap();

        assert_eq!(udim_of(offset_grid, i32::MAX, 0), None);
        assert_eq!(udim_of(offset_grid, 0, i32::MIN), None);
        assert_eq!(udim_of(offset_grid, 0, 0), Some(1012));
    }

    #[test]
    fn blocks_are_numbered_like_udim_tiles_also_outside_the_grid() {
        let grid = grid();
        assert_eq!((udim_of(grid, 0, 1), udim_of(grid, 1, 1), udim_of(grid, 0, 0), udim_of(grid, 1, 0)), (Some(1001), Some(1002), Some(1011), Some(1012)));
        assert_eq!(udim_of(grid, 2, 1), Some(1003));
        assert_eq!(udim_of(grid, 0, 2), None, "below tile 1001 is no UDIM tile");
        assert_eq!(udim_of(grid, -1, 1), None, "left of column 0");
        assert_eq!(udim_of(grid, 10, 1), None, "past column 9");
    }

    #[test]
    fn the_tile_under_the_pointer_is_one_the_set_paints() {
        let mut set = tiled_set();
        let grid = set.tile_grid().unwrap();
        let view = view_of(&set, 0.0);

        // The atlas spans 100..300 on both axes: 1011 top-left, 1012 top-right (empty), 1001 bottom-left, 1002 bottom-right
        assert_eq!(tile_under(&view, &set, grid, pos2(150.0, 250.0)), Some(1001));
        assert_eq!(tile_under(&view, &set, grid, pos2(250.0, 250.0)), Some(1002));
        assert_eq!(tile_under(&view, &set, grid, pos2(150.0, 150.0)), Some(1011));
        assert_eq!(tile_under(&view, &set, grid, pos2(250.0, 150.0)), None, "1012 is empty");
        assert_eq!(tile_under(&view, &set, grid, pos2(20.0, 20.0)), None, "outside the atlas");

        // A tile of another resolution still fills its whole block
        set.tile_resolutions.insert(1002, 64);
        let view = view_of(&set, 0.0);
        assert_eq!(tile_under(&view, &set, grid, pos2(290.0, 290.0)), Some(1002));
        set.tile_resolutions.insert(1002, 256);
        let view = view_of(&set, 0.0);
        assert_eq!(tile_under(&view, &set, grid, pos2(190.0, 290.0)), Some(1001));
    }

    #[test]
    fn the_hover_label_finds_the_tile_under_the_cursor_in_a_turned_view() {
        let set = tiled_set();
        let grid = set.tile_grid().unwrap();

        // A quarter turn clockwise brings 1001, the atlas's bottom-left tile, to the view's top-left quadrant
        let turned = view_of(&set, 90.0);
        assert_eq!(tile_under(&turned, &set, grid, pos2(150.0, 150.0)), Some(1001));
        assert_eq!(tile_under(&turned, &set, grid, pos2(250.0, 250.0)), None, "1012 lands bottom-right and is empty");
        assert_eq!(tile_under(&view_of(&set, 0.0), &set, grid, pos2(150.0, 150.0)), Some(1011), "upright, the same point is over 1011");
    }

    /// The numbers the marks of the tiled set paint over the upright view, each with how opaque its ink paints: the
    /// strongest alpha its glyphs' vertices carry (where a painter's fade lands) times the text shape's opacity
    fn painted_numbers() -> Vec<(String, f32)> {
        let set = tiled_set();
        let grid = set.tile_grid().unwrap();
        let view = view_of(&set, 0.0);
        let mut fixture = Fixture::new(move |ui| {
            with_canvas_space(ui, CanvasSpace::new(view, ui.pixels_per_point()), |ui| {
                let _ = UvTileMarks::new("UV tiles", &set, grid, true).show_at(ui, view.rect);
            });
        });
        let shapes = fixture.frame_shapes();
        let mut flat = Vec::new();
        let mut stack: Vec<egui::Shape> = shapes;
        while let Some(shape) = stack.pop() {
            match shape {
                egui::Shape::Vec(inner) => stack.extend(inner),
                other => flat.push(other),
            }
        }
        flat.into_iter()
            .filter_map(|shape| match shape {
                egui::Shape::Text(text) => {
                    let vertices = text.galley.rows.iter().flat_map(|row| row.row.visuals.mesh.vertices.iter());
                    let alpha = vertices.map(|vertex| vertex.color.a()).max().unwrap_or(0);
                    Some((text.galley.text().to_owned(), f32::from(alpha) * text.opacity_factor))
                }
                _ => None,
            })
            .collect()
    }

    /// The open straight lines (two points) the marks of the tiled set stroke over `view`: the axes, not the closed
    /// tile outlines
    fn open_lines(view: CanvasView) -> Vec<[Pos2; 2]> {
        let set = tiled_set();
        let grid = set.tile_grid().unwrap();
        let mut fixture = Fixture::new(move |ui| {
            with_canvas_space(ui, CanvasSpace::new(view, ui.pixels_per_point()), |ui| {
                let _ = UvTileMarks::new("UV tiles", &set, grid, true).show_at(ui, view.rect);
            });
        });
        let mut stack: Vec<egui::Shape> = fixture.frame_shapes();
        let mut lines = Vec::new();
        while let Some(shape) = stack.pop() {
            match shape {
                egui::Shape::Vec(inner) => stack.extend(inner),
                egui::Shape::LineSegment { points, .. } => lines.push(points),
                egui::Shape::Path(path) if !path.closed && path.points.len() == 2 => lines.push([path.points[0], path.points[1]]),
                _ => {}
            }
        }
        lines
    }

    #[test]
    fn the_u_axis_runs_along_the_bottom_of_tile_1001_and_the_v_axis_up_its_left_edge_across_the_view() {
        let set = tiled_set();
        let (_, height) = set.size();
        let view = view_of(&set, 0.0);
        let lines = open_lines(view);

        // Tile 1001 is the atlas's bottom-left block: the UV origin is its lower-left corner
        let origin = view.to_screen(Point::new(0.0, f64::from(height)));
        let near = |a: f32, b: f32| (a - b).abs() < 0.5;
        let u_axis = lines.iter().any(|[a, b]| near(a.y, origin.y) && near(b.y, origin.y) && (b.x - a.x).abs() >= view.rect.width() - 0.5);
        let v_axis = lines.iter().any(|[a, b]| near(a.x, origin.x) && near(b.x, origin.x) && (b.y - a.y).abs() >= view.rect.height() - 0.5);
        assert!(u_axis, "the U axis runs along tile 1001's bottom edge across the whole view: origin {origin:?}, lines {lines:?}");
        assert!(v_axis, "the V axis runs up tile 1001's left edge across the whole view: origin {origin:?}, lines {lines:?}");
    }

    #[test]
    fn each_tile_gets_its_number_and_an_empty_neighbour_a_dimmer_one() {
        let numbers = painted_numbers();
        let alpha_of = |text: &str| numbers.iter().find(|(shown, _)| shown == text).map(|(_, alpha)| *alpha);
        let painted: Vec<f32> =
            ["1001", "1002", "1011"].iter().map(|tile| alpha_of(tile).unwrap_or_else(|| panic!("{tile} is numbered: {numbers:?}"))).collect();

        // 1012 sits right of 1011 in the grid's bounding box and is not painted
        let empty = alpha_of("1012").expect("the empty tile's number");
        assert!(painted.iter().all(|alpha| empty < *alpha), "the empty tile's number is dimmer: {empty} against {painted:?}");
    }
}
