//! A Move on model hold under way, kept in the app's state while its pad is held

use crate::move_on_model::MoveOnModel;

/// The Move on model pad held down: the fill it moves, and whether an edit of the hold has changed the project yet
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MoveHold {
    /// The fill whose projection the hold moves
    pub target: MoveOnModel,
    /// Whether an edit of the hold changed the project, opening its one undo step that later edits join (the edits' `merge` flag is this); a hold whose first edits change nothing opens it with the first that does
    pub(crate) opened: bool,
}

impl MoveHold {
    /// A hold of `target` that has edited nothing yet
    pub(crate) fn new(target: MoveOnModel) -> MoveHold {
        MoveHold { target, opened: false }
    }
}
