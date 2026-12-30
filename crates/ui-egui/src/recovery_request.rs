/// What a button of the recovery dialog asks for, by the copy's place in the list
pub(crate) enum RecoveryRequest {
    Recover(usize),
    Show(usize),
    AskToDiscard(usize),
    Discard(usize),
    Keep,
}
