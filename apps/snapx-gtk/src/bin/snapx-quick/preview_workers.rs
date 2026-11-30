//! Bounded background execution for preview work.
//!
//! Preview jobs used to spawn one OS thread per selection. Rapid navigation across PDFs, video frames and
//! clipboard images could therefore accumulate threads and helper processes even though the view only accepts the
//! latest generation. This pool keeps a fixed number of workers and retains at most one pending job per category.
//! Replacing a category's pending job is safe: the view already rejects messages whose generation is no longer
//! current. A running job checks its generation's `preview_cancel::Cancel` token, so helper processes are killed
//! and reaped instead of finishing work nobody will show.

use std::collections::{HashMap, VecDeque};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use std::thread;

type Key = &'static str;
type Job = Box<dyn FnOnce() + Send + 'static>;

struct State {
    order: VecDeque<Key>,
    jobs: HashMap<Key, Job>,
    closed: bool,
}

struct Inner {
    state: Mutex<State>,
    ready: Condvar,
}

/// A fixed-size worker pool with latest-wins pending jobs keyed by category.
pub(super) struct Pool {
    inner: Arc<Inner>,
}

impl Pool {
    pub(super) fn new(workers: usize) -> Self {
        let workers = workers.max(1);
        let inner = Arc::new(Inner {
            state: Mutex::new(State {
                order: VecDeque::new(),
                jobs: HashMap::new(),
                closed: false,
            }),
            ready: Condvar::new(),
        });
        for index in 0..workers {
            let inner = inner.clone();
            thread::Builder::new()
                .name(format!("snapx-preview-{index}"))
                .spawn(move || run(inner))
                .expect("preview worker thread");
        }
        Self { inner }
    }

    /// Queue `job`, replacing an older pending job with the same key. The newest job for a category wins while
    /// older work is still waiting; a job already running is allowed to finish and its result is filtered by the
    /// caller's generation check.
    pub(super) fn submit(&self, key: Key, job: impl FnOnce() + Send + 'static) {
        let mut state = self.inner.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.closed {
            return;
        }
        let replaced = state.jobs.insert(key, Box::new(job));
        if replaced.is_none() {
            state.order.push_back(key);
        }
        drop(replaced);
        self.inner.ready.notify_one();
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        let mut state = self.inner.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        state.closed = true;
        state.order.clear();
        state.jobs.clear();
        self.inner.ready.notify_all();
    }
}

fn run(inner: Arc<Inner>) {
    loop {
        let job = {
            let mut state = inner.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            while state.order.is_empty() && !state.closed {
                state = inner.ready.wait(state).unwrap_or_else(|poisoned| poisoned.into_inner());
            }
            if state.closed {
                return;
            }
            let Some(key) = state.order.pop_front() else { return };
            let Some(job) = state.jobs.remove(&key) else { continue };
            job
        };
        // A panic in one preview must not take the pool down with it. The view will time out or keep the last
        // complete preview, and later selections still get a worker.
        let _ = catch_unwind(AssertUnwindSafe(job));
        inner.ready.notify_all();
    }
}

/// The process-wide preview pool. Two workers cover an image/PDF render and a highlight/OCR task without letting
/// rapid navigation create an unbounded thread population.
pub(super) fn submit(key: &'static str, job: impl FnOnce() + Send + 'static) {
    static POOL: LazyLock<Pool> = LazyLock::new(|| Pool::new(2));
    POOL.submit(key, job);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    fn wait_until(mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !condition() {
            assert!(Instant::now() < deadline, "condition did not become true");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn concurrency_is_bounded_and_every_job_completes() {
        let pool = Pool::new(2);
        let running = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let (done, finished) = mpsc::channel();
        for (index, key) in ["job-0", "job-1", "job-2", "job-3"].into_iter().enumerate() {
            let running = running.clone();
            let peak = peak.clone();
            let done = done.clone();
            pool.submit(key, move || {
                let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                thread::sleep(Duration::from_millis(30));
                running.fetch_sub(1, Ordering::SeqCst);
                done.send(index).unwrap();
            });
        }
        for _ in 0..4 {
            finished.recv_timeout(Duration::from_secs(3)).expect("job completed");
        }
        assert!(peak.load(Ordering::SeqCst) <= 2, "more than two jobs ran at once");
    }

    #[test]
    fn a_newer_pending_job_replaces_the_older_one_for_the_same_key() {
        let pool = Pool::new(1);
        let (started, ready) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        pool.submit("blocker", move || {
            started.send(()).unwrap();
            let _ = blocked.recv();
        });
        ready.recv_timeout(Duration::from_secs(3)).expect("blocker started");

        let (old_sent, old) = mpsc::channel();
        let (new_sent, new) = mpsc::channel();
        pool.submit("image", move || old_sent.send(()).unwrap());
        pool.submit("image", move || new_sent.send(()).unwrap());
        release.send(()).unwrap();

        new.recv_timeout(Duration::from_secs(3)).expect("newest job ran");
        assert!(old.recv_timeout(Duration::from_millis(150)).is_err(), "replaced job must not run");
    }

    #[test]
    fn distinct_keys_both_run() {
        let pool = Pool::new(1);
        let (done, finished) = mpsc::channel();
        for key in ["image", "highlight"] {
            let done = done.clone();
            pool.submit(key, move || done.send(key).unwrap());
        }
        let mut keys = vec![finished.recv_timeout(Duration::from_secs(3)).unwrap()];
        keys.push(finished.recv_timeout(Duration::from_secs(3)).unwrap());
        keys.sort();
        assert_eq!(keys, ["highlight", "image"]);
    }

    #[test]
    fn a_panicking_job_does_not_stop_later_work() {
        let pool = Pool::new(1);
        let (done, finished) = mpsc::channel();
        pool.submit("panic", move || panic!("preview panic"));
        pool.submit("after", move || done.send(()).unwrap());
        finished.recv_timeout(Duration::from_secs(3)).expect("later job ran");
    }

    #[test]
    fn dropping_the_pool_stops_workers_without_waiting_for_new_jobs() {
        let pool = Pool::new(2);
        let ran = Arc::new(AtomicUsize::new(0));
        let ran_clone = ran.clone();
        pool.submit("one", move || {
            ran_clone.fetch_add(1, Ordering::SeqCst);
        });
        wait_until(|| ran.load(Ordering::SeqCst) == 1);
        drop(pool);
    }

    struct DropCounter(Arc<AtomicUsize>);
    impl Drop for DropCounter {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn a_replaced_job_releases_its_captures() {
        let pool = Pool::new(1);
        let (started, ready) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        pool.submit("blocker", move || {
            started.send(()).unwrap();
            let _ = blocked.recv();
        });
        ready.recv_timeout(Duration::from_secs(3)).expect("blocker started");

        let dropped = Arc::new(AtomicUsize::new(0));
        let guard = DropCounter(dropped.clone());
        pool.submit("image", move || {
            drop(guard);
        });
        pool.submit("image", move || {});
        assert_eq!(dropped.load(Ordering::SeqCst), 1, "replaced closure must be dropped");
        release.send(()).unwrap();
    }

    #[test]
    fn replacing_one_key_keeps_another_pending_job() {
        let pool = Pool::new(1);
        let (started, ready) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        pool.submit("blocker", move || {
            started.send(()).unwrap();
            let _ = blocked.recv();
        });
        ready.recv_timeout(Duration::from_secs(3)).expect("blocker started");

        let (image_sent, image) = mpsc::channel();
        let (highlight_sent, highlight) = mpsc::channel();
        pool.submit("image", {
            let image_sent = image_sent.clone();
            move || image_sent.send(()).unwrap()
        });
        pool.submit("highlight", move || highlight_sent.send(()).unwrap());
        pool.submit("image", move || image_sent.send(()).unwrap());
        release.send(()).unwrap();

        image.recv_timeout(Duration::from_secs(3)).expect("newest image ran");
        highlight.recv_timeout(Duration::from_secs(3)).expect("highlight ran");
    }

    #[test]
    fn dropping_the_pool_drops_pending_jobs_without_running_them() {
        let pool = Pool::new(1);
        let (started, ready) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        pool.submit("blocker", move || {
            started.send(()).unwrap();
            let _ = blocked.recv();
        });
        ready.recv_timeout(Duration::from_secs(3)).expect("blocker started");

        let dropped = Arc::new(AtomicUsize::new(0));
        let guard = DropCounter(dropped.clone());
        let (ran, ran_rx) = mpsc::channel();
        pool.submit("pending", move || {
            drop(guard);
            ran.send(()).unwrap();
        });
        drop(pool);
        assert_eq!(dropped.load(Ordering::SeqCst), 1, "pending job must be dropped");
        assert!(ran_rx.recv_timeout(Duration::from_millis(150)).is_err(), "pending job must not run");
        release.send(()).unwrap();
    }

    #[test]
    fn a_running_job_finishes_before_the_newer_job_runs() {
        let pool = Pool::new(1);
        let (started, ready) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        let (old_sent, old_finished) = mpsc::channel();
        let (new_sent, new_finished) = mpsc::channel();
        pool.submit("image", move || {
            started.send(()).unwrap();
            let _ = blocked.recv();
            old_sent.send(()).unwrap();
        });
        ready.recv_timeout(Duration::from_secs(3)).expect("running job started");
        pool.submit("image", move || new_sent.send(()).unwrap());
        assert!(
            new_finished.recv_timeout(Duration::from_millis(100)).is_err(),
            "the newer job must wait for the running job"
        );
        release.send(()).unwrap();
        old_finished.recv_timeout(Duration::from_secs(3)).expect("running job finished");
        new_finished.recv_timeout(Duration::from_secs(3)).expect("newer job ran");
    }

    #[test]
    fn dropping_the_pool_does_not_wait_for_a_running_job() {
        let pool = Pool::new(1);
        let (started, ready) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        pool.submit("blocker", move || {
            started.send(()).unwrap();
            let _ = blocked.recv();
        });
        ready.recv_timeout(Duration::from_secs(3)).expect("blocker started");
        let start = Instant::now();
        drop(pool);
        assert!(
            start.elapsed() < Duration::from_millis(250),
            "dropping the pool waited for a running job"
        );
        release.send(()).unwrap();
    }
}
