use super::Mouse;

#[derive(Clone, Copy)]
pub(super) enum Route {
    View(Mouse),
    Consume,
}
