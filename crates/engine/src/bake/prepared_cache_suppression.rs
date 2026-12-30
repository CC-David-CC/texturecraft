use std::cell::Cell;

thread_local! {
    static SUPPRESSED: Cell<bool> = const { Cell::new(false) };
}

/// Keep cache suppression local to the synchronous request and restore it on every exit.
pub(super) struct PreparedCacheSuppression {
    previously_suppressed: bool,
}

impl PreparedCacheSuppression {
    pub(super) fn during<T>(operation: impl FnOnce() -> T) -> T {
        let _scope = Self { previously_suppressed: SUPPRESSED.replace(true) };
        operation()
    }

    pub(super) fn active() -> bool {
        SUPPRESSED.get()
    }
}

impl Drop for PreparedCacheSuppression {
    fn drop(&mut self) {
        SUPPRESSED.set(self.previously_suppressed);
    }
}
