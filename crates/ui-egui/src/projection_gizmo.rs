//! A drag on a handle of the selected fill's projection gizmo, a planar or warp frame or a round projector: one undo
//! step per drag, the projection updating live. The handles are parts of the canvas's arena ([`GizmoHandles`]), so a
//! press on one is the gizmo's and never the tool's, and the brush cursor yields over them.

mod gizmo;
pub(crate) mod shown_gizmo;

use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use craft::behavior::{CancelReason, GesturePhase, Metrics, PartKey, PointerButton, PressPhase, Sense};
use craft::keymap::Mods;
use craft::theme::Variant;
use craft::ui::canvas::{CanvasSpace, ToolHost};
use craft::ui::contract::{Common, Component, Cx, MeasureCx, NoValue, Outcome, PaintUi, PartsCx, Pointer as _, Props as _, Remember as _, Role, Show as _};
use craft::ui::primitives::cancel_press_of;
use craft::ui::style::{ComponentStyle, StyleCx};
use egui::{Pos2, Rect, Response, Ui, Vec2};
use serde_json::json;

use crate::TextureCraftApp;
use crate::i18n::tr;

pub(crate) use gizmo::Gizmo;
pub(crate) use shown_gizmo::show;

/// A handle of the gizmo: `HANDLE.at(grab_index(grab))`
const HANDLE: PartKey = PartKey::new("handle");

/// The part index of `grab`: a hash of the grab itself, not its place among the handles, so a press keeps its handle
/// when another handle comes or goes during the drag (a frame turned edge-on hides its ring). `DefaultHasher::new`
/// has fixed keys, so the index is the same in every pass.
fn grab_index<Grab: Hash>(grab: Grab) -> u64 {
    let mut hasher = DefaultHasher::new();
    grab.hash(&mut hasher);
    hasher.finish()
}

/// The id the gizmo's handles are shown under: one 3D view shows one gizmo, so one id serves both kinds
fn handles_id() -> egui::Id {
    egui::Id::unique("texturecraft.projection_gizmo.handles")
}

/// One pointer step of a drag on a handle
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct GizmoMove<Grab> {
    /// The handle dragged
    pub(crate) grab: Grab,
    /// Where the press went down
    pub(crate) from: Pos2,
    /// Where the pointer is
    pub(crate) to: Pos2,
    /// The modifiers held
    pub(crate) mods: Mods,
}

/// What a drag on the gizmo's handles did in one pass; a pass reports only the phases its own input brought
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum GizmoGesture<Grab> {
    /// The press passed slop: the drag begins, its first move with it
    Begin(GizmoMove<Grab>),
    /// The drag moved
    Update(GizmoMove<Grab>),
    /// The button came up, the last move with it
    Commit(GizmoMove<Grab>),
    /// The drag ended without a release, `reason` saying why; the press went down at `from` on `grab`
    Cancel {
        /// The handle dragged
        grab: Grab,
        /// Where the press went down
        from: Pos2,
        /// Why it ended
        reason: CancelReason,
    },
    /// Alt went down mid-drag: the drag ends where it is and the rest of the press, from `at`, is the view's
    // PLAN: vp.A7 lists Begin, Update, Commit and Cancel; the Alt hand-over (S-K14 (A)) needs the press position the
    // canvas's tool resumes from, which none of them carries
    HandOver {
        /// The pointer when Alt went down
        at: Pos2,
    },
}

/// What [`GizmoHandles`] reports
// PLAN: vp.A7 types the output by `G::Grab`; the host edits from the gizmo as it was at the press (each edit is the
// whole drag from `from`), which only the control holds, so the output carries it and is typed by the gizmo
pub(crate) struct GizmoHandlesOutput<G: Gizmo> {
    /// The control's response
    pub(crate) response: Response,
    /// The drag's step this pass
    pub(crate) gesture: Option<GizmoGesture<G::Grab>>,
    /// The gizmo as the drag found it at its start, while `gesture` is set
    pub(crate) start: Option<G>,
    /// Whether the drag's edits opened an undo step yet, shared with the press slot so it lasts the drag; the host
    /// sets it when an edit changed the document and merges into the step only once it is set
    pub(crate) opened: Option<Arc<AtomicBool>>,
}

impl<G: Gizmo> Outcome for GizmoHandlesOutput<G> {
    type Value = NoValue;

    fn response(&self) -> &Response {
        &self.response
    }
}

/// The look of the handles: each gizmo paints its own through the theme's tokens
#[derive(Clone, Debug, PartialEq, ComponentStyle)]
#[non_exhaustive]
pub(crate) struct GizmoHandlesStyle {
    #[style(metrics)]
    metrics: Metrics,
}

/// A drag under way: the gizmo at the press, the handle and where the press went down
#[derive(Clone)]
struct Held<G: Gizmo> {
    start: G,
    /// The mesh the drag began on: a project opened or a mesh replaced under the drag ends it, as a layer there may
    /// have the same id
    mesh: u64,
    grab: G::Grab,
    from: Pos2,
    opened: Arc<AtomicBool>,
}

/// The press slot: `Some` once the press became a drag; a press within slop holds nothing, so a click with no drag
/// changes nothing
#[derive(Clone)]
struct DragSlot<G: Gizmo>(Option<Held<G>>);

impl<G: Gizmo> Default for DragSlot<G> {
    fn default() -> Self {
        DragSlot(None)
    }
}

/// The handles of a projection gizmo on the canvas: each one a part ranked as the gizmo says, its cursor the gizmo's,
/// lit under the pointer and while dragged.
///
/// - Pointer: a primary drag on a handle reports `Begin`, `Update` and `Commit`; Escape or a window blur reports
///   `Cancel` with its reason; a projection replaced under the drag (`Gizmo::same_projection` false, or another mesh) reports
///   `Cancel(HostChanged)`; Alt pressed mid-drag reports `HandOver`. A press that never passes slop reports nothing.
/// - Withheld (Alt held, a Move on model hold, a press the tool's order takes first: a waiting pick, a held S, V or R,
///   the brush resize chord; or an open popup the app keeps): no handles, so neither a handle cursor nor a press.
/// - Keyboard: none; the Projection properties set every value a handle drags.
#[derive(craft::ui::contract::Component, craft::ui::contract::Props)]
#[component(canvas_control, content_painter, unregistered)]
pub(crate) struct GizmoHandles<'a, G: Gizmo + 'static> {
    #[common]
    common: Common,
    gizmo: &'a G,
    /// The session's mesh, which a drag keeps only while it stays the one the drag began on
    mesh: u64,
    /// No handles: Alt is held, the Move on model pad is held, the tool takes the press first, or an open popup owns
    /// the next press
    #[prop]
    withheld: bool,
    report: Report<G>,
}

struct Report<G: Gizmo> {
    gesture: Option<GizmoGesture<G::Grab>>,
    start: Option<G>,
    opened: Option<Arc<AtomicBool>>,
}

impl<G: Gizmo> Default for Report<G> {
    fn default() -> Self {
        Report { gesture: None, start: None, opened: None }
    }
}

impl<'a, G: Gizmo> GizmoHandles<'a, G> {
    /// The handles of `gizmo` on the session's mesh `mesh` (`Session::mesh_id`)
    pub(crate) fn new(gizmo: &'a G, mesh: u64) -> Self {
        GizmoHandles { common: Common::new(), gizmo, mesh, withheld: false, report: Report::default() }.label(tr("Projection gizmo").to_owned())
    }
}

impl<G: Gizmo> Component for GizmoHandles<'_, G> {
    const ROLE: Role = Role::GROUP;
    const STOPS: bool = false;
    const SHOWS_LABEL: bool = false;
    const OVERLAYS: bool = false;
    type Style = GizmoHandlesStyle;
    type Output = GizmoHandlesOutput<G>;

    fn style(_: &StyleCx<'_>, _: Self::StyleKey) -> GizmoHandlesStyle {
        GizmoHandlesStyle { metrics: Metrics::new() }
    }

    fn measure(&mut self, _: &MeasureCx<'_, Self>) -> Vec2 {
        Vec2::ZERO
    }

    /// Every handle the gizmo offers; none while withheld, unless a drag holds one (Alt mid-drag hands the press over
    /// in `update`, and a handle gone under its press would cancel the drag instead)
    fn parts(&mut self, _rect: Rect, cx: &mut PartsCx<'_, Self>) {
        let dragging = cx.press_slot::<DragSlot<G>>().is_some_and(|slot| slot.0.is_some());
        if self.withheld && !dragging {
            return;
        }
        // A handle takes the whole press, its click too: a drag-only part over the canvas leaves the click, and with it
        // the press, to the canvas's tool beneath
        for (grab, shape, priority) in self.gizmo.handles() {
            cx.part(HANDLE.at(grab_index(grab)), shape)
                .sense(Sense::PRESS)
                .priority(priority)
                .cursor(self.gizmo.cursor(grab, false))
                .drag_cursor(self.gizmo.cursor(grab, true))
                .pointer_only("the Projection properties set what each handle drags");
        }
    }

    /// The press phases reach only the pass that has the frame's input, so a second pass of the frame reports no
    /// gesture and the host applies each step once
    fn update(&mut self, cx: &mut Cx<'_, Self>) {
        let mut held = cx.press_slot::<DragSlot<G>>().as_ref().and_then(|slot| slot.0.clone());
        let opened_before = held.as_ref().map(|drag| Arc::clone(&drag.opened));

        // The projection the drag began on is gone (another layer, another kind, another project or mesh): the drag
        // ends, its edits kept
        if let Some(drag) = held.take_if(|drag| drag.mesh != self.mesh || !self.gizmo.same_projection(&drag.start)) {
            self.report.gesture = Some(GizmoGesture::Cancel { grab: drag.grab, from: drag.from, reason: CancelReason::HostChanged });
            self.report.start = Some(drag.start);
        }

        for (grab, _, _) in self.gizmo.handles() {
            let Some(result) = cx.part_if_declared(HANDLE.at(grab_index(grab))) else { continue };
            let mods = result.press.mods;
            let mine = held.as_ref().is_some_and(|drag| drag.grab == grab);
            match result.press.phase {
                PressPhase::DragStart { start, pos, .. } if start.button == PointerButton::Primary && held.is_none() => {
                    let drag = Held { start: self.gizmo.clone(), mesh: self.mesh, grab, from: start.origin, opened: Arc::new(AtomicBool::new(false)) };
                    self.report.gesture = Some(GizmoGesture::Begin(GizmoMove { grab, from: drag.from, to: pos, mods }));
                    self.report.start = Some(drag.start.clone());
                    held = Some(drag);
                }
                PressPhase::Drag { pos, .. } if mine => {
                    if let Some(drag) = held.take_if(|_| mods.alt) {
                        self.report.gesture = Some(GizmoGesture::HandOver { at: pos });
                        self.report.start = Some(drag.start);
                    } else if let Some(drag) = &held {
                        self.report.gesture = Some(GizmoGesture::Update(GizmoMove { grab, from: drag.from, to: pos, mods }));
                        self.report.start = Some(drag.start.clone());
                    }
                }
                PressPhase::Release { pos, .. } if mine => {
                    if let Some(drag) = held.take() {
                        self.report.gesture = Some(GizmoGesture::Commit(GizmoMove { grab, from: drag.from, to: pos, mods }));
                        self.report.start = Some(drag.start);
                    }
                }
                PressPhase::Cancel { reason, .. } if mine => {
                    if let Some(drag) = held.take() {
                        self.report.gesture = Some(GizmoGesture::Cancel { grab, from: drag.from, reason: CancelReason::from(reason) });
                        self.report.start = Some(drag.start);
                    }
                }
                _ => {}
            }
        }

        self.report.opened = held.as_ref().map(|drag| Arc::clone(&drag.opened)).or(opened_before);
        *cx.press_slot::<DragSlot<G>>() = held.map(|drag| DragSlot(Some(drag)));
    }

    fn paint(&mut self, ui: &mut PaintUi<'_>, cx: &Cx<'_, Self>) {
        let draw = ui.draw();
        ui.with_style(Variant::SECONDARY, |style| self.gizmo.paint(&draw, style, |grab| cx.part_state(HANDLE.at(grab_index(grab)))));
    }

    fn finish(self, cx: Cx<'_, Self>) -> GizmoHandlesOutput<G> {
        let Report { gesture, start, opened } = self.report;
        GizmoHandlesOutput { response: cx.response.clone(), gesture, start, opened }
    }
}

/// Shows `gizmo`'s handles on the canvas `canvas` (the `Canvas` response's id) that `space` describes, and runs what
/// their drag did this pass. `held` says which hold chords the canvas's tool found down this pass.
fn show_handles<G: Gizmo>(app: &mut TextureCraftApp, ui: &mut Ui, canvas: egui::Id, space: &CanvasSpace, gizmo: &G, held: crate::viewport::Held<'_>) {
    let mods = Mods::from_egui(&ui.input(|input| input.modifiers), craft::keymap::egui::platform(ui.ctx()));
    // Alt navigates, the held Move on model pad owns the pointer, the tool's own press order goes first, and an open
    // popup the app keeps (the Properties popup, the R layer list, a dropped image's channel menu) owns the next press
    let withheld = mods.alt
        || crate::move_on_model::holding(app)
        || crate::viewport::takes_before_gizmo(app, held, mods)
        || app.properties_popup.open
        || app.layer_pick_list.is_some()
        || app.decal_drop.is_some();
    let output = GizmoHandles::new(gizmo, app.session.mesh_id).withheld(withheld).id(handles_id()).show_at(ui, space.view.rect);
    let (Some(gesture), Some(start), Some(opened)) = (output.gesture, output.start, output.opened) else { return };

    if let GizmoGesture::HandOver { at } = gesture {
        // The edits so far stand as the drag's one undo step; the rest of the press orbits or turns the view
        ToolHost::hand_over_press(ui.ctx(), canvas, at);
        return;
    }
    let revision = app.session.revision;
    run(app, space, &start, &gesture, &opened);

    // The properties panel drew before this edit: one more frame shows its fields where the projection is now
    if app.session.revision != revision {
        ui.ctx().request_repaint();
    }
}

/// Runs one pass's step of a drag that began on `start`: each edit is the whole drag from the press. An edit merges
/// into the undo step only once an earlier edit of the drag changed the document (`opened`), so a first edit that
/// changed nothing never joins an unrelated earlier step. Escape (and a dismissal, a removal or a refusal) applies
/// [`Gizmo::restore`], when the drag changed anything; a window blur, a replaced projection and an Undo keep the
/// edits so far as the one step.
pub(crate) fn run<G: Gizmo>(app: &mut TextureCraftApp, space: &CanvasSpace, start: &G, gesture: &GizmoGesture<G::Grab>, opened: &AtomicBool) {
    let edit = |app: &TextureCraftApp, step: &GizmoMove<G::Grab>| start.edit(app, space, step.grab, step.from, step.to, step.mods);
    let steps = match gesture {
        GizmoGesture::Begin(step) => vec![(GesturePhase::Begin, None), (GesturePhase::Update, edit(&*app, step))],
        GizmoGesture::Update(step) => vec![(GesturePhase::Update, edit(&*app, step))],
        GizmoGesture::Commit(step) => vec![(GesturePhase::Commit, edit(&*app, step))],
        GizmoGesture::Cancel { reason, .. } if restores(*reason) && opened.load(Ordering::Relaxed) => {
            start.restore(&*app).into_iter().map(|edit| (GesturePhase::Cancel, Some(edit))).collect()
        }
        GizmoGesture::Cancel { .. } | GizmoGesture::HandOver { .. } => Vec::new(),
    };

    // The step list is `merged_phases`'; the merge flag is the drag's own fact, since a pass cannot know whether an
    // earlier pass's edit changed anything
    for (step, _) in crate::edit_merge::merged_phases(&steps) {
        let Some((command, mut params)) = step else { continue };
        params["merge"] = json!(opened.load(Ordering::Relaxed));
        let revision = app.session.revision;

        // Off the plane or past the size limits: the projection waits where it is
        if texturecraft_engine::execute(&mut app.session, command, &params).is_ok() && app.session.revision != revision {
            opened.store(true, Ordering::Relaxed);
        }
    }
}

/// Whether a drag cancelled for `reason` puts the projection back: Escape, a dismissal, a removal or a refusal do. A
/// window blur ends the drag as a release does (the button's release never comes), and a change of the document
/// under the drag (a replaced projection, an Undo) keeps it, since a revert would take that change back too.
fn restores(reason: CancelReason) -> bool {
    !reason.document_moved() && !matches!(reason, CancelReason::Blur | CancelReason::Unchanged)
}

/// Ends a drag on the gizmo before an Undo or Redo runs, so no later step of the drag merges into the step the Undo
/// lands on; the drag keeps its edits (`CancelReason::HostChanged`). Does nothing with no drag held.
// PLAN: chrome-w6's Undo and Redo route calls this before it undoes; `app.scene_canvas: Option<egui::Id>` is assumed
// (viewport-w6 writes it beside `scene_space`, hub-state declares it)
pub(crate) fn end_drag_before_undo(app: &TextureCraftApp, ctx: &egui::Context) {
    if let Some(canvas) = app.scene_canvas
        && ToolHost::controls_pressing(ctx, canvas)
    {
        cancel_press_of(ctx, handles_id());
    }
}
