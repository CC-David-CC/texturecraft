/// A save asked for while a commit runs, started once the stroke is recorded, with the arguments of `start_save`.
pub(super) struct DeferredSave {
    pub(super) path: String,
    pub(super) adopt: bool,
    pub(super) for_prompt: bool,
    pub(super) remember: bool,
}
