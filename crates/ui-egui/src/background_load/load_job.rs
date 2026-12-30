use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::Receiver;

use texturecraft_engine::Session;

use super::AfterLoad;
use crate::i18n::trf;

/// The desktop worker's result and the state needed to apply it.
pub(crate) struct LoadJob {
    pub(super) file_name: String,
    pub(super) output: Receiver<texturecraft_engine::Result<Session>>,
    pub(super) finished: Receiver<()>,
    pub(super) after: AfterLoad,
    pub(super) project_id: u64,
    pub(super) saved_data_revision: u64,
    pub(super) remaining_paths: VecDeque<PathBuf>,
    pub(crate) cancel_focus_requested: bool,
}

impl LoadJob {
    /// The text beside the activity indicator.
    pub(crate) fn label(&self) -> String {
        let template = if matches!(self.after, AfterLoad::Create(_)) { "Creating {name}" } else { "Opening {name}" };
        trf(template, &[("name", &self.file_name)])
    }
}
