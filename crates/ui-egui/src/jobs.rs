//! The app's background jobs: each feature's [`JobQueue`] on the host's [`Jobs`], and the one reading of a queue's
//! result for a key ([`take`], [`drop_key`]).
//!
//! `take` and `drop_key` serve a queue with one live key at a time (a bake's set, a save's or a high poly load's
//! project). The queue only pops its oldest result of any key, so a queue holding several live keys at once reads
//! [`JobQueue::try_recv`] itself and matches the keys.

use std::hash::Hash;
use std::sync::Arc;

use craft::host::queue::{JobQueue, QueueOptions};
use craft::host::{Jobs, Wake};

/// Jobs run on a lane of their own on native; wasm32 has no threads, so its queues have no lanes and [`take`] runs
/// their work inline.
const LANES: usize = if cfg!(target_arch = "wasm32") { 0 } else { 1 };

/// The host's job runner and the wake that repaints the app when a job finishes: every app queue is built from it.
pub(crate) struct AppJobs {
    jobs: Arc<dyn Jobs>,
    wake: Wake,
}

impl AppJobs {
    /// The queues of [`queue`](Self::queue) run on `jobs` (the host's) and call `wake` after each finished job.
    pub(crate) fn new(jobs: Arc<dyn Jobs>, wake: Wake) -> Self {
        AppJobs { jobs, wake }
    }

    /// A queue of one feature's jobs, `name` labelling its thread. Every app queue submits at `Priority::VISIBLE`.
    pub(crate) fn queue<K: Clone + Eq + Hash + Send + 'static, R: Send + 'static>(&self, name: &'static str) -> JobQueue<K, R> {
        JobQueue::new(Arc::clone(&self.jobs), self.wake.clone(), QueueOptions { lanes: LANES, name, ..QueueOptions::default() })
    }

    /// The wake the queues call, for a job that also streams partial results (a bake's maps) and must repaint for them.
    pub(crate) fn wake(&self) -> Wake {
        self.wake.clone()
    }
}

/// What [`take`] found for a key.
#[derive(Debug, PartialEq)]
pub(crate) enum Taken<R> {
    /// The key's job is waiting or running.
    Running,
    /// The key's job finished with this result; the next `take` of the key no longer sees it.
    Done(R),
    /// The key has no job and no result: its job panicked, was dropped, or its result was taken already.
    Lost,
}

/// The result of `key`'s job in a queue with one live key, and drops the results of other keys it meets on the way.
pub(crate) fn take<K: Clone + Eq + Hash + Send + 'static, R: Send + 'static>(queue: &JobQueue<K, R>, key: &K) -> Taken<R> {
    // wasm32 queues have no lanes: step the job here. Never on native, where it would run on the UI thread.
    if cfg!(target_arch = "wasm32") {
        queue.run_inline(1);
    }
    // Read before the results: a job that ends between the two reads has filed its result by then (the queue files
    // it and leaves `running` in one lock hold), so it comes out as done, never as lost.
    let live = queue.contains(key);
    while let Some(finished) = queue.try_recv() {
        if finished.key == *key {
            return Taken::Done(finished.result);
        }
    }
    if live { Taken::Running } else { Taken::Lost }
}

/// Drops `key`'s waiting job, cancels its running one (whose result is then never filed) and discards every filed
/// result (the queue has one live key), so a job submitted again under the key never meets an older answer. A
/// cancelled running job keeps the key until it ends: `contains` stays true and a new job of the key waits behind it.
pub(crate) fn drop_key<K: Clone + Eq + Hash + Send + 'static, R: Send + 'static>(queue: &JobQueue<K, R>, key: &K) {
    queue.reprioritize(|k, priority| (k != key).then_some(priority));
    while queue.try_recv().is_some() {}
}

#[cfg(test)]
mod tests {
    use craft::host::ManualJobs;
    use craft::host::queue::Priority;

    use super::*;

    /// A queue on jobs that run only when the test says, and the runner itself
    fn manual_queue() -> (Arc<ManualJobs>, JobQueue<u64, &'static str>) {
        let manual = Arc::new(ManualJobs::new());
        let queue = AppJobs::new(Arc::clone(&manual) as Arc<dyn Jobs>, Wake::none()).queue("test");
        (manual, queue)
    }

    #[test]
    fn a_finished_job_comes_back_once_and_a_panicked_one_is_lost() {
        let (manual, queue) = manual_queue();

        queue.submit(1, Priority::VISIBLE, |_| "baked");
        assert_eq!(take(&queue, &1), Taken::Running, "a job that has not run yet is still running");

        manual.run_all();
        assert_eq!(take(&queue, &1), Taken::Done("baked"));
        assert_eq!(take(&queue, &1), Taken::Lost, "a result comes back once");

        queue.submit(2, Priority::VISIBLE, |_| panic!("the worker failed"));
        manual.run_all();
        assert_eq!(take(&queue, &2), Taken::Lost, "a job that panicked never answers");
    }

    #[test]
    fn a_dropped_key_never_returns_an_older_result() {
        let (manual, queue) = manual_queue();

        // The first job's result is filed before its key is dropped (a bake on a mesh swapped away)
        queue.submit(1, Priority::VISIBLE, |_| "old mesh");
        manual.run_all();
        drop_key(&queue, &1);

        // Another key's result is filed ahead of the restarted job's
        queue.submit(2, Priority::VISIBLE, |_| "other set");
        manual.run_all();
        queue.submit(1, Priority::VISIBLE, |_| "new mesh");
        manual.run_all();

        assert_eq!(take(&queue, &1), Taken::Done("new mesh"), "neither the dropped result nor another key's comes back");
        assert_eq!(take(&queue, &1), Taken::Lost);
    }
}
