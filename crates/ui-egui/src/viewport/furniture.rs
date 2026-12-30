//! The furniture of a view: the header, notices, labels, axis gizmo, navigation column and the Baking and render cards, placed in slots at the view's edges.

use craft::behavior::{Arrangement, CanvasView, IconId};
use craft::theme::variant::Tone;
use craft::ui::buttons::{ToggleButton, ToggleButtonOutput};
use craft::ui::canvas_controls::NavDrag;
use craft::ui::contract::{Bind, EditResponse, Entry};
use craft::ui::display::Text;
use craft::ui::layout::{Placed, arrange};
use craft::ui::pickers::{Select, SelectLook};
use craft::ui::runtime::env::Env;
use egui::{Rect, Ui, Vec2, pos2, vec2};
use serde_json::json;
use texturecraft_engine::camera_cmds::{self, DEFAULT_CAMERA};
use texturecraft_engine::core::LayerId;
use texturecraft_engine::session::ViewMode;

use crate::TextureCraftApp;
use crate::axis_gizmo::AxisGizmo;
use crate::bake_mode::{bake_bar, bake_checks, bake_visualization_panel, failed_maps_line};
use crate::i18n::{tr, trf};
use crate::nav_buttons;
use crate::nav_view::NavView;
use crate::render_mode;
use crate::state::{Mode, ViewLayout};
use crate::view_mode_picker;

/// The edge of the view a slot sits on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SlotEdge {
    /// The top edge; lines stack downwards.
    Top,
    /// The bottom edge; lines stack upwards.
    Bottom,
}

/// Where along its edge a slot sits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SlotAlign {
    /// At the start corner.
    Start,
    /// Centred.
    Centre,
    /// At the end corner.
    End,
}

/// A place at a view's edge: members of one slot and line sit side by side from the slot's corner, and lines stack away from the edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Slot {
    /// The edge.
    pub(crate) edge: SlotEdge,
    /// The place along the edge.
    pub(crate) align: SlotAlign,
    /// The line, counted from the edge.
    pub(crate) line: u8,
}

impl Slot {
    /// The slot at `edge`, `align` and `line`.
    pub(crate) const fn new(edge: SlotEdge, align: SlotAlign, line: u8) -> Self {
        Slot { edge, align, line }
    }
}

/// The placement of a view's furniture: child `i` of the list given to `arrange` sits in `slots[i]`.
///
/// A member that does not fit its slot's share of the line gets an empty rect and is not shown. The centre slot of a
/// line takes what the corner slots leave (at most a third of the line each), and the corners share what the centre
/// leaves, so no two slots overlap. Top and bottom lines share the view's height, the top stack first; a line taller than
/// the height left shows only when its members fit that height (a card that scrolls takes it), and is not shown otherwise.
pub(crate) struct ViewFurniture {
    slots: Vec<Slot>,
    /// The gap between members and between lines.
    gap: f32,
    /// The inset from the view's edges.
    pad: f32,
}

impl ViewFurniture {
    /// A placement of the children in `slots`, with no gap and no inset until [`spaced`](Self::spaced) sets them.
    pub(crate) fn new(slots: Vec<Slot>) -> Self {
        ViewFurniture { slots, gap: 0.0, pad: 0.0 }
    }

    /// The placement with the theme's stack gap between members and lines and its regular pad around the view's edges.
    pub(crate) fn spaced(mut self, ui: &Ui) -> Self {
        let tokens = Env::of(ui).tokens.clone();
        self.gap = tokens.space.gap.stack;
        self.pad = tokens.space.pad.regular;
        self
    }

    /// The members of `members` that fit `share` along a line, in order, and the width they take.
    fn run(&self, members: &[usize], sizes: &[Vec2], share: f32) -> (Vec<usize>, f32) {
        let mut kept = Vec::new();
        let mut used = 0.0;
        for &member in members {
            let next = if kept.is_empty() { sizes[member].x } else { used + self.gap + sizes[member].x };
            if next <= share {
                kept.push(member);
                used = next;
            }
        }
        (kept, used)
    }

    /// The members of one line that fit `width`, each with its offset from the line's start edge.
    fn columns(&self, width: f32, on_line: &[usize], sizes: &[Vec2]) -> Vec<(usize, f32)> {
        let width = width.max(0.0);
        let of = |align: SlotAlign| on_line.iter().copied().filter(|&member| self.slots[member].align == align).collect::<Vec<_>>();
        let (start, centre, end) = (of(SlotAlign::Start), of(SlotAlign::Centre), of(SlotAlign::End));
        let natural = |members: &[usize]| self.run(members, sizes, f32::INFINITY).1;

        let side = natural(&start).max(natural(&end)).min(width / 3.0);
        let centre_share = if start.is_empty() && end.is_empty() { width } else { (width - 2.0 * (side + self.gap)).max(0.0) };
        let (centre_kept, centre_used) = self.run(&centre, sizes, centre_share);
        let side_share = if centre_used > 0.0 {
            ((width - centre_used) * 0.5 - self.gap).max(0.0)
        } else if !start.is_empty() && !end.is_empty() {
            ((width - self.gap) * 0.5).max(0.0)
        } else {
            width
        };
        let (start_kept, _) = self.run(&start, sizes, side_share);
        let (end_kept, end_used) = self.run(&end, sizes, side_share);

        let mut columns = Vec::new();
        for (kept, from) in [(start_kept, 0.0), (centre_kept, (width - centre_used) * 0.5), (end_kept, width - end_used)] {
            let mut x = from;
            for member in kept {
                columns.push((member, x));
                x += sizes[member].x + self.gap;
            }
        }
        columns
    }

    /// Places the lines of one edge; returns the height they take, with the gap after the last. `fit(member, room)` is
    /// the size `member` takes shown in `room`, or `None` where the placement goes by the measured sizes alone.
    fn place_edge(
        &self,
        edge: SlotEdge,
        inner: Rect,
        remaining: f32,
        sizes: &[Vec2],
        fit: &mut dyn FnMut(usize, Vec2) -> Option<Vec2>,
        out: &mut [Rect],
    ) -> f32 {
        let children: Vec<usize> = (0..sizes.len().min(self.slots.len())).filter(|&member| self.slots[member].edge == edge).collect();
        // A member wider than the view (a notice with a long set name) is measured again at the view's width, where its text wraps
        let mut sizes = sizes.to_vec();
        for &member in &children {
            if sizes[member].x > inner.width()
                && let Some(fitted) = fit(member, vec2(inner.width(), remaining))
            {
                sizes[member] = vec2(fitted.x.min(inner.width()), fitted.y);
            }
        }
        let sizes = sizes.as_slice();
        let mut lines: Vec<u8> = children.iter().map(|&member| self.slots[member].line).collect();
        lines.sort_unstable();
        lines.dedup();

        let mut offset = 0.0;
        for line in lines {
            let on_line: Vec<usize> = children.iter().copied().filter(|&member| self.slots[member].line == line).collect();
            let mut placed: Vec<(usize, f32, Vec2)> =
                self.columns(inner.width(), &on_line, sizes).into_iter().map(|(member, x)| (member, x, sizes[member])).collect();
            let mut height = placed.iter().map(|&(_, _, size)| size.y).fold(0.0, f32::max);
            if height <= 0.0 {
                continue;
            }
            if offset + height > remaining {
                // A member taller than the room left may take that room and scroll in it (the Baking card); the line
                // shows only when every member fits the room at the width its column gives it
                let room = remaining - offset;
                let fitted: Option<Vec<Vec2>> = if room > 0.0 {
                    placed.iter().map(|&(member, _, size)| fit(member, vec2(size.x, room)).filter(|fitted| fitted.y <= room)).collect()
                } else {
                    None
                };
                let Some(fitted) = fitted else {
                    continue;
                };
                for (entry, fitted) in placed.iter_mut().zip(fitted) {
                    entry.2 = vec2(entry.2.x, fitted.y);
                }
                height = placed.iter().map(|&(_, _, size)| size.y).fold(0.0, f32::max);
            }
            for (member, x, size) in placed {
                let y = match edge {
                    SlotEdge::Top => inner.top() + offset,
                    SlotEdge::Bottom => inner.bottom() - offset - size.y,
                };
                out[member] = Rect::from_min_size(pos2(inner.left() + x, y), size);
            }
            offset += height + self.gap;
        }
        offset
    }
}

impl ViewFurniture {
    /// Places every edge's lines, the top stack first; `fit` as [`place_edge`](Self::place_edge) takes it.
    fn place_edges(&self, room: Rect, sizes: &[Vec2], fit: &mut dyn FnMut(usize, Vec2) -> Option<Vec2>, out: &mut Vec<Rect>) -> Vec2 {
        out.clear();
        out.resize(sizes.len(), Rect::from_min_size(room.min, Vec2::ZERO));
        let inner = room.shrink(self.pad);
        let mut taken = 0.0;
        for edge in [SlotEdge::Top, SlotEdge::Bottom] {
            let remaining = (inner.height() - taken).max(0.0);
            taken += self.place_edge(edge, inner, remaining, sizes, fit, out);
        }
        room.size()
    }
}

impl Arrangement for ViewFurniture {
    fn place(&self, room: Rect, sizes: &[Vec2], out: &mut Vec<Rect>) -> Vec2 {
        self.place_edges(room, sizes, &mut |_, _| None, out)
    }

    fn place_fitting(&self, room: Rect, sizes: &[Vec2], fit: &mut dyn FnMut(usize, Vec2) -> Vec2, out: &mut Vec<Rect>) -> Vec2 {
        self.place_edges(room, sizes, &mut |member, room| Some(fit(member, room)), out)
    }
}

/// What the camera `Select` picks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CameraPick {
    /// The default camera.
    Default,
    /// The saved camera at this index of the project's cameras.
    Camera(usize),
    /// Save the current view as a new camera.
    SaveNew,
}

/// What each furniture member with an output reports; `show` hands each member its own field and applies the filled ones after `arrange`.
#[derive(Default)]
pub(crate) struct FurnitureOutputs {
    /// The camera select's edit.
    pub(crate) camera: Option<EditResponse<CameraPick>>,
    /// The tile-info toggle's output.
    // PLAN: vp.A6 types this `Option<bool>`, but `Placed::with_output` stores the component's output, a `ToggleButtonOutput`.
    pub(crate) tile_info: Option<ToggleButtonOutput>,
    /// The view-mode picker's choice.
    pub(crate) view_mode: Option<view_mode_picker::ViewChoice>,
    /// The navigation column's drag.
    pub(crate) nav: Option<craft::ui::canvas_controls::NavColumnOutput>,
    /// The render card's edit.
    pub(crate) render: Option<render_mode::CardEdit>,
    /// The bake bar's press or pick.
    pub(crate) bake_bar: Option<bake_bar::BarOutput>,
    /// The Baking card's edit.
    pub(crate) bake_card: Option<bake_visualization_panel::CardEdit>,
    /// The failed-maps line's link press.
    pub(crate) failed_maps: Option<craft::ui::notices::NoticeOutput>,
}

/// The members built in this pass with the slot of each.
struct Members<'c> {
    placed: Vec<Placed<'c>>,
    slots: Vec<Slot>,
}

impl<'c> Members<'c> {
    /// Adds `member` in `slot`; a member that returns `None` takes no slot.
    fn add(&mut self, member: Option<Placed<'c>>, slot: Slot) {
        if let Some(member) = member {
            self.placed.push(member);
            self.slots.push(slot);
        }
    }
}

/// Shows the view's furniture over the room `ui` has left (the whole pane). The 2D pane passes its `canvas` view, the 3D pane `None`.
pub(crate) fn show(app: &mut TextureCraftApp, ui: &mut Ui, view: NavView, canvas: Option<&mut CanvasView>) {
    if app.ui.mode == Mode::Baking {
        bake_visualization_panel::take_picks(app);
    }
    let mut outs = FurnitureOutputs::default();
    arrange_members(app, ui, view, canvas.as_deref(), &mut outs);

    // Each filled slot is applied once the members' shared borrow of the app has ended
    let FurnitureOutputs { camera, tile_info, view_mode, nav, render, bake_bar, bake_card, failed_maps } = outs;
    if let Some(pick) = camera.and_then(|out| out.events.committed().copied()) {
        match pick {
            CameraPick::Default => app.run("camera.select", json!({})),
            CameraPick::Camera(index) => app.run("camera.select", json!({"index": index})),
            CameraPick::SaveNew => app.run("camera.add", json!({})),
        };
    }
    if let Some(on) = tile_info.and_then(|out| out.events.committed().copied()) {
        app.ui.uv_tile_info = on;
    }
    if let Some(choice) = view_mode {
        view_mode_picker::apply(app, choice);
    }
    if let Some(drag) = nav.and_then(|out| out.drag) {
        apply_nav(app, ui, view, drag, canvas);
    }
    if let Some(edit) = render {
        render_mode::apply_card(app, edit);
    }
    if let Some(output) = bake_bar {
        output.apply(app);
    }
    if let Some(edit) = bake_card {
        edit.apply(app);
    }
    if let Some(output) = failed_maps {
        failed_maps_line::apply(app, &output);
    }
}

/// Whether `view` holds Baking's bar and the lines above it: the 3D view, or the 2D view when the layout shows it alone.
/// When the 3D view of a split is too narrow for the bar, neither does: [`show_bake_lines`] puts them over both views.
fn bake_pane(app: &TextureCraftApp, view: NavView) -> bool {
    app.ui.mode == Mode::Baking && !app.bake_spans_views && (view == NavView::Scene || app.ui.layout == ViewLayout::Only2D)
}

/// Adds Baking's bar and, above it, the compiling shaders notice, the line on the last bake's failed maps, then the
/// warnings for the next bake.
fn add_bake_lines<'c>(
    members: &mut Members<'c>,
    app: &'c TextureCraftApp,
    bake_bar: &'c mut Option<bake_bar::BarOutput>,
    failed_maps: &'c mut Option<craft::ui::notices::NoticeOutput>,
) {
    use SlotAlign::Centre;
    use SlotEdge::Bottom;

    members.add(bake_bar::bar(app, bake_bar), Slot::new(Bottom, Centre, 0));
    members.add(bake_bar::status(app), Slot::new(Bottom, Centre, 1));
    members.add(crate::shader_compile_notice::placed(app), Slot::new(Bottom, Centre, 2));
    members.add(failed_maps_line::failed_maps_line(app, failed_maps), Slot::new(Bottom, Centre, 3));
    members.add(bake_checks::warnings_line(app), Slot::new(Bottom, Centre, 4));
}

/// Shows Baking's bar and the lines above it at the bottom of the room `ui` has left (both views), for a pass whose
/// 3D view is too narrow to hold them (`bake_spans_views`), and applies the bar's press and the line's link.
pub(crate) fn show_bake_lines(app: &mut TextureCraftApp, ui: &mut Ui) {
    let mut bar_output = None;
    let mut failed_output = None;
    {
        let mut members = Members { placed: Vec::new(), slots: Vec::new() };
        add_bake_lines(&mut members, app, &mut bar_output, &mut failed_output);
        let Members { mut placed, slots } = members;
        let furniture = ViewFurniture::new(slots).spaced(ui);
        arrange(ui, &furniture, &mut placed);
    }
    if let Some(output) = bar_output {
        output.apply(app);
    }
    if let Some(output) = failed_output {
        failed_maps_line::apply(app, &output);
    }
}

/// Builds the view's members over a shared borrow of the app and shows them; each member with an output fills its own field of `outs`.
fn arrange_members(app: &TextureCraftApp, ui: &mut Ui, view: NavView, canvas: Option<&CanvasView>, outs: &mut FurnitureOutputs) {
    use SlotAlign::{Centre, End, Start};
    use SlotEdge::{Bottom, Top};

    let baking = app.ui.mode == Mode::Baking;
    let scene = view == NavView::Scene;
    let entries = camera_entries(app);
    let gizmo = axis_gizmo(app, canvas);
    let set_label = canvas.copied().and_then(|view| crate::uv_tile_grid::hover_label(&app.session, app.ui.uv_tile_info, &view, ui.ctx().pointer_hover_pos()));
    let FurnitureOutputs { camera, tile_info, view_mode, nav, render, bake_bar, bake_card, failed_maps } = outs;

    let mut members = Members { placed: Vec::new(), slots: Vec::new() };
    members.add(camera_select(app, &entries, camera), Slot::new(Top, Centre, 0));
    if !scene {
        members.add(tile_info_toggle(app, tile_info), Slot::new(Top, Centre, 0));
    }
    members.add(view_mode_picker::placed(app, view_mode), Slot::new(Top, Centre, 0));
    members.add(solo_notice(app), Slot::new(Top, Start, 0));
    members.add(mode_notice(app, scene), Slot::new(Top, Start, 1));
    members.add(nav_buttons::placed(app, view, nav), Slot::new(Top, End, 0));
    if scene {
        members.add(render_mode::card(app, render), Slot::new(Top, Start, 2));
    }
    // The Baking card belongs to the 3D view, whose overlays it switches
    if baking && scene {
        members.add(bake_visualization_panel::card(app, bake_card), Slot::new(Top, Start, 3));
    }
    // Baking's bar sits under one view only (the 3D one in a split). Above the bar: the compiling shaders notice, the
    // line on the last bake's failed maps, then the warnings for the next bake
    if bake_pane(app, view) {
        add_bake_lines(&mut members, app, bake_bar, failed_maps);
    }
    if let Some(gizmo) = gizmo {
        members.add(Some(Placed::new("axis gizmo", gizmo)), Slot::new(Bottom, if scene { Start } else { End }, 0));
    }
    // The path hint sits right of the gizmo on the bottom-start line
    members.add(super::path_overlay::hint(app), Slot::new(Bottom, Start, 0));
    members.add(set_label.map(|text| Placed::new("set label", Text::new(text))), Slot::new(Bottom, Start, 0));
    members.add(mask_badge(app), Slot::new(Bottom, Start, 1));

    let Members { mut placed, slots } = members;
    // PLAN: viewport-w5's viewport-wide notice builds its `ViewFurniture` with `new` and must call `spaced(ui)` as this does.
    let furniture = ViewFurniture::new(slots).spaced(ui);
    arrange(ui, &furniture, &mut placed);
}

/// Applies the navigation column's drag to the pane's view.
fn apply_nav(app: &mut TextureCraftApp, ui: &Ui, view: NavView, drag: NavDrag, canvas: Option<&mut CanvasView>) {
    let Some(button) = view.buttons().get(drag.button).copied() else { return };
    nav_buttons::apply(app, view, button, drag, canvas, ui.ctx().pixels_per_point());
}

/// The camera select's entries: the default camera, the saved cameras, and saving the current view as one.
fn camera_entries(app: &TextureCraftApp) -> Vec<Entry<CameraPick>> {
    let mut entries = vec![Entry::new(CameraPick::Default, tr(DEFAULT_CAMERA).to_owned())];
    entries.extend(app.session.doc.project.cameras.iter().enumerate().map(|(index, camera)| Entry::new(CameraPick::Camera(index), camera.name.clone())));
    entries.push(Entry::separator());
    entries.push(Entry::new(CameraPick::SaveNew, tr("Save view as camera").to_owned()).stepped(false));
    entries
}

/// The camera select of the header, shown while a project is open (with none there is no camera to pick).
fn camera_select<'c>(app: &'c TextureCraftApp, entries: &'c [Entry<CameraPick>], out: &'c mut Option<EditResponse<CameraPick>>) -> Option<Placed<'c>> {
    if !app.session.project_open {
        return None;
    }
    let current = camera_cmds::current(&app.session).map_or(CameraPick::Default, CameraPick::Camera);
    let select = Select::new(tr("View camera").to_owned(), Bind::given(current), entries).look(SelectLook::Quiet);
    Some(Placed::with_output("camera", select, out))
}

/// The 2D view's toggle of the tile numbers and the hover label, shown for a UV tile project.
fn tile_info_toggle<'c>(app: &'c TextureCraftApp, out: &'c mut Option<ToggleButtonOutput>) -> Option<Placed<'c>> {
    if !crate::viewport::uv_tile_project(app) {
        return None;
    }
    let toggle = ToggleButton::new(tr("UV tile info").to_owned(), Bind::given(app.ui.uv_tile_info)).icon(IconId::new("dots-nine")).icon_only();
    Some(Placed::with_output("uv tile info", toggle, out))
}

/// The line that says a layer is soloed: the view does not show the whole stack.
fn solo_notice(app: &TextureCraftApp) -> Option<Placed<'_>> {
    let solo = app.session.solo?;
    let layer = app.session.doc.project.layers.get(&solo.layer)?;
    let text = if solo.ignore_mask { trf("Solo: {layer} (mask ignored)", &[("layer", &layer.name)]) } else { trf("Solo: {layer}", &[("layer", &layer.name)]) };
    Some(Placed::new("solo notice", Text::new(text).tone(Tone::Warn)))
}

/// The line that says what the quick mask or the equipped Projection tool does in this view.
fn mode_notice(app: &TextureCraftApp, scene: bool) -> Option<Placed<'_>> {
    let text = if scene {
        // `quick_mask_shown` also needs Painting mode; the notice shows whenever the quick mask is edited
        (app.session.quick_mask.editing && app.picking_id_color.is_none()).then(|| tr("Editing quick mask: paint where painting is allowed (U to finish)"))?
    } else {
        super::paint_tool::projection_hint_shown(app).then(|| tr("Projection paints in the 3D view"))?
    };
    Some(Placed::new("mode notice", Text::new(text.to_owned()).tone(Tone::Bad)))
}

/// The label that says a view shows one layer's mask alone and how to leave it.
fn mask_badge(app: &TextureCraftApp) -> Option<Placed<'_>> {
    let layer = mask_view_layer(app)?;
    let name = app.session.doc.project.layers.get(&layer).map(|layer| layer.name.as_str()).unwrap_or_default();
    Some(Placed::new("mask badge", Text::new(trf("MASK: {layer}", &[("layer", &name)])).tone(Tone::Accent)))
}

/// The axis gizmo of the view: the scene's axes in 3D while they are shown, the texture's U and V in 2D.
fn axis_gizmo(app: &TextureCraftApp, canvas: Option<&CanvasView>) -> Option<AxisGizmo> {
    match canvas {
        Some(view) => Some(AxisGizmo::uv(view)),
        None => app.ui.prefs.show_world_axes.then(|| AxisGizmo::scene(app.session.camera.view())),
    }
}

/// Whether the quick mask replaces whatever view mode is chosen: editing it in Painting mode, unless picking an ID colour
pub(crate) fn quick_mask_shown(app: &TextureCraftApp) -> bool {
    app.ui.mode == Mode::Painting && app.session.quick_mask.editing && app.picking_id_color.is_none()
}

/// The layer whose mask the view really displays: none while the quick mask takes over the view
fn mask_view_layer(app: &TextureCraftApp) -> Option<LayerId> {
    match app.session.view {
        ViewMode::Mask(layer) if !quick_mask_shown(app) => Some(layer),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Pos2;
    use texturecraft_engine::geom::primitives;
    use texturecraft_engine::session::Session;

    /// The rect of every child no smaller than a point wide, that is, every child that is shown.
    fn shown(rects: &[Rect]) -> Vec<Rect> {
        rects.iter().copied().filter(|rect| rect.is_positive()).collect()
    }

    fn assert_apart(rects: &[Rect], context: &str) {
        for (at, a) in rects.iter().enumerate() {
            for b in &rects[at + 1..] {
                assert!(!a.intersects(*b), "{context}: {a:?} overlaps {b:?}");
            }
        }
    }

    #[test]
    fn members_of_a_slot_line_sit_side_by_side_lines_stack_and_a_member_that_does_not_fit_is_dropped() {
        use SlotAlign::{Centre, End, Start};
        use SlotEdge::{Bottom, Top};

        let slots = vec![Slot::new(Top, Centre, 0), Slot::new(Top, Centre, 0), Slot::new(Top, Centre, 1), Slot::new(Top, End, 0), Slot::new(Bottom, Start, 0)];
        let sizes = [Vec2::new(100.0, 20.0), Vec2::new(100.0, 20.0), Vec2::new(80.0, 30.0), Vec2::new(60.0, 20.0), Vec2::new(50.0, 40.0)];
        let mut furniture = ViewFurniture::new(slots);
        furniture.gap = 4.0;
        furniture.pad = 8.0;

        let room = Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 400.0));
        let mut rects = Vec::new();
        furniture.place(room, &sizes, &mut rects);
        assert_eq!(shown(&rects).len(), sizes.len(), "everything fits a roomy view");
        assert!(rects[0].right() < rects[1].left(), "members of one line sit side by side");
        assert_eq!(rects[0].top(), rects[1].top(), "and share a top");
        assert!(rects[2].top() > rects[0].bottom(), "the next line lies below");
        assert!(rects[4].bottom() > rects[2].bottom(), "the bottom edge's line lies below the top edge's");
        for rect in &rects {
            assert!(room.contains_rect(*rect), "{rect:?} leaves the room");
        }
        assert_apart(&rects, "roomy");

        let mut dropped = false;
        let mut width = room.width();
        while width > 40.0 {
            let room = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 400.0));
            furniture.place(room, &sizes, &mut rects);
            let kept = shown(&rects);
            dropped |= kept.len() < sizes.len();
            for rect in &kept {
                assert!(room.contains_rect(*rect), "{width}: {rect:?} leaves the room");
            }
            assert_apart(&kept, "narrowed");
            width -= 5.0;
        }
        assert!(dropped, "a narrow enough view drops the members that do not fit");
    }

    #[test]
    fn the_mask_label_hides_while_the_quick_mask_replaces_the_mask_view() {
        // The harness draws the UI, so another test's interface language must not be active
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = Session::new_project("t", primitives::plane(2.0, 4), "test", None, 128).unwrap();
        let mut harness = egui_kittest::Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .build_eframe(|context| TextureCraftApp::new(context, session));
        let app = harness.state_mut();
        app.ui.mode = Mode::Painting;
        app.session.view = ViewMode::Mask(LayerId(7));

        assert_eq!(mask_view_layer(app), Some(LayerId(7)));

        app.session.quick_mask.editing = true;

        assert!(quick_mask_shown(app));
        assert_eq!(mask_view_layer(app), None, "the quick mask is on screen, not the layer mask");

        app.session.quick_mask.editing = false;

        assert_eq!(mask_view_layer(app), Some(LayerId(7)), "the label returns with the mask view");
    }
}
