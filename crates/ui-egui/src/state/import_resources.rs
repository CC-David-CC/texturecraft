use craft::behavior::Selection;

use super::{ImportRow, ResourceUsage};

/// File > Import resources: the files added so far, imported by the Import button
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ImportResources {
    pub rows: Vec<ImportRow>,
    /// The selected rows by id, with the lead and anchor the table keeps
    pub selection: Selection<u64>,
    /// The usage the list is narrowed to (None: all)
    pub filter: Option<ResourceUsage>,
    /// The project that was open when this window opened
    pub project: u64,
    /// This opening's identity, used to reject late file picker answers
    pub(crate) opening_id: u64,
    pub(crate) next_row: u64,
}
