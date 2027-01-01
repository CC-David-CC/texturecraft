//! Settings › Resources › Cores kept for the UI, for all file work: export, import and bakes run
//! on a pool that leaves those cores free, like project saves do

use std::sync::Arc;

/// The file-work pool, rebuilt when the setting changes
static POOL: FileWorkPool = FileWorkPool::new("texturecraft-file-work");

mod file_work_pool;
pub use file_work_pool::FileWorkPool;

/// Worker threads file work and background previews may use: the shared pool's threads less the
/// cores kept for the UI, at least one
pub fn file_work_threads() -> usize {
    threads_left(rayon::current_num_threads(), reserved_cores())
}

#[cfg(not(target_arch = "wasm32"))]
fn reserved_cores() -> usize {
    crate::project_file::reserved_cores()
}

// The browser works on one thread and has no UI cores to keep.
#[cfg(target_arch = "wasm32")]
fn reserved_cores() -> usize {
    0
}

fn threads_left(pool_threads: usize, reserved_cores: usize) -> usize {
    pool_threads.saturating_sub(reserved_cores).max(1)
}

/// Run `work` on the file-work pool; with no cores kept, or where no pool can start, on the caller's
pub fn run_file_work<R: Send>(work: impl FnOnce() -> R + Send) -> R {
    run_with_reservation(reserved_cores(), work)
}

fn run_with_reservation<R: Send>(reserved: usize, work: impl FnOnce() -> R + Send) -> R {
    if reserved == 0 {
        return work();
    }

    // A one-thread file pool still needs its own worker. Sharing the only
    // worker with the UI can leave a frame waiting for an entire bake.
    let threads = threads_left(rayon::current_num_threads(), reserved);
    match pool(threads) {
        Some(pool) => pool.install(work),
        None => work(),
    }
}

fn pool(threads: usize) -> Option<Arc<rayon::ThreadPool>> {
    POOL.sized(threads)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kept_cores_leave_at_least_one_worker() {
        assert_eq!(threads_left(16, 1), 15);
        assert_eq!(threads_left(4, 8), 1);
    }

    #[test]
    fn work_runs_on_fewer_threads_than_the_shared_pool_when_cores_are_kept() {
        let shared = rayon::ThreadPoolBuilder::new().num_threads(4).build().unwrap();

        let threads = shared.install(|| pool(threads_left(rayon::current_num_threads(), 1)).unwrap().install(rayon::current_num_threads));

        assert_eq!(threads, 3);
    }

    #[test]
    fn reserving_the_only_worker_keeps_it_available_for_the_ui() {
        let ui = rayon::ThreadPoolBuilder::new().num_threads(1).build().unwrap();
        let worker = || std::thread::current().id();

        let (caller, reserved, shared) = ui.install(|| (worker(), run_with_reservation(1, worker), run_with_reservation(0, worker)));

        assert_ne!(reserved, caller, "a long bake must not block the only UI worker");
        assert_eq!(shared, caller, "zero reserved cores keeps using the caller's pool");
    }

    #[test]
    fn a_pool_follows_a_changed_thread_count() {
        let pool = FileWorkPool::new("test-pool");

        let first = pool.sized(2).unwrap().current_num_threads();
        let changed = pool.sized(3).unwrap().current_num_threads();

        assert_eq!((first, changed), (2, 3), "applied settings take effect at the next job");
    }
}
