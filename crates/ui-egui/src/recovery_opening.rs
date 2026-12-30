/// A copy Recover was pressed for
pub(crate) struct RecoveryOpening {
    pub(crate) path: String,
    /// The dialog has been drawn saying so, so the opening may begin
    pub(crate) announced: bool,
    /// The frame it was drawn in: the read waits for a later frame, not a later pass of the same one
    pub(crate) frame: u64,
}
