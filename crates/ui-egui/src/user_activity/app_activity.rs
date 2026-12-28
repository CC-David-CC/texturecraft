use super::*;
use std::sync::Arc;

/// The app's hold on its [`UserActivity`]. Dropping it with the app cancels the work that waits for the user to be
/// idle, which would otherwise keep its file-work threads for good.
#[derive(Default)]
pub(crate) struct AppActivity(Arc<UserActivity>);

impl AppActivity {
    /// The flag for the workers
    pub(crate) fn share(&self) -> Arc<UserActivity> {
        Arc::clone(&self.0)
    }
}

impl std::ops::Deref for AppActivity {
    type Target = UserActivity;

    fn deref(&self) -> &UserActivity {
        &self.0
    }
}

impl Drop for AppActivity {
    fn drop(&mut self) {
        self.0.closed.store(true, Ordering::Release);
    }
}
