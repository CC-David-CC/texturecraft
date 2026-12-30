use crate::state::NewProject;

/// What to do when a desktop load finishes.
pub(crate) enum AfterLoad {
    /// Remember the path and show Painting on success.
    Open { path: String },
    /// Apply the submitted form on success or restore it on failure.
    Create(Box<NewProject>),
}
