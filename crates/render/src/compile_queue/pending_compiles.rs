use super::Priority;
use std::collections::VecDeque;

pub(super) type Work = Box<dyn FnOnce() + Send>;

pub(super) struct PendingCompiles {
    pub(super) interactive: VecDeque<(u64, Work)>,
    pub(super) previews: VecDeque<(u64, Work)>,
    pub(super) background: VecDeque<(u64, Work)>,
    pub(super) next_id: u64,
    pub(super) interactive_worker: bool,
    pub(super) background_running: usize,
    pub(super) background_workers: usize,
    pub(super) workers: Vec<std::thread::JoinHandle<()>>,
    pub(super) closing: bool,
}

impl PendingCompiles {
    pub(super) fn jobs(&mut self, priority: Priority) -> &mut VecDeque<(u64, Work)> {
        match priority {
            Priority::Interactive => &mut self.interactive,
            Priority::Preview => &mut self.previews,
            Priority::Background => &mut self.background,
        }
    }
}
