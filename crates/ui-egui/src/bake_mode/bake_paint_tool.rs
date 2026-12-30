//! The bake brush in the 2D view: [`BakePaintTool`] paints the active set's skew or cage map under the pointer in
//! Baking mode, and [`BakePaintMap`] shows the painted map over the atlas.
// PLAN: `mod bake_paint_tool;` in bake_mode/mod.rs is bake-w4's line.

use std::sync::Arc;

use craft::behavior::kurbo::{Point, Rect as DocRect};
use craft::behavior::{CancelReason, CanvasView, Cursor, Input, Metrics, PointerButton};
use craft::keymap::Mods;
use craft::ui::canvas::{CanvasTool, ToolAction, ToolContext, ToolPath, ToolPointer, canvas_space};
use craft::ui::canvas_controls::brush::{BrushCursor, BrushCursorOptions, BrushTip, PaintingCursor};
use craft::ui::contract::{Access, Common, Component, Cx, MeasureCx, PaintUi, Props as _, Role};
use craft::ui::primitives::Draw;
use craft::ui::runtime::env::Label;
use craft::ui::style::{ComponentStyle, StyleColor, StyleCx};
use egui::{Rect, Response, Vec2, pos2};
use serde_json::json;
use texturecraft_engine::core::BakePaintTarget;

use crate::TextureCraftApp;
use crate::uv_view::UvLayout;

/// At most this many texels a side in the shown map: the overlay is a guide, not the map
const MAP_PREVIEW_SIDE: usize = 256;

/// How opaque the map's strongest value paints, so the texture stays readable under it
const MAP_OPACITY: f32 = 170.0 / 255.0;

/// The engine command that paints `target`'s map.
fn paint_command(target: BakePaintTarget) -> &'static str {
    match target {
        BakePaintTarget::Skew => "bake.skew.paint",
        BakePaintTarget::Cage => "bake.cage.paint",
    }
}

/// The active set's atlas in texels, at least one each way.
fn atlas(app: &TextureCraftApp) -> (f64, f64) {
    let (width, height) = app.session.doc.project.texture_sets.get(app.session.ts()).map_or((1, 1), |set| set.size());
    (f64::from(width.max(1)), f64::from(height.max(1)))
}

/// Where the painted map shows: each tile the set paints, its whole block in the 2D view's document (texels) and the
/// part of the map its packed texels take (a tile of a lower resolution takes the top-left corner of its block). Empty
/// when every tile fills its block: the map then covers the whole atlas.
fn map_quads(app: &TextureCraftApp) -> Vec<(DocRect, Rect)> {
    let Some(set) = app.session.doc.project.texture_sets.get(app.session.ts()) else { return Vec::new() };
    let layout = UvLayout::of(Some(set));
    let (block, _, scales) = layout.scales.layout();
    let Some(grid) = set.tile_grid().filter(|_| !scales.is_empty()) else { return Vec::new() };

    let (width, height) = atlas(app);
    let (cols, rows) = (f64::from(grid.cols.max(1)), f64::from(grid.rows.max(1)));
    set.uv_tiles
        .iter()
        .filter_map(|&udim| grid.block(udim))
        .map(|(x, y)| {
            let shown =
                DocRect::new(f64::from(x) * width / cols, f64::from(y) * height / rows, f64::from(x + 1) * width / cols, f64::from(y + 1) * height / rows);
            let scale = layout.scales.at(x * block, y * block);
            let (u, v) = (x as f32 / cols as f32, y as f32 / rows as f32);
            let packed = Rect::from_min_max(pos2(u, v), pos2(u + scale / cols as f32, v + scale / rows as f32));
            (shown, packed)
        })
        .collect()
}

/// The bake stroke in progress: the texture coordinates of its last dab, from which the next drag step paints on.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct BakeStroke {
    last: Option<[f32; 2]>,
}

/// The bake brush on the 2D view, in Baking mode while the bake brush is on: a press paints one dab of the brush's
/// target map (`bake.skew.paint` or `bake.cage.paint`) and each move paints on from the stroke's last dab. Alt presses
/// are the view chords', so the brush does not take them.
// PLAN: the stroke lives in the caller's held gesture (viewport-w7's `ViewportToolState`), lent here with the app, since the tool borrows the app it runs commands on.
pub(crate) struct BakePaintTool<'a> {
    app: &'a mut TextureCraftApp,
    stroke: &'a mut BakeStroke,
}

impl<'a> BakePaintTool<'a> {
    /// The bake brush over `app`, painting on from `stroke`.
    pub(crate) fn new(app: &'a mut TextureCraftApp, stroke: &'a mut BakeStroke) -> Self {
        BakePaintTool { app, stroke }
    }

    /// Whether the bake brush paints in the 2D view: Baking mode with the brush on.
    pub(crate) fn active(app: &TextureCraftApp) -> bool {
        app.ui.mode == crate::state::Mode::Baking && app.ui.bake_paint_brush.on
    }

    /// The packed texture coordinates shown under screen point `at`, as the painted map and the commands read them.
    fn uv_at(&self, view: &CanvasView, at: egui::Pos2) -> [f32; 2] {
        UvLayout::of(self.app.session.doc.project.texture_sets.get(self.app.session.ts())).uv_at(view.to_doc(at)).to_array()
    }

    /// Paints from the stroke's last dab, if `continues`, to `uv`; the dab becomes the stroke's last when the command ran.
    fn dab(&mut self, uv: [f32; 2], continues: bool) {
        let brush = self.app.ui.bake_paint_brush;
        let previous = if continues { self.stroke.last } else { None };
        let points: Vec<[f32; 2]> = previous.into_iter().chain([uv]).collect();
        let args = json!({"points": points, "radius": brush.radius, "value": brush.value, "hardness": brush.hardness, "continue": continues});
        if self.app.run(paint_command(brush.target), args).is_some() {
            self.stroke.last = Some(uv);
        }
    }
}

impl CanvasTool for BakePaintTool<'_> {
    fn press(&mut self, pointer: &ToolPointer, cx: &mut ToolContext<'_>) -> ToolAction {
        let Some(space) = cx.space() else { return ToolAction::Ignored };
        if !self.takes(pointer.button, pointer.mods) {
            return ToolAction::Ignored;
        }
        let uv = self.uv_at(&space.view, pointer.pos);
        self.dab(uv, false);
        ToolAction::Claimed
    }

    fn drag(&mut self, pointer: &ToolPointer, cx: &mut ToolContext<'_>) {
        let Some(space) = cx.space() else { return };
        let uv = self.uv_at(&space.view, pointer.pos);
        self.dab(uv, true);
    }

    fn release(&mut self, _: &ToolPointer, _: &mut ToolContext<'_>) {
        self.stroke.last = None;
    }

    /// The dabs painted so far stay: each was its own command, as a stroke's dabs were before.
    fn cancel(&mut self, _: CancelReason, _: &mut ToolContext<'_>) {
        self.stroke.last = None;
    }

    fn paint(&self, _: &Draw<'_>, _: &ToolContext<'_>) {}

    /// The brush's circle: its radius in texture coordinates across the atlas's width, as the commands read it.
    fn cursor(&self, cx: &ToolContext<'_>) -> Cursor {
        let Some(space) = cx.space() else { return Cursor::System(craft::behavior::CursorIcon::Default) };
        let diameter = 2.0 * f64::from(self.app.ui.bake_paint_brush.radius) * atlas(self.app).0;
        let tip = BrushTip::round(diameter, diameter / 2.0);
        BrushCursor::new(&tip).cursor(cx, &BrushCursorOptions::new(PaintingCursor::NormalBrushTip).caps_lock_precise(false), &space.view)
    }

    fn takes(&self, button: PointerButton, mods: Mods) -> bool {
        button == PointerButton::Primary && !mods.alt
    }

    fn takes_every_move(&self) -> bool {
        true
    }

    fn command_form(&self) -> ToolPath {
        ToolPath::Freehand("bake.skew.paint and bake.cage.paint take the same points, radius, value and hardness")
    }
}

/// How strong the painted map is at each shown texel, 0 to 255, row by row.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct MapStrength {
    /// Width and height in texels.
    size: [usize; 2],
    /// One value per texel.
    values: Vec<u8>,
}

/// Builds a [`MapStrength`] on the first pass that shows its revision.
type StrengthSource = Arc<dyn Fn() -> MapStrength + Send + Sync>;

/// The style of the painted map: the ink it paints in.
#[derive(Clone, Debug, PartialEq, ComponentStyle)]
#[non_exhaustive]
pub(crate) struct BakePaintMapStyle {
    #[style(metrics)]
    metrics: Metrics,
    /// The map's ink, at full strength.
    ink: StyleColor,
}

/// The active set's painted skew or cage map over the atlas of the 2D view, stronger where more is painted (a cage map
/// shows where it pulls the cage in). Paint only.
#[derive(craft::ui::contract::Component)]
#[component(canvas_control, content_painter, sample = sample_map)]
pub(crate) struct BakePaintMap {
    #[common]
    common: Common,
    /// The atlas in texels: the map covers all of it.
    atlas: (f64, f64),
    /// Each tile's block and its part of the map, when the tiles' resolutions differ ([`map_quads`]).
    quads: Vec<(DocRect, Rect)>,
    /// What the map's picture is of: the set, the target and the session's revision.
    revision: (usize, u8, u64),
    strength: StrengthSource,
}

impl BakePaintMap {
    /// The painted map of the brush's target in the active set of `app`, named `label`; `None` while nothing is painted.
    pub(crate) fn of(label: impl Into<Label>, app: &TextureCraftApp) -> Option<Self> {
        let (ts, target) = (app.session.ts(), app.ui.bake_paint_brush.target);
        let map = Arc::clone(app.session.doc.bake_paint.get(&(ts, target)).filter(|map| map.values.len() > 1)?);
        let (width, height) = (map.width as usize, map.height as usize);
        let strength: StrengthSource = Arc::new(move || {
            let (shown_width, shown_height) = (width.min(MAP_PREVIEW_SIDE), height.min(MAP_PREVIEW_SIDE));
            let mut values = Vec::with_capacity(shown_width * shown_height);
            for y in 0..shown_height {
                for x in 0..shown_width {
                    let value = map.values.get((y * height / shown_height) * width + x * width / shown_width).copied().unwrap_or(0.0).clamp(0.0, 1.0);
                    let value = match target {
                        BakePaintTarget::Skew => value,
                        BakePaintTarget::Cage => 1.0 - value,
                    };
                    values.push((value * 255.0).round() as u8);
                }
            }
            MapStrength { size: [shown_width, shown_height], values }
        });
        Some(
            BakePaintMap { common: Common::new(), atlas: atlas(app), quads: map_quads(app), revision: (ts, target as u8, app.session.revision), strength }
                .label(label),
        )
    }
}

/// The suite's instance: a ramp painted across a 64 × 64 atlas.
fn sample_map() -> BakePaintMap {
    let strength: StrengthSource = Arc::new(|| MapStrength { size: [16, 16], values: (0..256).map(|at| ((at % 16) * 16) as u8).collect() });
    BakePaintMap { common: Common::new(), atlas: (64.0, 64.0), quads: Vec::new(), revision: (0, 0, 0), strength }.label("Painted skew")
}

impl Component for BakePaintMap {
    const ROLE: Role = Role::GROUP;
    const ALT_ROLES: &'static [Role] = &[Role::None];
    const INPUT: Input = Input::Display;
    const PARTS: bool = false;
    const STOPS: bool = false;
    const OVERLAYS: bool = false;
    type Style = BakePaintMapStyle;
    type Output = Response;

    fn style(cx: &StyleCx<'_>, _: BakePaintMapStyleKey) -> BakePaintMapStyle {
        BakePaintMapStyle { metrics: Metrics::new(), ink: cx.color(cx.tokens.color.status.warn.solid) }
    }

    fn measure(&mut self, _: &MeasureCx<'_, Self>) -> Vec2 {
        Vec2::ZERO
    }

    fn paint(&mut self, ui: &mut PaintUi<'_>, cx: &Cx<'_, Self>) {
        let Some(space) = canvas_space(&cx.env) else { return };
        let draw = ui.draw();
        let ink = cx.style.ink.egui();
        let strength = Arc::clone(&self.strength);
        let texture = draw.cached_texture((self.revision, ink.to_array()), move || {
            let MapStrength { size, values } = strength();
            let rgba: Vec<u8> =
                values.iter().flat_map(|value| [ink.r(), ink.g(), ink.b(), (f32::from(*value) * MAP_OPACITY * f32::from(ink.a()) / 255.0) as u8]).collect();
            egui::ColorImage::from_rgba_unmultiplied(size, &rgba)
        });
        if self.quads.is_empty() {
            let corners = space.view.quad(DocRect::from_origin_size(Point::ORIGIN, (self.atlas.0, self.atlas.1)));
            draw.texture_quad(corners, texture, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)));
        }
        for (shown, packed) in &self.quads {
            draw.texture_quad(space.view.quad(*shown), texture, *packed);
        }
    }

    fn access(&self, access: &mut Access, _: &Cx<'_, Self>) {
        access.role(Role::None);
    }

    fn finish(self, cx: Cx<'_, Self>) -> Response {
        cx.response.clone()
    }
}
