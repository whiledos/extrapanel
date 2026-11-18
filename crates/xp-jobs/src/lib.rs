//! Job engine.
//!
//! Every change the panel makes to the server is a *job*: an ordered list of
//! steps, each with an optional rollback. Jobs are persisted in SQLite (state,
//! step list, log lines) so history survives restarts, and every state change
//! and log line is broadcast so the UI can show live progress.
//!
//! Failure semantics: when a step fails, the steps that already succeeded are
//! rolled back in reverse order. The job ends as `RolledBack` if there was
//! something to undo and all of it was undone, otherwise as `Failed`.
//!
//! Restart semantics: queued jobs are re-created from their persisted
//! `kind` + `params` and run; a job that was *running* when the panel stopped
//! is marked `Interrupted` (its half-done work cannot be safely resumed).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use serde::Serialize;
use tokio::sync::{Semaphore, broadcast};
use xp_core::{Error, Result, new_id, now_ts};
use xp_store::{JobRow, NewJob, Store};

pub use xp_store::{JobState, StepState};

/// One unit of work inside a job.
#[async_trait]
pub trait Step: Send + Sync {
    fn name(&self) -> String;

    async fn run(&self, ctx: &StepContext) -> Result<()>;

    /// Undo [`run`](Step::run) after a *later* step failed. Only called for
    /// steps that succeeded. The default does nothing (read-only steps).
    async fn rollback(&self, _ctx: &StepContext) -> Result<()> {
        Ok(())
    }
}

/// A family of jobs (`site.create`, `system.selfcheck`, ...). The step list
/// is derived from `params` alone so a queued job can be rebuilt after a restart.
pub trait JobKind: Send + Sync {
    fn kind(&self) -> &'static str;
    fn plan(&self, params: &serde_json::Value) -> Result<Vec<Box<dyn Step>>>;
}

/// What a step can do while it runs: write to the job's live log.
pub struct StepContext {
    job_id: String,
    step: usize,
    store: Store,
    events: broadcast::Sender<JobEvent>,
}

impl StepContext {
    pub async fn info(&self, line: impl AsRef<str>) {
        self.log("info", line.as_ref()).await;
    }
    pub async fn warn(&self, line: impl AsRef<str>) {
        self.log("warn", line.as_ref()).await;
    }
    pub async fn error(&self, line: impl AsRef<str>) {
        self.log("error", line.as_ref()).await;
    }

    async fn log(&self, level: &str, line: &str) {
        emit_log(&self.store, &self.events, &self.job_id, Some(self.step), level, line).await;
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum JobEvent {
    Job { job_id: String, state: JobState, error: Option<String> },
    Step { job_id: String, idx: usize, name: String, state: StepState, error: Option<String> },
    Log { job_id: String, step: Option<usize>, level: String, line: String, ts: i64 },
}

#[derive(Debug, Clone)]
pub struct SubmitJob {
    pub kind: String,
    pub title: String,
    pub params: serde_json::Value,
    /// Jobs with the same resource key run one at a time (e.g. `site:<id>`).
    pub resource: Option<String>,
    pub created_by: Option<String>,
}

const MAX_CONCURRENT_JOBS: usize = 4;

#[derive(Clone)]
pub struct Engine {
    inner: Arc<Inner>,
}

struct Inner {
    store: Store,
    kinds: RwLock<HashMap<String, Arc<dyn JobKind>>>,
    events: broadcast::Sender<JobEvent>,
    resource_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    permits: Arc<Semaphore>,
}

impl Engine {
    pub fn new(store: Store) -> Self {
        let (events, _) = broadcast::channel(1024);
        Self {
            inner: Arc::new(Inner {
                store,
                kinds: RwLock::new(HashMap::new()),
                events,
                resource_locks: Mutex::new(HashMap::new()),
                permits: Arc::new(Semaphore::new(MAX_CONCURRENT_JOBS)),
            }),
        }
    }

    pub fn register(&self, kind: Arc<dyn JobKind>) {
        self.inner.kinds.write().unwrap_or_else(|e| e.into_inner()).insert(kind.kind().to_string(), kind);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<JobEvent> {
        self.inner.events.subscribe()
    }

    /// Call once after registering all kinds: marks jobs that were running
    /// when the panel stopped as interrupted and restarts queued ones.
    pub async fn recover(&self) -> Result<()> {
        let interrupted = self.inner.store.interrupt_running_jobs().await?;
        if interrupted > 0 {
            tracing::warn!(interrupted, "jobs were interrupted by a restart");
        }
        for job in self.inner.store.queued_jobs().await? {
            self.spawn(job.id);
        }
        Ok(())
    }

    /// Persists and starts a job; returns its id immediately.
    pub async fn submit(&self, req: SubmitJob) -> Result<String> {
        let kind = self.kind(&req.kind)?;
        let step_names: Vec<String> = kind.plan(&req.params)?.iter().map(|s| s.name()).collect();
        if step_names.is_empty() {
            return Err(Error::Internal(format!("job kind '{}' produced no steps", req.kind)));
        }
        let id = new_id();
        self.inner
            .store
            .insert_job(
                &NewJob {
                    id: id.clone(),
                    kind: req.kind,
                    title: req.title,
                    params: req.params,
                    resource: req.resource,
                    created_by: req.created_by,
                },
                &step_names,
            )
            .await?;
        self.emit(JobEvent::Job { job_id: id.clone(), state: JobState::Queued, error: None });
        self.spawn(id.clone());
        Ok(id)
    }

    /// Waits until the job reaches a terminal state.
    pub async fn wait(&self, job_id: &str, timeout: Duration) -> Result<JobRow> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let job = self.inner.store.job(job_id).await?.ok_or_else(|| Error::not_found("job"))?;
            if job.state.is_terminal() {
                return Ok(job);
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(Error::Unavailable("timed out waiting for the job".into()));
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn kind(&self, name: &str) -> Result<Arc<dyn JobKind>> {
        self.inner
            .kinds
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(name)
            .cloned()
            .ok_or_else(|| Error::invalid(format!("unknown job kind '{name}'")))
    }

    fn emit(&self, event: JobEvent) {
        let _ = self.inner.events.send(event); // no subscribers is fine
    }

    fn spawn(&self, job_id: String) {
        let engine = self.clone();
        tokio::spawn(async move {
            // Run in a child task so a panicking step is caught and reported
            // instead of leaving the job "running" forever.
            let worker = engine.clone();
            let id = job_id.clone();
            if let Err(e) = tokio::spawn(async move { worker.run_job(&id).await }).await {
                let msg = if e.is_panic() { "a step panicked".to_string() } else { "job task was cancelled".to_string() };
                engine.finish(&job_id, JobState::Failed, Some(&msg)).await;
            }
        });
    }

    async fn run_job(&self, job_id: &str) {
        let store = &self.inner.store;
        let job = match store.job(job_id).await {
            Ok(Some(j)) if j.state == JobState::Queued => j,
            _ => return,
        };

        // Serialise jobs on the same resource, then take a global slot.
        let lock = job
            .resource
            .as_ref()
            .map(|r| self.inner.resource_locks.lock().unwrap_or_else(|e| e.into_inner()).entry(r.clone()).or_default().clone());
        let _resource_guard = match &lock {
            Some(l) => Some(l.lock().await),
            None => None,
        };
        let Ok(_permit) = self.inner.permits.clone().acquire_owned().await else { return };

        let steps = match self.build_steps(&job) {
            Ok(s) => s,
            Err(e) => return self.finish(job_id, JobState::Failed, Some(&e.to_string())).await,
        };

        if store.set_job_state(job_id, JobState::Running, None).await.is_err() {
            return;
        }
        self.emit(JobEvent::Job { job_id: job_id.into(), state: JobState::Running, error: None });

        let mut done: Vec<usize> = Vec::new();
        let mut failure: Option<String> = None;

        for (idx, step) in steps.iter().enumerate() {
            let ctx = self.context(job_id, idx);
            self.set_step(job_id, idx, &step.name(), StepState::Running, None).await;
            match step.run(&ctx).await {
                Ok(()) => {
                    self.set_step(job_id, idx, &step.name(), StepState::Succeeded, None).await;
                    done.push(idx);
                }
                Err(e) => {
                    let msg = e.to_string();
                    ctx.error(&msg).await;
                    self.set_step(job_id, idx, &step.name(), StepState::Failed, Some(&msg)).await;
                    failure = Some(msg);
                    for (later, skipped) in steps.iter().enumerate().skip(idx + 1) {
                        self.set_step(job_id, later, &skipped.name(), StepState::Skipped, None).await;
                    }
                    break;
                }
            }
        }

        let Some(error) = failure else {
            return self.finish(job_id, JobState::Succeeded, None).await;
        };

        // Roll back what already succeeded, newest first.
        let mut all_undone = !done.is_empty();
        for &idx in done.iter().rev() {
            let ctx = self.context(job_id, idx);
            ctx.warn(format!("rolling back: {}", steps[idx].name())).await;
            match steps[idx].rollback(&ctx).await {
                Ok(()) => self.set_step(job_id, idx, &steps[idx].name(), StepState::RolledBack, None).await,
                Err(e) => {
                    all_undone = false;
                    ctx.error(format!("rollback failed: {e}")).await;
                }
            }
        }
        let state = if all_undone { JobState::RolledBack } else { JobState::Failed };
        self.finish(job_id, state, Some(&error)).await;
    }

    fn build_steps(&self, job: &JobRow) -> Result<Vec<Box<dyn Step>>> {
        let params = serde_json::from_str(&job.params)?;
        self.kind(&job.kind)?.plan(&params)
    }

    fn context(&self, job_id: &str, step: usize) -> StepContext {
        StepContext { job_id: job_id.into(), step, store: self.inner.store.clone(), events: self.inner.events.clone() }
    }

    async fn set_step(&self, job_id: &str, idx: usize, name: &str, state: StepState, error: Option<&str>) {
        if let Err(e) = self.inner.store.set_step_state(job_id, idx as i64, state, error).await {
            tracing::error!(job_id, idx, error = %e, "cannot persist step state");
        }
        self.emit(JobEvent::Step { job_id: job_id.into(), idx, name: name.into(), state, error: error.map(Into::into) });
    }

    async fn finish(&self, job_id: &str, state: JobState, error: Option<&str>) {
        if let Err(e) = self.inner.store.set_job_state(job_id, state, error).await {
            tracing::error!(job_id, error = %e, "cannot persist job state");
        }
        self.emit(JobEvent::Job { job_id: job_id.into(), state, error: error.map(Into::into) });
    }
}

async fn emit_log(store: &Store, events: &broadcast::Sender<JobEvent>, job_id: &str, step: Option<usize>, level: &str, line: &str) {
    // keep individual lines bounded so one noisy command cannot bloat the database
    let line: String = line.chars().take(4000).collect();
    if let Err(e) = store.append_job_log(job_id, step.map(|s| s as i64), level, &line).await {
        tracing::warn!(job_id, error = %e, "cannot persist job log line");
    }
    let _ = events.send(JobEvent::Log { job_id: job_id.into(), step, level: level.into(), line, ts: now_ts() });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    type Trace = Arc<Mutex<Vec<String>>>;

    struct Probe {
        name: &'static str,
        trace: Trace,
        fail_run: bool,
        fail_rollback: bool,
        panic_run: bool,
    }

    #[async_trait]
    impl Step for Probe {
        fn name(&self) -> String {
            self.name.to_string()
        }
        async fn run(&self, ctx: &StepContext) -> Result<()> {
            ctx.info(format!("running {}", self.name)).await;
            self.trace.lock().unwrap().push(format!("run:{}", self.name));
            if self.panic_run {
                panic!("boom");
            }
            if self.fail_run { Err(Error::Internal(format!("{} failed", self.name))) } else { Ok(()) }
        }
        async fn rollback(&self, _ctx: &StepContext) -> Result<()> {
            self.trace.lock().unwrap().push(format!("undo:{}", self.name));
            if self.fail_rollback { Err(Error::Internal("cannot undo".into())) } else { Ok(()) }
        }
    }

    /// params: {"steps": ["a", "b!", "c"]} — a trailing `!` fails the step,
    /// `~` fails its rollback, `#` panics.
    struct TestKind(Trace);

    impl JobKind for TestKind {
        fn kind(&self) -> &'static str {
            "test"
        }
        fn plan(&self, params: &serde_json::Value) -> Result<Vec<Box<dyn Step>>> {
            let names = params["steps"].as_array().ok_or_else(|| Error::invalid("steps"))?;
            Ok(names
                .iter()
                .map(|n| {
                    let raw = n.as_str().unwrap_or("?");
                    let name: &'static str = Box::leak(raw.trim_end_matches(['!', '~', '#']).to_string().into_boxed_str());
                    Box::new(Probe {
                        name,
                        trace: self.0.clone(),
                        fail_run: raw.ends_with('!'),
                        fail_rollback: raw.ends_with('~'),
                        panic_run: raw.ends_with('#'),
                    }) as Box<dyn Step>
                })
                .collect())
        }
    }

    async fn engine() -> (Engine, Trace) {
        let store = Store::open_in_memory().await.unwrap();
        let engine = Engine::new(store);
        let trace: Trace = Arc::default();
        engine.register(Arc::new(TestKind(trace.clone())));
        (engine, trace)
    }

    fn submit(steps: &[&str]) -> SubmitJob {
        SubmitJob {
            kind: "test".into(),
            title: "t".into(),
            params: serde_json::json!({ "steps": steps }),
            resource: None,
            created_by: None,
        }
    }

    async fn run(engine: &Engine, steps: &[&str]) -> JobRow {
        let id = engine.submit(submit(steps)).await.unwrap();
        engine.wait(&id, Duration::from_secs(5)).await.unwrap()
    }

    #[tokio::test]
    async fn success_runs_steps_in_order_and_logs() {
        let (engine, trace) = engine().await;
        let mut events = engine.subscribe();
        let job = run(&engine, &["a", "b", "c"]).await;
        assert_eq!(job.state, JobState::Succeeded);
        assert_eq!(*trace.lock().unwrap(), ["run:a", "run:b", "run:c"]);

        let steps = engine.inner.store.job_steps(&job.id).await.unwrap();
        assert!(steps.iter().all(|s| s.state == StepState::Succeeded));
        assert_eq!(engine.inner.store.job_logs(&job.id, 0, 100).await.unwrap().len(), 3);

        let mut saw_log = false;
        while let Ok(ev) = events.try_recv() {
            saw_log |= matches!(ev, JobEvent::Log { .. });
        }
        assert!(saw_log, "log lines are broadcast live");
    }

    #[tokio::test]
    async fn failure_rolls_back_completed_steps_newest_first() {
        let (engine, trace) = engine().await;
        let job = run(&engine, &["a", "b", "c!", "d"]).await;
        assert_eq!(job.state, JobState::RolledBack);
        assert_eq!(job.error.as_deref(), Some("internal error: c failed"));
        assert_eq!(*trace.lock().unwrap(), ["run:a", "run:b", "run:c", "undo:b", "undo:a"], "d never runs, c is not undone");

        let states: Vec<_> = engine.inner.store.job_steps(&job.id).await.unwrap().iter().map(|s| s.state).collect();
        assert_eq!(states, [StepState::RolledBack, StepState::RolledBack, StepState::Failed, StepState::Skipped]);
    }

    #[tokio::test]
    async fn first_step_failure_is_failed_not_rolled_back() {
        let (engine, _) = engine().await;
        assert_eq!(run(&engine, &["a!", "b"]).await.state, JobState::Failed);
    }

    #[tokio::test]
    async fn failed_rollback_leaves_the_job_failed() {
        let (engine, trace) = engine().await;
        let job = run(&engine, &["a", "b~", "c!"]).await;
        assert_eq!(job.state, JobState::Failed, "rollback of b failed, so the system may be inconsistent");
        assert_eq!(*trace.lock().unwrap(), ["run:a", "run:b", "run:c", "undo:b", "undo:a"], "remaining rollbacks still run");
    }

    #[tokio::test]
    async fn a_panicking_step_fails_the_job_instead_of_hanging() {
        let (engine, _) = engine().await;
        let job = run(&engine, &["a", "b#"]).await;
        assert_eq!(job.state, JobState::Failed);
        assert!(job.error.unwrap().contains("panicked"));
    }

    #[tokio::test]
    async fn unknown_kind_and_empty_plan_are_rejected_at_submit() {
        let (engine, _) = engine().await;
        let mut bad = submit(&["a"]);
        bad.kind = "nope".into();
        assert!(matches!(engine.submit(bad).await, Err(Error::Invalid(_))));
        assert!(engine.submit(submit(&[])).await.is_err());
    }

    #[tokio::test]
    async fn same_resource_jobs_never_overlap() {
        struct Slow {
            active: Arc<AtomicUsize>,
            max_seen: Arc<AtomicUsize>,
        }
        #[async_trait]
        impl Step for Slow {
            fn name(&self) -> String {
                "slow".into()
            }
            async fn run(&self, _: &StepContext) -> Result<()> {
                let now = self.active.fetch_add(1, Ordering::SeqCst) + 1;
                self.max_seen.fetch_max(now, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(40)).await;
                self.active.fetch_sub(1, Ordering::SeqCst);
                Ok(())
            }
        }
        struct SlowKind(Arc<AtomicUsize>, Arc<AtomicUsize>);
        impl JobKind for SlowKind {
            fn kind(&self) -> &'static str {
                "slow"
            }
            fn plan(&self, _: &serde_json::Value) -> Result<Vec<Box<dyn Step>>> {
                Ok(vec![Box::new(Slow { active: self.0.clone(), max_seen: self.1.clone() })])
            }
        }

        let engine = Engine::new(Store::open_in_memory().await.unwrap());
        let (active, max_seen) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        engine.register(Arc::new(SlowKind(active, max_seen.clone())));

        let mut ids = Vec::new();
        for _ in 0..3 {
            ids.push(
                engine
                    .submit(SubmitJob {
                        kind: "slow".into(),
                        title: "s".into(),
                        params: serde_json::json!({}),
                        resource: Some("site:1".into()),
                        created_by: None,
                    })
                    .await
                    .unwrap(),
            );
        }
        for id in ids {
            assert_eq!(engine.wait(&id, Duration::from_secs(5)).await.unwrap().state, JobState::Succeeded);
        }
        assert_eq!(max_seen.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn recover_requeues_waiting_jobs_and_interrupts_running_ones() {
        let store = Store::open_in_memory().await.unwrap();
        // simulate a previous process: one running job and one queued job
        let mk = |id: &str| NewJob {
            id: id.into(),
            kind: "test".into(),
            title: "t".into(),
            params: serde_json::json!({"steps": ["a"]}),
            resource: None,
            created_by: None,
        };
        store.insert_job(&mk("was-running"), &["a".into()]).await.unwrap();
        store.insert_job(&mk("was-queued"), &["a".into()]).await.unwrap();
        store.set_job_state("was-running", JobState::Running, None).await.unwrap();

        let engine = Engine::new(store);
        let trace: Trace = Arc::default();
        engine.register(Arc::new(TestKind(trace.clone())));
        engine.recover().await.unwrap();

        assert_eq!(engine.wait("was-queued", Duration::from_secs(5)).await.unwrap().state, JobState::Succeeded);
        assert_eq!(engine.wait("was-running", Duration::from_secs(5)).await.unwrap().state, JobState::Interrupted);
        assert_eq!(trace.lock().unwrap().len(), 1, "only the queued job ran");
    }
}
