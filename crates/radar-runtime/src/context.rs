//! Process-wide state shared by every agent execution.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use chrono::{DateTime, Utc};
use dashmap::mapref::entry::Entry;
use dashmap::DashMap;
use parking_lot::Mutex;
use radar_core::clock;
use radar_core::config::{Config, Limits};
use radar_db::models::{RunRow, SourceRow, TaskRow};
use radar_db::repo::runs::{self, pool, Lease};
use radar_db::Db;
use radar_llm::Message;
use radar_tools::tools::{ToolContext, ToolRegistry, ToolServices};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

use crate::budget::BudgetPools;
use crate::bus::EventBus;
use crate::gateway::SharedGateway;

/// Wall-clock limit of one task by kind (design doc 02 §10).
pub fn max_seconds_for(kind: &str, l: &Limits) -> u64 {
    use runs::task_kind as k;
    match kind {
        k::SOURCE_BASE => l.max_source_task_seconds,
        k::RECOVERY => l.max_recovery_seconds,
        k::EXPLORE => l.max_explore_task_seconds,
        k::VERIFY => l.max_verification_seconds,
        k::RECHECK => l.max_recheck_task_seconds,
        k::REVIEW => l.max_review_seconds,
        _ => l.max_validate_task_seconds,
    }
    .max(5)
}

/// Everything one task execution needs. Built by the runner after the lease
/// is held; every write goes through `lease` and is refused when stale.
pub struct Job {
    pub run: RunRow,
    pub task: TaskRow,
    pub lease: Lease,
    pub source: Option<SourceRow>,
    pub pools: Arc<BudgetPools>,
    pub started: Instant,
    pub cancel: CancellationToken,
    /// Earliest of the task deadline, the collect deadline and the kind's limit.
    pub deadline: DateTime<Utc>,
}

impl Job {
    pub fn tool_ctx(&self, seq: i64) -> ToolContext<'_> {
        ToolContext {
            run_id: &self.run.id,
            task_id: &self.task.id,
            generation: self.lease.generation,
            source_id: self.source.as_ref().map(|s| s.id.as_str()),
            seq,
            cancel: &self.cancel,
        }
    }

    pub fn is_past_deadline(&self) -> bool {
        clock::now() >= self.deadline
    }

    pub fn pool_name(&self) -> &'static str {
        match self.task.pool.as_str() {
            pool::EXPLORE => pool::EXPLORE,
            pool::RESERVE => pool::RESERVE,
            _ => pool::BASE,
        }
    }
}

/// One task currently executed by this process.
pub struct LiveTask {
    pub run_id: String,
    pub generation: i64,
    pub cancel: CancellationToken,
    pub started: Instant,
}

pub struct Runtime {
    pub cfg: Arc<Config>,
    pub db: Db,
    pub llm: SharedGateway,
    pub registry: Arc<ToolRegistry>,
    pub services: Arc<ToolServices>,
    pub bus: EventBus,
    /// Worker identity written into every lease.
    pub owner: String,
    pools: DashMap<String, Arc<BudgetPools>>,
    live: DashMap<String, LiveTask>,
    run_cancel: DashMap<String, CancellationToken>,
    /// Conversations of tasks that released their worker while waiting.
    pub conversations: DashMap<String, (i64, Vec<Message>)>,
    workers: Arc<Semaphore>,
    worker_counts: Mutex<HashMap<String, (usize, usize)>>,
}

impl Runtime {
    pub fn new(cfg: Arc<Config>, db: Db, llm: SharedGateway) -> Arc<Self> {
        let services = Arc::new(ToolServices::new(&cfg, db.clone()));
        let workers = Arc::new(Semaphore::new(cfg.limits.max_agent_workers.max(1) as usize));
        let owner = format!("{}-{}", hostname(), radar_core::ids::short_id(&radar_core::ids::new_id("w"))[..8].to_string());
        Arc::new(Self {
            cfg,
            db,
            llm,
            registry: Arc::new(ToolRegistry::new()),
            services,
            bus: EventBus::default(),
            owner,
            pools: DashMap::new(),
            live: DashMap::new(),
            run_cancel: DashMap::new(),
            conversations: DashMap::new(),
            workers,
            worker_counts: Mutex::new(HashMap::new()),
        })
    }

    pub fn now_sql(&self) -> String {
        clock::fmt_sql(&clock::now())
    }

    pub async fn shutdown(&self) {
        self.services.shutdown().await;
    }

    // -- budget pools ------------------------------------------------------

    /// The run's pools, rebuilt from the persisted snapshot the first time
    /// this process touches the run.
    pub fn pools_for(&self, run: &RunRow) -> Arc<BudgetPools> {
        if let Some(p) = self.pools.get(&run.id) {
            return Arc::clone(p.value());
        }
        let read = |k: &str, f: &str| run.budget.get(k).and_then(|v| v.get(f)).and_then(serde_json::Value::as_i64).unwrap_or(0);
        let fresh = Arc::new(BudgetPools::from_values(read("base", "total"), read("explore", "total"), read("reserve", "total")));
        fresh.restore_used(read("base", "used"), read("explore", "used"), read("reserve", "used"));
        match self.pools.entry(run.id.clone()) {
            Entry::Occupied(e) => Arc::clone(e.get()),
            Entry::Vacant(e) => {
                e.insert(Arc::clone(&fresh));
                fresh
            }
        }
    }

    pub fn set_pools(&self, run_id: &str, pools: Arc<BudgetPools>) {
        self.pools.insert(run_id.to_string(), pools);
    }

    pub async fn persist_budget(&self, run_id: &str, pools: &BudgetPools) -> Result<(), anyhow::Error> {
        runs::run_set_budget(&self.db, run_id, &pools.snapshot()).await?;
        Ok(())
    }

    // -- live tasks --------------------------------------------------------

    /// Register or replace the cancellation token of a run; tasks derive
    /// their tokens from it, so cancelling a run reaches every HTTP request,
    /// model request and browser action at once.
    pub fn run_token(&self, run_id: &str) -> CancellationToken {
        self.run_cancel.entry(run_id.to_string()).or_insert_with(CancellationToken::new).clone()
    }

    pub fn cancel_run(&self, run_id: &str) {
        if let Some(t) = self.run_cancel.get(run_id) {
            t.cancel();
        }
    }

    pub fn forget_run(&self, run_id: &str) {
        self.run_cancel.remove(run_id);
        self.pools.remove(run_id);
        self.worker_counts.lock().remove(run_id);
    }

    pub fn register_task(&self, task_id: &str, run_id: &str, generation: i64) -> CancellationToken {
        let cancel = self.run_token(run_id).child_token();
        self.live.insert(task_id.to_string(), LiveTask { run_id: run_id.to_string(), generation, cancel: cancel.clone(), started: Instant::now() });
        cancel
    }

    pub fn deregister_task(&self, task_id: &str) {
        self.live.remove(task_id);
    }

    /// Whether this process currently executes `task_id` with `generation`.
    pub fn is_live(&self, task_id: &str, generation: i64) -> bool {
        self.live.get(task_id).is_some_and(|t| t.generation == generation)
    }

    pub fn live_in_run(&self, run_id: &str) -> usize {
        self.live.iter().filter(|t| t.value().run_id == run_id).count()
    }

    // -- workers -----------------------------------------------------------

    pub async fn acquire_worker(&self) -> tokio::sync::OwnedSemaphorePermit {
        self.workers.clone().acquire_owned().await.expect("worker semaphore closed")
    }

    pub fn workers_try_acquire(&self) -> Result<tokio::sync::OwnedSemaphorePermit, tokio::sync::TryAcquireError> {
        self.workers.clone().try_acquire_owned()
    }

    /// Tracks concurrent workers per run for the report's "worker peak".
    pub fn worker_started(&self, run_id: &str) {
        let mut m = self.worker_counts.lock();
        let e = m.entry(run_id.to_string()).or_insert((0, 0));
        e.0 += 1;
        e.1 = e.1.max(e.0);
    }

    pub fn worker_finished(&self, run_id: &str) {
        if let Some(e) = self.worker_counts.lock().get_mut(run_id) {
            e.0 = e.0.saturating_sub(1);
        }
    }

    pub fn worker_peak(&self, run_id: &str) -> usize {
        self.worker_counts.lock().get(run_id).map(|e| e.1).unwrap_or(0)
    }

    /// Process-wide gauge for the health endpoint.
    pub fn live_tasks(&self) -> usize {
        self.live.len()
    }

    pub fn limits(&self) -> &Limits {
        &self.cfg.limits
    }

    pub fn worker_capacity(&self) -> usize {
        self.cfg.limits.max_agent_workers.max(1) as usize
    }

    /// Workers currently holding a slot.
    pub fn active_workers(&self) -> usize {
        self.worker_capacity() - self.workers.available_permits()
    }
}

fn hostname() -> String {
    std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_else(|_| "host".into())
}
