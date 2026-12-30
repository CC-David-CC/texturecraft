use std::fmt::Debug;
use std::hash::Hash;

use craft::behavior::{CursorIcon, HitPriority, HitShape};
use craft::keymap::Mods;
use craft::ui::canvas::CanvasSpace;
use craft::ui::primitives::Draw;
use craft::ui::style::{StateSet, StyleCx};
use egui::Pos2;
use serde_json::Value;

use crate::TextureCraftApp;

/// A projection gizmo whose handles a drag edits: the handles are parts of the canvas's arena, so a press on one is
/// the gizmo's and never the tool's
// PLAN: the contract bound is `Clone + Send + 'static`; the start of a drag lives in a framework memory slot, which
// takes only `Send + Sync` values, so `Sync` is added (both gizmos are plain data)
pub(crate) trait Gizmo: Clone + Send + Sync + 'static {
    /// What a drag on one of its handles does
    type Grab: Copy + Eq + Hash + Debug + Send + Sync + 'static;

    /// The gizmo of the selected fill's projection on the canvas `space` shows
    fn of(app: &TextureCraftApp, space: &CanvasSpace) -> Option<Self>;

    /// Its handles in screen points: what a press on each grabs, where it is hit and its rank against the others
    fn handles(&self) -> Vec<(Self::Grab, HitShape, HitPriority)>;

    /// Whether `other` shows the same projection: a drag goes on only while the projection it began on shows
    fn same_projection(&self, other: &Self) -> bool;

    /// The command and params a drag of `grab` from `from` to `to` runs, with `mods` held (a gizmo with snap steps
    /// snaps while Command is held)
    fn edit(&self, app: &TextureCraftApp, space: &CanvasSpace, grab: Self::Grab, from: Pos2, to: Pos2, mods: Mods) -> Option<(&'static str, Value)>;

    /// The edits that put the projection back to its own placement, in order: what a cancelled drag applies. An edit
    /// back to the press point is not that for a handle that places the frame on the surface under the pointer, so each
    /// gizmo gives the start projection's placement itself; none for a projection that was not placed.
    fn restore(&self, app: &TextureCraftApp) -> Vec<(&'static str, Value)>;

    /// The cursor over `grab`, or dragging it
    fn cursor(&self, grab: Self::Grab, dragging: bool) -> CursorIcon;

    /// Paints the gizmo, each handle in `state_of` its grab: the arena's own hover and press of that handle's part
    fn paint(&self, draw: &Draw<'_>, style: &StyleCx<'_>, state_of: impl Fn(Self::Grab) -> StateSet);
}
