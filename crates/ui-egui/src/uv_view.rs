//! The 2D (UV) view's view state: the saved view in the user's state, the framework `CanvasView` the pane shows the
//! atlas through, its zoom scheme, the one conversion to the renderer's UV frame terms, F's framing and the Alt chords
//! that turn, zoom and pan it.
//!
//! The document of the 2D canvas is the active texture set's atlas in texels: `CanvasView::center` is the texel drawn
//! at the pane's centre and `CanvasView::zoom` screen points per texel.
//!
//! Zoom levels in "fit units" are the renderer's (`texturecraft_render::uv_view_scale`): 1 puts the atlas's longer
//! side across 0.92 of the pane's shorter side. The zoom scheme's 100 % is that fit, so the range
//! `UV_VIEW_MIN_ZOOM..=UV_VIEW_MAX_ZOOM` keeps meaning what it means to the renderer. The saved view keeps its zoom in
//! fit units, so a layout change or a window resize refits the texture to the new pane; only a divider drag keeps the
//! texture's screen size ([`SavedUvView::follow_divider`]).
// PLAN: `mod uv_view;` in lib.rs (beside the removed `mod uv_view_map;`) is hub-lib's line.

use craft::behavior::canvas::zoom;
use craft::behavior::kurbo::{Point, Size};
use craft::behavior::{CancelReason, CanvasView, ZoomFloor, ZoomScheme};
use craft::ui::canvas::{CanvasSpace, CanvasTool, ToolAction, ToolContext, ToolPath, ToolPointer};
use craft::ui::primitives::Draw;
use egui::{Pos2, Rect};
use serde::{Deserialize, Serialize};
use texturecraft_engine::core::{BlockScales, TextureSet};
use texturecraft_engine::geom::glam::Vec2;
use texturecraft_render::{UV_VIEW_MAX_ZOOM, UV_VIEW_MIN_ZOOM, ViewKind};

/// Share of the pane's shorter side the atlas's longer side takes at fit zoom 1 (`uv_view_scale`'s 0.92).
const FIT_SHARE: f64 = 0.92;

/// Zoom In and Zoom Out steps of the 2D view, in fit units: doubling from the floor's neighbourhood to the ceiling's,
/// as the 2D view has no ladder of its own and its wheel and drag zoom are continuous.
const UV_ZOOM_RUNGS: [f64; 17] =
    [1.0 / 256.0, 1.0 / 128.0, 1.0 / 64.0, 1.0 / 32.0, 1.0 / 16.0, 0.125, 0.25, 0.5, 1.0, 2.0, 4.0, 8.0, 16.0, 32.0, 64.0, 128.0, 200.0];

/// Alt+right drag: change of the log zoom per point dragged right and per point dragged down. Fitted to the reference
/// app's measurements: 100 points right 760 -> 860 px, 100 points up 760 -> 704 px.
const DRAG_ZOOM_PER_POINT_RIGHT: f64 = 0.001236;
const DRAG_ZOOM_PER_POINT_DOWN: f64 = 0.00077;

/// Step of an Alt+Shift+left drag's turn, in degrees.
const SNAP_DEGREES: f64 = 90.0;

/// The 2D view as the user's state keeps it: the texel at the pane's centre, the zoom in fit units of whatever pane
/// shows it and the turn in degrees clockwise on screen. A zoom that is not a positive number (the default) is a view
/// never placed: the pane shows it fitted, at fit zoom 1 about the atlas's centre.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SavedUvView {
    /// The texel drawn at the pane's centre, in atlas texels.
    pub center: [f64; 2],
    /// Fit units: 1 puts the atlas's longer side across 0.92 of the pane's shorter side.
    pub zoom: f64,
    /// Degrees, clockwise on screen.
    pub rotation: f64,
    /// View › Frame (F) asked for the framed view; the next 2D pass takes it. Never saved, so a load starts without one.
    #[serde(skip)]
    pub frame_request: bool,
}

/// The 2D view a state saved before `SavedUvView` existed kept: fit-unit zoom, clip-space pan after the turn and the
/// turn in radians counter-clockwise on screen. Read once from the old keys; only the 2D pass, which knows the pane and
/// the atlas, turns it into a `SavedUvView` ([`SavedUvView::migrate`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct LegacyUvView {
    /// Fit units.
    pub(crate) zoom: f32,
    /// Clip-space offset of the texture after the turn, in half pane sizes.
    pub(crate) pan: [f32; 2],
    /// Radians, counter-clockwise on screen.
    pub(crate) rotation: f32,
}

impl SavedUvView {
    /// The view of `rect` showing an atlas of `atlas` texels. A view never placed, or one whose numbers are not finite,
    /// shows the atlas fitted about its centre and upright.
    pub fn into_view(self, rect: Rect, atlas: (u32, u32)) -> CanvasView {
        if self.placed() {
            CanvasView::new(rect, Point::new(self.center[0], self.center[1]), self.zoom * fit_points(atlas, rect)).rotation(self.rotation)
        } else {
            CanvasView::new(rect, atlas_center(atlas), fit_points(atlas, rect))
        }
    }

    /// Whether the view was placed: a positive zoom and finite numbers.
    fn placed(&self) -> bool {
        self.zoom.is_finite() && self.zoom > 0.0 && self.center.iter().all(|c| c.is_finite()) && self.rotation.is_finite()
    }

    /// What the state keeps of `view`, a view of an atlas of `atlas` texels; a frame request is the caller's to carry.
    pub fn from_view(view: &CanvasView, atlas: (u32, u32)) -> Self {
        SavedUvView { center: [view.center.x, view.center.y], zoom: view.zoom / fit_points(atlas, view.rect), rotation: view.rotation, frame_request: false }
    }

    /// Keeps what a pass changed: `view` is where the pass left `shown`, the view this saved view gave it. A view never
    /// placed is placed where the pass showed it. A zoom the pass left alone stays the saved number, so a pan or a turn
    /// never moves it by a rounding.
    pub(crate) fn keep(&mut self, shown: &CanvasView, view: &CanvasView, atlas: (u32, u32)) {
        let placed = self.placed();
        if placed && view == shown {
            return;
        }
        let kept = SavedUvView::from_view(view, atlas);
        let zoom = if placed && view.zoom == shown.zoom { self.zoom } else { kept.zoom };
        *self = SavedUvView { zoom, frame_request: self.frame_request, ..kept };
    }

    /// A divider drag that resizes the pane from `before` to `after`: the texture keeps its screen size and its offset
    /// from the pane's centre, so the fit-unit zoom takes the change of the fit. A view never placed is placed first.
    pub(crate) fn follow_divider(&mut self, atlas: (u32, u32), before: Rect, after: Rect) {
        let mut view = self.into_view(before, atlas);
        view.rect = after;
        *self = SavedUvView { frame_request: self.frame_request, ..SavedUvView::from_view(&view, atlas) };
    }

    /// The view that shows the atlas where the old fields `uv_zoom`, `uv_pan` and `uv_rotation` showed it in `rect`:
    /// the texel under the pane's centre, the old fit-unit zoom, and the old counter-clockwise radians as clockwise
    /// degrees.
    pub fn migrate(uv_zoom: f32, uv_pan: [f32; 2], uv_rotation: f32, atlas: (u32, u32), rect: Rect) -> Self {
        let size = rect.size().max(egui::vec2(1.0, 1.0));
        let half = size * 0.5;
        let [scale_x, scale_y] = texturecraft_render::uv_view_scale(size.x / size.y, uv_zoom, atlas);

        // The old mapping's texture coordinates under the pane's centre: undo the pan, then the turn, then the fit
        let (sin, cos) = uv_rotation.sin_cos();
        let (x, y) = (-uv_pan[0] * half.x, -uv_pan[1] * half.y);
        let (unturned_x, unturned_y) = (cos * x + sin * y, -sin * x + cos * y);
        let u = (unturned_x / (scale_x * half.x) + 1.0) * 0.5;
        let v = (1.0 - unturned_y / (scale_y * half.y)) * 0.5;

        let (width, height) = atlas_size(atlas);
        SavedUvView {
            center: [f64::from(u) * width, f64::from(v) * height],
            // The atlas's width spans `2 · scale_x · half.x` points
            zoom: f64::from(scale_x * size.x) / width / fit_points(atlas, rect),
            rotation: -f64::from(uv_rotation).to_degrees(),
            frame_request: false,
        }
    }
}

/// How the 2D view's document maps to texture coordinates. The document is the set's full tile grid, `size` texels,
/// where every tile fills its block; a set of mixed tile resolutions packs a smaller tile into the top-left corner of
/// its block, so a texture coordinate (packed) and the grid point that shows it differ by that tile's `scales`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct UvLayout {
    /// The document size in texels.
    pub(crate) size: (u32, u32),
    /// The packing of the tiles in their blocks; empty when every tile fills its block.
    pub(crate) scales: BlockScales,
}

impl UvLayout {
    /// The layout of `set`, the active texture set; without one a document of one texel.
    pub(crate) fn of(set: Option<&TextureSet>) -> Self {
        set.map_or(UvLayout { size: (1, 1), scales: BlockScales::default() }, |set| UvLayout { size: set.size(), scales: set.block_scales() })
    }

    /// The grid coordinate of document point `at`: the share of the document, before the tiles' packing.
    pub(crate) fn grid_uv(&self, at: Point) -> Vec2 {
        let (width, height) = atlas_size(self.size);
        Vec2::new((at.x / width) as f32, (at.y / height) as f32)
    }

    /// The packed texture coordinate shown at document point `at`.
    pub(crate) fn uv_at(&self, at: Point) -> Vec2 {
        Vec2::from_array(self.scales.atlas_uv(self.grid_uv(at).to_array()))
    }

    /// The document point that shows the packed texture coordinate `uv`, in the tile `uv` lies in.
    pub(crate) fn point_of(&self, uv: Vec2) -> Point {
        let [x, y] = self.scales.view_uv(uv.to_array(), uv.to_array());
        let (width, height) = atlas_size(self.size);
        Point::new(f64::from(x) * width, f64::from(y) * height)
    }
}

/// The atlas size in texels, at least one each way.
fn atlas_size(atlas: (u32, u32)) -> (f64, f64) {
    (f64::from(atlas.0.max(1)), f64::from(atlas.1.max(1)))
}

/// The atlas's middle texel.
fn atlas_center(atlas: (u32, u32)) -> Point {
    let (width, height) = atlas_size(atlas);
    Point::new(width / 2.0, height / 2.0)
}

/// Screen points per texel at fit zoom 1 in `rect`: the atlas's longer side across 0.92 of the pane's shorter side.
fn fit_points(atlas: (u32, u32), rect: Rect) -> f64 {
    let (width, height) = atlas_size(atlas);
    let shorter = f64::from(rect.width().min(rect.height()).max(1.0));
    FIT_SHARE * shorter / width.max(height)
}

/// The 2D canvas's zoom scheme for a pane of `rect`: the renderer's fit-unit range, with 100 % at fit zoom 1 as device
/// zoom. Built each pass from that pass's pane, since the fit follows the pane.
pub(crate) fn uv_zoom_scheme(atlas: (u32, u32), rect: Rect, pixels_per_point: f32) -> ZoomScheme {
    let fit = CanvasView::points_per_unit(1.0, pixels_per_point).recip() * fit_points(atlas, rect);
    ZoomScheme::new(&UV_ZOOM_RUNGS, ZoomFloor::Fixed(f64::from(UV_VIEW_MIN_ZOOM)), f64::from(UV_VIEW_MAX_ZOOM)).with_hundred(fit)
}

/// The renderer's terms for `view` of set `ts` with an atlas of `atlas` texels: fit-unit zoom, the clip-space pan of
/// the atlas's centre and the turn in radians counter-clockwise. The one conversion from the canvas view to the frame.
pub(crate) fn uv_frame_kind(view: &CanvasView, ts: usize, atlas: (u32, u32)) -> ViewKind {
    let half = view.rect.size().max(egui::vec2(1.0, 1.0)) * 0.5;
    let offset = view.to_screen(atlas_center(atlas)) - view.rect.center();
    ViewKind::Uv {
        ts,
        zoom: (view.zoom / fit_points(atlas, view.rect)) as f32,
        pan: [offset.x / half.x, -offset.y / half.y],
        rotation: (-view.rotation.to_radians()) as f32,
    }
}

/// The texture coordinates the view shows: the bounds of its four corners in the atlas, whatever its turn.
pub(crate) fn uv_visible_bounds(view: &CanvasView, atlas: (u32, u32)) -> [Vec2; 2] {
    let (width, height) = atlas_size(atlas);
    let visible = view.visible();
    [Vec2::new((visible.x0 / width) as f32, (visible.y0 / height) as f32), Vec2::new((visible.x1 / width) as f32, (visible.y1 / height) as f32)]
}

/// `view` upright with `center` at the pane's centre and fit zoom `fit_units`, inside the scheme's range: F's framing
/// and the double click's reset, at exactly the scheme's 100 % times `fit_units`.
fn placed(view: &CanvasView, center: Point, fit_units: f64, atlas: (u32, u32), pixels_per_point: f32) -> CanvasView {
    let scheme = uv_zoom_scheme(atlas, view.rect, pixels_per_point);
    let (width, height) = atlas_size(atlas);
    let mut next = zoom::with_device(view, fit_units * scheme.hundred, Size::new(width, height), pixels_per_point, &scheme);
    next.center = center;
    next.rotation = 0.0;
    next
}

/// The double click on the 2D view's background: fit zoom 1 about the atlas's centre, upright, in tiled sets too.
pub(crate) fn reset_view(view: &CanvasView, atlas: (u32, u32), pixels_per_point: f32) -> CanvasView {
    placed(view, atlas_center(atlas), 1.0, atlas, pixels_per_point)
}

/// F: takes the request in `saved` and, when there was one, frames tile 1001 of a UV tile `set` (else its lowest tile)
/// so it fills what the whole atlas fills at fit zoom 1, upright; a set without tiles shows the whole atlas at fit zoom
/// 1. The request is taken before the pass builds its view, so the pass's write-back never drops one it did not take.
pub(crate) fn frame_on_request(saved: &mut SavedUvView, set: Option<&TextureSet>, rect: Rect, pixels_per_point: f32) {
    if !std::mem::take(&mut saved.frame_request) {
        return;
    }

    let atlas = set.map_or((1, 1), TextureSet::size);
    let view = saved.into_view(rect, atlas);
    let (center, fit_units) = set.and_then(|set| framed_tile(set, atlas)).unwrap_or((atlas_center(atlas), 1.0));
    *saved = SavedUvView::from_view(&placed(&view, center, fit_units, atlas, pixels_per_point), atlas);
}

/// The centre of tile 1001 of a UV tile `set` (else its lowest tile) in texels and the fit zoom that lets the tile fill
/// what the whole atlas fills at fit zoom 1; `None` for a set without tiles.
fn framed_tile(set: &TextureSet, atlas: (u32, u32)) -> Option<(Point, f64)> {
    let grid = set.tile_grid()?;
    let tile = if set.uv_tiles.contains(&1001) { 1001 } else { set.uv_tiles.iter().copied().min()? };
    let (block_x, block_y) = grid.block(tile)?;

    // Every tile fills its whole block, whatever its resolution
    let (width, height) = atlas_size(atlas);
    let (cols, rows) = (f64::from(grid.cols.max(1)), f64::from(grid.rows.max(1)));
    let center = Point::new((f64::from(block_x) + 0.5) / cols * width, (f64::from(block_y) + 0.5) / rows * height);
    Some((center, cols.max(rows)))
}

/// What an Alt chord on the 2D view does for the length of its drag, decided at the press.
#[derive(Clone, Copy, Debug, PartialEq)]
enum ChordMove {
    /// The rotate binding: turns about the pane's centre. `snap` is the snap rotate binding, which takes the nearest quarter turn. `reached` is the drag's own turn in degrees while it snaps, so the
    /// view takes the nearest quarter turn and Shift released mid-drag goes on from where the view is.
    Turn { snap: bool, reached: Option<f64> },
    /// Alt+right: zooms about the pane's centre.
    Zoom,
    /// Ctrl+Alt+left: pans one to one.
    Pan,
}

/// One running chord drag: its move, the pointer at the last call and the view at the press, which a cancel restores.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ChordDrag {
    chord: ChordMove,
    last: Pos2,
    start: CanvasView,
}

/// The 2D view's Alt chords, the tool the canvas runs while Alt is held at a press (`StandInKey::Alt`): Alt+left turns
/// the view about its centre (the snap rotate binding snaps the turn to quarter turns), Alt+right zooms about the centre and Ctrl+Alt+left
/// pans one to one. A press with no drag changes nothing. The plain middle pan and the wheel are the canvas's own.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct UvViewChords {
    /// The move each Alt press starts under the user's mouse bindings, resolved for the pass ([`Self::bindings`]).
    moves: Vec<(craft::behavior::PointerButton, craft::keymap::Mods, ChordMove)>,
    /// Radians per point of an Alt+left drag: the 3D orbit's speed times the user's orbit speed.
    radians_per_point: f64,
    /// The user's drag zoom speed.
    drag_zoom_scale: f64,
    drag: Option<ChordDrag>,
}

impl UvViewChords {
    /// Takes the user's mouse bindings for this pass: the rotate, snap rotate and translate bindings on the primary button
    /// and the zoom binding on the secondary one (the middle button is the canvas's own pan, and on macOS the viewport
    /// tool's zoom). Every Alt chord is resolved here because the host asks which presses it takes before the
    /// tool can read the app.
    pub(crate) fn bindings(&mut self, bindings: &crate::keymap::Bindings) {
        use crate::keymap::Mouse;
        use craft::behavior::PointerButton;

        let platform = bindings.platform();
        self.moves.clear();
        for bits in 0..8u8 {
            let mods = craft::keymap::Mods { alt: true, cmd: bits & 1 != 0, ctrl: bits & 2 != 0, shift: bits & 4 != 0 };
            let held = mods.to_egui(platform);
            let active = |gesture| bindings.mouse(gesture, held);
            let primary = if bindings.pan_button(held) == Some(egui::PointerButton::Primary) {
                Some(ChordMove::Pan)
            } else if active(Mouse::SnapRotate) {
                Some(ChordMove::Turn { snap: true, reached: None })
            } else if active(Mouse::Rotate) {
                Some(ChordMove::Turn { snap: false, reached: None })
            } else {
                None
            };
            self.moves.extend(primary.map(|chord| (PointerButton::Primary, mods, chord)));
            if active(Mouse::Zoom) && !platform.is_mac() {
                self.moves.push((PointerButton::Secondary, mods, ChordMove::Zoom));
            }
        }
    }

    fn chord(&self, button: craft::behavior::PointerButton, mods: craft::keymap::Mods) -> Option<ChordMove> {
        self.moves.iter().find(|(held, with, _)| *held == button && *with == mods).map(|(.., chord)| *chord)
    }

    /// Takes the user's orbit and drag zoom speeds (`Prefs::orbit_scale`, `Prefs::drag_zoom_scale`) for this pass.
    pub(crate) fn speeds(&mut self, orbit_scale: f32, drag_zoom_scale: f32) {
        self.radians_per_point = f64::from(crate::viewport::ORBIT_RADIANS_PER_POINT * orbit_scale);
        self.drag_zoom_scale = f64::from(drag_zoom_scale);
    }
}

/// The view `space` shows, zoomed about its centre by a zoom drag of `delta` points at the user's drag zoom speed
/// `drag_zoom_scale`: in to the right, out upwards. The Alt zoom chord and the macOS middle drag zoom share it.
pub(crate) fn drag_zoomed(space: &CanvasSpace, delta: egui::Vec2, drag_zoom_scale: f64) -> CanvasView {
    let view = space.target();
    let change = (f64::from(delta.x) * DRAG_ZOOM_PER_POINT_RIGHT + f64::from(delta.y) * DRAG_ZOOM_PER_POINT_DOWN) * drag_zoom_scale;
    let scheme = space.zoom_scheme();
    let document = space.document().unwrap_or(Size::new(1.0, 1.0));
    zoom::with_device(&view, zoom::device(&view, space.pixels_per_point) * change.exp(), document, space.pixels_per_point, &scheme)
}

impl CanvasTool for UvViewChords {
    fn press(&mut self, pointer: &ToolPointer, cx: &mut ToolContext<'_>) -> ToolAction {
        let Some(space) = cx.space() else { return ToolAction::Ignored };
        let Some(chord) = self.chord(pointer.button, pointer.mods) else { return ToolAction::Ignored };
        self.drag = Some(ChordDrag { chord, last: pointer.pos, start: space.target() });
        ToolAction::Claimed
    }

    fn drag(&mut self, pointer: &ToolPointer, cx: &mut ToolContext<'_>) {
        let (Some(drag), Some(space)) = (self.drag.as_mut(), cx.space()) else { return };
        let delta = pointer.pos - drag.last;
        drag.last = pointer.pos;
        let mut view = space.target();
        match &mut drag.chord {
            ChordMove::Turn { snap, reached } => {
                // The old view's turn was counter-clockwise radians of `-dx`: clockwise degrees of `dx`
                let degrees = (f64::from(delta.x) * self.radians_per_point).to_degrees();
                if *snap {
                    let turn = reached.get_or_insert(view.rotation);
                    *turn += degrees;
                    view.rotation = ((*turn / SNAP_DEGREES).round() * SNAP_DEGREES).rem_euclid(360.0);
                } else {
                    *reached = None;
                    view.rotation = (view.rotation + degrees).rem_euclid(360.0);
                }
            }
            ChordMove::Zoom => view = drag_zoomed(&space, delta, self.drag_zoom_scale),
            ChordMove::Pan => {
                view.center -= view.unmap_vec(delta);
            }
        }
        cx.set_view(view);
    }

    fn release(&mut self, _: &ToolPointer, _: &mut ToolContext<'_>) {
        self.drag = None;
    }

    fn cancel(&mut self, _: CancelReason, cx: &mut ToolContext<'_>) {
        if let Some(drag) = self.drag.take() {
            cx.set_view(drag.start);
        }
    }

    fn paint(&self, _: &Draw<'_>, _: &ToolContext<'_>) {}

    fn takes(&self, button: craft::behavior::PointerButton, mods: craft::keymap::Mods) -> bool {
        self.chord(button, mods).is_some()
    }

    /// A camera chord pressed during a plain tool drag takes the drag over, as production hands a stroke to the camera
    fn takes_over(&self, button: craft::behavior::PointerButton, mods: craft::keymap::Mods) -> bool {
        self.takes(button, mods)
    }

    fn autoscrolls(&self) -> bool {
        false
    }

    fn view_only(&self) -> bool {
        true
    }

    fn command_form(&self) -> ToolPath {
        ToolPath::Freehand("the view commands turn, zoom and frame the 2D view from the keyboard")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, vec2};

    #[test]
    fn quarter_turn_swaps_the_visible_uv_extents_of_a_wide_view() {
        let atlas = (1024, 1024);
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 400.0));
        let upright = SavedUvView::default().into_view(rect, atlas);
        let turned = upright.rotation(90.0);

        let extent = |[low, high]: [Vec2; 2]| high - low;
        let (wide, tall) = (extent(uv_visible_bounds(&upright, atlas)), extent(uv_visible_bounds(&turned, atlas)));
        assert!(wide.x > wide.y, "an upright wide view shows more of u than of v: {wide:?}");
        assert!(tall.y > tall.x, "a quarter turn puts the long side along v: {tall:?}");
    }

    #[test]
    fn a_smaller_tile_shows_across_its_whole_block() {
        let mut set = TextureSet::new("Tiles", 0, 128);
        set.uv_tiles = vec![1001, 1002];
        set.tile_resolutions.insert(1002, 64);
        let layout = UvLayout::of(Some(&set));
        let (width, height) = atlas_size(layout.size);

        // The far corner of tile 1002's block shows the far corner of its packed texels, inside the block
        let corner = Point::new(width * 0.99, height * 0.99);
        let uv = layout.uv_at(corner);
        assert!(uv.x < 0.8 && uv.y < 0.6, "the half-size tile is packed into the block's top-left quarter: {uv:?}");
        let back = layout.point_of(uv);
        assert!((back - corner).hypot() < 1e-2, "the packed point shows where it was picked: {back:?}");

        // Tile 1001 fills its block: nothing moves
        let full = Point::new(width * 0.25, height * 0.5);
        assert!((layout.point_of(layout.uv_at(full)) - full).hypot() < 1e-6);
    }

    #[test]
    fn framing_tile_1001_ignores_the_tile_resolutions() {
        let mut set = TextureSet::new("Tiles", 0, 128);
        set.uv_tiles = vec![1001, 1002, 1011];

        // The framed centre as a share of the atlas, and the fit zoom
        let framed = |set: &TextureSet| {
            let atlas = set.size();
            let (center, fit_units) = framed_tile(set, atlas).unwrap();
            let (width, height) = atlas_size(atlas);
            (center.x / width, center.y / height, fit_units)
        };
        let before = framed(&set);

        set.tile_resolutions.insert(1002, 256);
        assert_eq!(framed(&set), before, "another tile's resolution moves nothing");

        // Tile 1001 is the lower-left block of a 2 x 2 atlas, framed as one tile alone would be
        assert_eq!(before, (0.25, 0.75, 2.0));
    }
}
