//! Bounded, model-only work. SQLite and retrieval stay on the service thread.
use super::*;

pub(super) struct Completion {
    pub request: Value,
    pub epoch: u64,
    pub scope_epoch: u64,
    pub cancel: Arc<AtomicBool>,
    pub outcome: Outcome,
    pub error: Option<String>,
    pub elapsed_ms: f64,
}
pub(super) enum Outcome {
    Plan(Option<DecisionConfig>, Option<decision::Plan>),
    Reply(Value),
}
pub(super) type Finish = Box<dyn FnOnce() -> Value + Send>;

enum Task {
    Plan { query: String, context: Value, rewrite_target: bool },
    Finish(Finish),
}

struct Job {
    request: Value,
    epoch: u64,
    scope_epoch: u64,
    cancel: Arc<AtomicBool>,
    task: Task,
}
#[derive(Default)]
struct Queue {
    next: Option<Job>,
    stopped: bool,
}

pub(super) fn key(request: &Value) -> Value {
    let mut key = serde_json::Map::new();
    for field in [
        "query",
        "image",
        "kinds",
        "extensions",
        "document_scope",
        "filters",
        "mode",
        "decision_context",
        "rescue",
        "bundle_verify",
        "bundle_references",
        "bundle_model",
    ] {
        key.insert(field.into(), request[field].clone());
    }
    Value::Object(key)
}

pub(super) struct Executor {
    queue: Arc<(Mutex<Queue>, Condvar)>,
}
impl Executor {
    pub fn new(inbox: Shared) -> Self {
        let queue = Arc::new((Mutex::new(Queue::default()), Condvar::new()));
        let worker_queue = queue.clone();
        std::thread::spawn(move || loop {
            let job = {
                let (lock, cv) = &*worker_queue;
                let mut state = lock.lock().unwrap();
                while state.next.is_none() && !state.stopped {
                    state = cv.wait(state).unwrap();
                }
                if state.stopped {
                    break;
                }
                state.next.take().unwrap()
            };
            let started = Instant::now();
            let (outcome, error) = decision::with_cancellation(job.cancel.clone(), || match job.task {
                Task::Plan { query, context, rewrite_target } => {
                    let mut config = None;
                    let mut plan = None;
                    let result = (|| -> Result<()> {
                        if decision::request_cancelled() {
                            return Err(anyhow!("decision request cancelled"));
                        }
                        config = DecisionConfig::resolved_from_env()?;
                        if let Some(options) = config.as_ref() {
                            if decision::bundle::company(&query).is_none() {
                                plan = Some(search_plan(options, &query, &context, rewrite_target)?);
                            }
                        }
                        Ok(())
                    })();
                    (Outcome::Plan(config, plan), result.err().map(|err| err.to_string()))
                }
                Task::Finish(finish) => (Outcome::Reply(finish()), None),
            });
            let completion = Completion {
                request: job.request,
                epoch: job.epoch,
                scope_epoch: job.scope_epoch,
                cancel: job.cancel,
                outcome,
                error,
                elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
            };
            let (lock, cv) = &*inbox;
            let mut state = lock.lock().unwrap();
            state.pending_decisions = state.pending_decisions.saturating_sub(1);
            state.decisions.push_back(completion);
            cv.notify_all();
        });
        Self { queue }
    }

    pub fn submit(
        &self,
        inbox: &Shared,
        mut request: Value,
        query: String,
        context: Value,
        rewrite_target: bool,
    ) {
        let request_key = key(&request);
        let mut state = inbox.0.lock().unwrap();
        if state.search_key.as_ref() != Some(&request_key) {
            emit(json!({"id":request["id"],"skipped":true}));
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        if let Some(previous) = state.cancel.replace(cancel.clone()) {
            previous.store(true, Ordering::Release);
        }
        // Capture the same clock for planning, retrieval and its audit trace.
        request["decision_context"] = context.clone();
        let job = Job {
            request,
            task: Task::Plan { query, context, rewrite_target },
            epoch: state.epoch,
            scope_epoch: state.scope_epoch,
            cancel,
        };
        self.enqueue_job(inbox, &mut state, job);
    }

    pub fn finish(&self, inbox: &Shared, request: Value, epochs: (u64, u64),
        previous: Option<Arc<AtomicBool>>, finish: Finish,
    ) {
        let mut state = inbox.0.lock().unwrap();
        if (state.epoch, state.scope_epoch) != epochs
            || previous.is_some_and(|cancel| cancel.load(Ordering::Acquire))
        {
            emit(json!({"id":request["id"],"skipped":true}));
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        if let Some(previous) = state.cancel.replace(cancel.clone()) {
            previous.store(true, Ordering::Release);
        }
        self.enqueue_job(inbox, &mut state, Job {
            request, epoch: epochs.0, scope_epoch: epochs.1, cancel, task: Task::Finish(finish),
        });
    }

    fn enqueue_job(&self, inbox: &Shared, state: &mut Inbox, job: Job) {
        let (queue_lock, queue_cv) = &*self.queue;
        let mut queue = queue_lock.lock().unwrap();
        if let Some(replaced) = queue.next.replace(job) {
            replaced.cancel.store(true, Ordering::Release);
            state.pending_decisions = state.pending_decisions.saturating_sub(1);
            emit(json!({"id":replaced.request["id"],"skipped":true}));
        }
        state.pending_decisions += 1;
        queue_cv.notify_one();
        inbox.1.notify_all();
    }
}
impl Drop for Executor {
    fn drop(&mut self) {
        let (lock, cv) = &*self.queue;
        let mut queue = lock.lock().unwrap();
        queue.stopped = true;
        if let Some(job) = queue.next.take() {
            job.cancel.store(true, Ordering::Release);
        }
        cv.notify_all();
    }
}
