use std::sync::Arc;

use texturecraft_engine::Session;
use texturecraft_engine::copy_claim::CopyClaim;

/// A saved project's autosave destination, also held by any writer still using it
pub(crate) struct AutosaveClaim {
    project_id: u64,
    saved_project: String,
    pub(crate) lock: Arc<CopyClaim>,
}

impl AutosaveClaim {
    pub(crate) fn new(session: &Session, saved_project: &str, lock: CopyClaim) -> Self {
        Self { project_id: session.project_id, saved_project: saved_project.to_owned(), lock: Arc::new(lock) }
    }

    /// Give up the name and delete its claim file, unless a writer still holds the claim: its last holder only unlocks
    pub(crate) fn release(self) {
        if let Some(claim) = Arc::into_inner(self.lock)
            && let Err(error) = claim.remove()
        {
            log::warn!("could not remove an autosave claim file: {error}");
        }
    }

    pub(crate) fn matches(&self, session: &Session) -> bool {
        self.project_id == session.project_id && session.path.as_deref() == Some(self.saved_project.as_str())
    }
}
