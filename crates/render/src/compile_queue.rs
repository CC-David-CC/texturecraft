mod priority;
pub(crate) use priority::Priority;

#[cfg(not(target_arch = "wasm32"))]
mod compile_observers;
#[cfg(not(target_arch = "wasm32"))]
mod pending_compiles;
#[cfg(not(target_arch = "wasm32"))]
mod ticket;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use ticket::Ticket;

#[cfg(not(target_arch = "wasm32"))]
use pending_compiles::PendingCompiles;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{
    Arc, Mutex, PoisonError,
    atomic::{AtomicBool, Ordering},
};

#[cfg(not(target_arch = "wasm32"))]
type PipelineResult<T> = std::sync::mpsc::Receiver<Result<T, String>>;

/// One interactive lane per device for the viewport and the brush, and a pool for background
/// and preview compiles that takes waiting interactive work first. A running background job
/// never holds up interactive work. Driver work and disk I/O run outside the queue lock.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct CompileQueue(Mutex<PendingCompiles>);

#[cfg(not(target_arch = "wasm32"))]
impl Default for CompileQueue {
    /// Background compiles may use half the cores, leaving the rest to the UI and the painting work
    fn default() -> Self {
        let cores = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
        Self::with_background_workers((cores / 2).max(1))
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl CompileQueue {
    pub(crate) fn with_background_workers(workers: usize) -> Self {
        Self(Mutex::new(PendingCompiles {
            interactive: Default::default(),
            previews: Default::default(),
            background: Default::default(),
            next_id: 0,
            interactive_worker: false,
            background_running: 0,
            background_workers: workers.max(1),
            workers: Vec::new(),
            closing: false,
        }))
    }

    pub(crate) fn submit(self: &Arc<Self>, priority: Priority, job: impl FnOnce() + Send + 'static) -> std::io::Result<Ticket> {
        let mut pending = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        self.start_worker(&mut pending, priority)?;
        let id = pending.next_id;
        pending.next_id = id.wrapping_add(1);
        pending.jobs(priority).push_back((id, Box::new(job)));
        Ok(Ticket { queue: Arc::downgrade(self), id, priority, observers: None })
    }

    pub(crate) fn submit_pipeline<T: Send + 'static>(
        self: &Arc<Self>,
        priority: Priority,
        owner: &Arc<crate::PipelineCompiles>,
        compile: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) -> Result<(PipelineResult<T>, Ticket), String> {
        let (send, result) = std::sync::mpsc::sync_channel(1);
        let observers = Arc::new(compile_observers::CompileObservers::new(owner));
        let reporting = observers.clone();
        let owner = owner.clone();
        let submitted = self.submit(priority, move || {
            let compiled = compile();
            if compiled.is_ok() {
                owner.compiled();
            }
            reporting.finish();
            let _ = send.send(compiled);
        });

        match submitted {
            Ok(mut ticket) => {
                ticket.observers = Some(observers);
                Ok((result, ticket))
            }
            Err(error) => {
                observers.finish();
                Err(error.to_string())
            }
        }
    }

    /// Run `job` once no work waits in either lane, so one run covers what the queued work adds.
    /// While `queued` is set a run already waits and this call adds none.
    pub(crate) fn submit_when_idle(self: &Arc<Self>, queued: &Arc<AtomicBool>, job: impl Fn() + Send + Sync + 'static) -> std::io::Result<()> {
        if queued.swap(true, Ordering::AcqRel) {
            return Ok(());
        }

        let submitted = self.queue_when_idle(queued.clone(), Arc::new(job));
        if submitted.is_err() {
            queued.store(false, Ordering::Release);
        }
        submitted
    }

    fn queue_when_idle(self: &Arc<Self>, queued: Arc<AtomicBool>, job: Arc<dyn Fn() + Send + Sync>) -> std::io::Result<()> {
        let queue = Arc::downgrade(self);
        let ticket = self.submit(Priority::Background, move || {
            // Requeue the snapshot behind waiting compiles
            if let Some(queue) = queue.upgrade()
                && queue.has_waiting_work()
                && queue.queue_when_idle(queued.clone(), job.clone()).is_ok()
            {
                return;
            }

            queued.store(false, Ordering::Release);
            job();
        });
        ticket.map(|_ticket| ())
    }

    /// Keep the interactive worker and every pool thread busy until the returned senders drop,
    /// so work submitted meanwhile stays queued
    #[cfg(test)]
    pub(crate) fn occupy_workers(self: &Arc<Self>) -> Vec<std::sync::mpsc::Sender<()>> {
        // Bounds only a failure: earlier work holding a worker this long has hung
        const START_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

        let workers = 1 + self.0.lock().unwrap_or_else(PoisonError::into_inner).background_workers;
        let (started, running) = std::sync::mpsc::channel();
        let release = (0..workers)
            .map(|_| {
                let (release, blocked) = std::sync::mpsc::channel::<()>();
                let started = started.clone();
                self.submit(Priority::Interactive, move || {
                    let _ = started.send(());
                    let _ = blocked.recv_timeout(START_WAIT);
                })
                .expect("a compile worker starts");
                release
            })
            .collect();
        for _ in 0..workers {
            running.recv_timeout(START_WAIT).expect("every compile worker takes a blocking job within the wait; one stays busy with earlier work");
        }
        release
    }

    fn has_waiting_work(&self) -> bool {
        let pending = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        !pending.interactive.is_empty() || !pending.previews.is_empty() || !pending.background.is_empty()
    }

    /// Finish work already accepted on both lanes before the driver is unloaded.
    pub(crate) fn shutdown(&self) {
        let workers = {
            let mut pending = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            pending.closing = true;
            std::mem::take(&mut pending.workers)
        };

        // Driver calls and cache writes can take the queue lock again
        for worker in workers {
            if worker.join().is_err() {
                log::error!("A GPU pipeline worker panicked during shutdown");
            }
        }
    }

    /// Make sure a worker will take the next job of `lane`. Interactive work beside a busy
    /// interactive worker also starts a free pool thread, so a burst gets the pool's cores.
    fn start_worker(self: &Arc<Self>, pending: &mut PendingCompiles, lane: Priority) -> std::io::Result<()> {
        if pending.closing {
            return Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "GPU pipeline queue closed"));
        }

        let pool_free = pending.background_running < pending.background_workers;
        match lane {
            Priority::Interactive if !pending.interactive_worker => self.spawn(pending, Priority::Interactive),
            Priority::Interactive => {
                // Without a pool thread the interactive worker still takes the job after its current one
                if pool_free && let Err(error) = self.spawn(pending, Priority::Background) {
                    log::debug!("no pool thread could start for interactive GPU pipeline work: {error}");
                }
                Ok(())
            }
            Priority::Background | Priority::Preview if pool_free => self.spawn(pending, Priority::Background),
            Priority::Background | Priority::Preview => Ok(()),
        }
    }

    fn spawn(self: &Arc<Self>, pending: &mut PendingCompiles, lane: Priority) -> std::io::Result<()> {
        let name = match lane {
            Priority::Interactive => "gpu-pipeline-compiler",
            Priority::Background | Priority::Preview => "gpu-pipeline-background",
        };
        let queue = self.clone();
        let worker = std::thread::Builder::new().name(name.into()).spawn(move || queue.run(lane))?;
        pending.workers.retain(|handle| !handle.is_finished());
        pending.workers.push(worker);
        match lane {
            Priority::Interactive => pending.interactive_worker = true,
            Priority::Background | Priority::Preview => pending.background_running += 1,
        }
        Ok(())
    }

    fn run(&self, lane: Priority) {
        loop {
            let job = {
                let mut pending = self.0.lock().unwrap_or_else(PoisonError::into_inner);
                let next = match lane {
                    Priority::Interactive => pending.interactive.pop_front(),

                    // Reserve the dedicated lane for the viewport and brush
                    Priority::Background | Priority::Preview => {
                        pending.interactive.pop_front().or_else(|| pending.previews.pop_front()).or_else(|| pending.background.pop_front())
                    }
                };
                let Some((_, job)) = next else {
                    match lane {
                        Priority::Interactive => pending.interactive_worker = false,
                        Priority::Background | Priority::Preview => pending.background_running -= 1,
                    }
                    return;
                };
                job
            };
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(job)).is_err() {
                log::error!("A GPU pipeline worker stopped before publishing its result");
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn shutdown_joins_both_lanes_and_finishes_accepted_jobs_without_holding_the_lock() {
        use std::time::{Duration, Instant};

        let queue = Arc::new(CompileQueue::with_background_workers(1));
        let releases = queue.occupy_workers();
        let nested = queue.clone();
        let (finished, result) = mpsc::channel();
        queue
            .submit(Priority::Preview, move || {
                let rejected = nested.submit(Priority::Background, || {}).is_err();
                finished.send(rejected).unwrap();
            })
            .unwrap();

        std::thread::scope(|scope| {
            let exit = scope.spawn(|| queue.shutdown());
            let deadline = Instant::now() + Duration::from_secs(10);
            while !queue.0.lock().unwrap().closing {
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }

            assert!(!exit.is_finished());
            assert!(queue.submit(Priority::Interactive, || {}).is_err());
            drop(releases);
            exit.join().unwrap();
        });

        assert!(result.try_recv().unwrap());
        let pending = queue.0.lock().unwrap();
        assert!(pending.workers.is_empty() && !pending.interactive_worker && pending.background_running == 0);
        drop(pending);
        queue.shutdown();
    }

    #[test]
    fn interactive_work_runs_beside_a_busy_background_pool_and_compiles_only_once() {
        let queue = Arc::new(CompileQueue::with_background_workers(1));
        let block = |priority| {
            let (unblock, blocked) = mpsc::channel::<()>();
            let (started, running) = mpsc::channel();
            queue
                .submit(priority, move || {
                    started.send(()).unwrap();
                    let _ = blocked.recv();
                })
                .unwrap();
            running.recv().unwrap();
            unblock
        };
        let background = block(Priority::Background);
        let interactive = block(Priority::Interactive);

        let (send, results) = mpsc::channel();
        let enqueue = |priority, name| {
            let send = send.clone();
            queue.submit(priority, move || send.send(name).unwrap()).unwrap()
        };
        enqueue(Priority::Background, "other set");
        let mut warm_preview = enqueue(Priority::Background, "already queued preview");
        warm_preview.promote_to(Priority::for_composite(true));
        enqueue(Priority::for_composite(true), "new preview");
        let mut selected = enqueue(Priority::Background, "selected set");
        enqueue(Priority::Interactive, "viewport");
        selected.promote_to(Priority::Interactive);
        selected.promote_to(Priority::Interactive);
        let mut brush = enqueue(Priority::Background, "brush");
        brush.promote_to(Priority::Interactive);
        brush.run_now();
        assert_eq!(results.try_recv().unwrap(), "brush");

        // The background pool stays busy while the interactive lane finishes its work
        drop(interactive);
        assert_eq!([results.recv().unwrap(), results.recv().unwrap()], ["viewport", "selected set"]);
        drop(send);
        drop(background);
        assert_eq!(results.into_iter().collect::<Vec<_>>(), ["already queued preview", "new preview", "other set"]);
    }

    #[test]
    fn an_interactive_burst_also_runs_on_a_pool_thread() {
        // Bounds only a failure: without a pool thread the second job waits for the first
        const FAILURE_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

        let queue = Arc::new(CompileQueue::with_background_workers(1));
        let (unblock, blocked) = mpsc::channel::<()>();
        let (started, running) = mpsc::channel();
        queue
            .submit(Priority::Interactive, move || {
                started.send(()).unwrap();
                let _ = blocked.recv();
            })
            .unwrap();
        running.recv().unwrap();

        let (send, ran) = mpsc::channel();
        queue.submit(Priority::Interactive, move || send.send(()).unwrap()).unwrap();
        let beside_busy_worker = ran.recv_timeout(FAILURE_WAIT).is_ok();
        drop(unblock);
        assert!(beside_busy_worker, "the second interactive job waited for the busy interactive worker");
    }

    #[test]
    fn a_job_waiting_for_idle_runs_once_after_the_queued_work() {
        let queue = Arc::new(CompileQueue::with_background_workers(1));
        let (unblock, blocked) = mpsc::channel::<()>();
        let (started, running) = mpsc::channel();
        queue
            .submit(Priority::Background, move || {
                started.send(()).unwrap();
                let _ = blocked.recv();
            })
            .unwrap();
        running.recv().unwrap();

        let (send, results) = mpsc::channel();
        let queued = Arc::new(AtomicBool::new(false));
        for name in ["first compile", "second compile"] {
            let compiled = send.clone();
            queue.submit(Priority::Background, move || compiled.send(name).unwrap()).unwrap();
            let save = send.clone();
            queue.submit_when_idle(&queued, move || save.send("save").unwrap()).unwrap();
        }
        drop(send);
        drop(unblock);

        assert_eq!(results.into_iter().collect::<Vec<_>>(), ["first compile", "second compile", "save"]);
    }
}
