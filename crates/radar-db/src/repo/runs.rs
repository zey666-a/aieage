//! Runs and the task queue: creation, the frozen set of base tasks, leases
//! with execution generations, heartbeats, counters, terminal states, and the
//! per-call observation rows (`tool_calls`, `interventions`,
//! `recovery_attempts`).
//!
//! Two invariants are enforced here rather than trusted to callers:
//!
//! * at most one run is active (unique index `runs_one_active`);
//! * every write made on behalf of a running task carries the lease
//!   generation it observed. A write from a stale generation — the lease was
//!   lost and the task re-claimed elsewhere — is rejected, so a zombie worker
//!   can never overwrite a newer execution's results.

use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use sqlx::sqlite::SqliteConnection;

use crate::models::{InterventionRow, RecoveryAttemptRow, RunRow, SourceRow, TaskRow, ToolCallRow};
use crate::{j, now_sql, Db, Tx};

pub mod run_status {
    pub const ACTIVE: &str = "active";
    pub const COMPLETED: &str = "completed";
    pub const FAILED: &str = "failed";
    pub const CANCELLED: &str = "cancelled";
}

pub mod run_type {
    pub const DAILY: &str = "daily";
    pub const MANUAL: &str = "manual";
    pub const VALIDATE: &str = "validate";
    pub const SMOKE: &str = "smoke";
}

pub mod phase {
    pub const PREPARING: &str = "preparing";
    pub const COLLECTING: &str = "collecting";
    pub const REVIEWING: &str = "reviewing";
    pub const REPORTING: &str = "reporting";
    pub const DELIVERING: &str = "delivering";
    pub const COMPLETED: &str = "completed";
    pub const FAILED: &str = "failed";
    pub const CANCELLED: &str = "cancelled";
}

pub mod task_kind {
    pub const SOURCE_BASE: &str = "source_base";
    pub const RECOVERY: &str = "recovery";
    pub const EXPLORE: &str = "explore";
    pub const VERIFY: &str = "verify";
    pub const RECHECK: &str = "recheck";
    pub const REVIEW: &str = "review";
    pub const SOURCE_VALIDATE: &str = "source_validate";
}

/// Task states (design doc 02 §2). The last seven are terminal.
pub mod task_status {
    pub const QUEUED: &str = "queued";
    pub const RUNNING: &str = "running";
    pub const WAITING: &str = "waiting";
    pub const RECOVERING: &str = "recovering";
    pub const REVIEWING: &str = "reviewing";
    pub const COMPLETED_WITH_OFFERS: &str = "completed_with_offers";
    pub const COMPLETED_WITHOUT_OFFERS: &str = "completed_without_offers";
    pub const COMPLETED_VIA_ALTERNATIVE: &str = "completed_via_alternative";
    pub const PARTIAL: &str = "partial";
    pub const FAILED: &str = "failed";
    pub const TERMINATED: &str = "terminated";
    pub const DEFERRED: &str = "deferred";

    pub const TERMINAL: &[&str] = &[COMPLETED_WITH_OFFERS, COMPLETED_WITHOUT_OFFERS, COMPLETED_VIA_ALTERNATIVE, PARTIAL, FAILED, TERMINATED, DEFERRED];

    pub fn is_terminal(s: &str) -> bool {
        TERMINAL.contains(&s)
    }

    /// The base check itself finished successfully.
    pub fn is_completed(s: &str) -> bool {
        matches!(s, COMPLETED_WITH_OFFERS | COMPLETED_WITHOUT_OFFERS | COMPLETED_VIA_ALTERNATIVE)
    }
}

/// Budget pools in "model call slots" (design doc 02 §10).
pub mod pool {
    pub const BASE: &str = "base";
    pub const EXPLORE: &str = "explore";
    pub const RESERVE: &str = "reserve";
}

/// Statuses that hold a run's single slot for `(kind, target)`.
const LIVE_LIST: &str = "('queued', 'running', 'waiting', 'recovering', 'reviewing', 'verifying')";
const TERMINAL_LIST: &str = "('completed_with_offers', 'completed_without_offers', 'completed_via_alternative', 'partial', 'failed', 'terminated', 'deferred')";
const EXECUTING_LIST: &str = "('running', 'recovering', 'reviewing')";
/// Statuses a lease holder can move the task out of.
const HELD_LIST: &str = "('running', 'recovering', 'reviewing', 'waiting')";

// ---------------------------------------------------------------------------
// Runs
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub enum RunCreateError {
    /// Another run is active; it must finish or be cancelled first.
    ActiveRun(String),
    Db(anyhow::Error),
}

impl From<sqlx::Error> for RunCreateError {
    fn from(e: sqlx::Error) -> Self {
        Self::Db(e.into())
    }
}

impl std::fmt::Display for RunCreateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RunCreateError::ActiveRun(id) => write!(f, "run {id} is still active"),
            RunCreateError::Db(e) => write!(f, "{e}"),
        }
    }
}

pub struct NewRun<'a> {
    pub id: &'a str,
    pub run_type: &'a str,
    pub report_date: &'a str,
    pub started_at: &'a str,
    pub collect_deadline: Option<&'a str>,
    pub send_mail: bool,
    pub budget: &'a Value,
    pub config_snapshot: &'a Value,
}

pub async fn run_create(db: &Db, r: &NewRun<'_>) -> Result<(), RunCreateError> {
    let res = sqlx::query(
        "INSERT INTO runs (id, run_type, report_date, phase, status, started_at, collect_deadline, base_total, counts, budget, config_snapshot, stages, send_mail, created_at) \
         VALUES (?, ?, ?, 'preparing', 'active', ?, ?, 0, '{}', ?, ?, '{}', ?, ?)",
    )
    .bind(r.id)
    .bind(r.run_type)
    .bind(r.report_date)
    .bind(r.started_at)
    .bind(r.collect_deadline)
    .bind(j(r.budget))
    .bind(j(r.config_snapshot))
    .bind(r.send_mail)
    .bind(now_sql())
    .execute(db.pool())
    .await;
    match res {
        Ok(_) => Ok(()),
        Err(sqlx::Error::Database(ref e)) if e.is_unique_violation() => {
            let active = run_active(db).await.map_err(RunCreateError::Db)?;
            Err(RunCreateError::ActiveRun(active.map(|a| a.id).unwrap_or_default()))
        }
        Err(e) => Err(e.into()),
    }
}

pub async fn run_get(db: &Db, id: &str) -> Result<Option<RunRow>> {
    Ok(sqlx::query_as("SELECT * FROM runs WHERE id = ?").bind(id).fetch_optional(db.pool()).await?)
}

pub async fn run_active(db: &Db) -> Result<Option<RunRow>> {
    Ok(sqlx::query_as("SELECT * FROM runs WHERE status = 'active' ORDER BY created_at DESC LIMIT 1").fetch_optional(db.pool()).await?)
}

/// The newest run of any status: what the progress page shows when nothing
/// is active.
pub async fn run_latest(db: &Db) -> Result<Option<RunRow>> {
    Ok(sqlx::query_as("SELECT * FROM runs ORDER BY created_at DESC LIMIT 1").fetch_optional(db.pool()).await?)
}

pub async fn run_set_phase(db: &Db, id: &str, phase: &str) -> Result<()> {
    sqlx::query("UPDATE runs SET phase = ? WHERE id = ?").bind(phase).bind(id).execute(db.pool()).await?;
    Ok(())
}

pub async fn run_set_counts(db: &Db, id: &str, counts: &Value) -> Result<()> {
    sqlx::query("UPDATE runs SET counts = ? WHERE id = ?").bind(j(counts)).bind(id).execute(db.pool()).await?;
    Ok(())
}

pub async fn run_set_budget(db: &Db, id: &str, budget: &Value) -> Result<()> {
    sqlx::query("UPDATE runs SET budget = ? WHERE id = ?").bind(j(budget)).bind(id).execute(db.pool()).await?;
    Ok(())
}

/// Records a stage timestamp (`collect_started_at`, …) in `runs.stages`.
pub async fn run_set_stage(db: &Db, id: &str, key: &str, at: &str) -> Result<()> {
    let mut tx = db.write().await?;
    let (stages,): (String,) = sqlx::query_as("SELECT stages FROM runs WHERE id = ?").bind(id).fetch_one(&mut *tx).await?;
    let mut stages: Value = serde_json::from_str(&stages).unwrap_or_else(|_| json!({}));
    if let Some(map) = stages.as_object_mut() {
        map.insert(key.to_string(), Value::String(at.to_string()));
    }
    sqlx::query("UPDATE runs SET stages = ? WHERE id = ?").bind(j(&stages)).bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn run_finish(db: &Db, id: &str, status: &str, phase: &str, finished_at: &str, is_partial: bool, error: Option<&str>) -> Result<()> {
    sqlx::query("UPDATE runs SET status = ?, phase = ?, finished_at = ?, is_partial = ?, error = ? WHERE id = ?")
        .bind(status)
        .bind(phase)
        .bind(finished_at)
        .bind(is_partial)
        .bind(error)
        .bind(id)
        .execute(db.pool())
        .await?;
    Ok(())
}

pub async fn run_set_report(db: &Db, id: &str, report_id: Option<&str>) -> Result<()> {
    sqlx::query("UPDATE runs SET report_id = ? WHERE id = ?").bind(report_id).bind(id).execute(db.pool()).await?;
    Ok(())
}

/// Marks cancellation as requested; the run loop observes the flag, cancels
/// its token and settles every task.
pub async fn run_request_cancel(db: &Db, id: &str, reason: &str) -> Result<bool> {
    let r = sqlx::query("UPDATE runs SET cancel_requested = 1, cancel_reason = ? WHERE id = ? AND status = 'active'")
        .bind(reason)
        .bind(id)
        .execute(db.pool())
        .await?;
    Ok(r.rows_affected() > 0)
}

pub async fn run_list(db: &Db, page: i64, page_size: i64) -> Result<(Vec<RunRow>, i64)> {
    let page = page.max(1);
    let page_size = page_size.clamp(1, 200);
    let (total,): (i64,) = sqlx::query_as("SELECT count(*) FROM runs").fetch_one(db.pool()).await?;
    let rows: Vec<RunRow> = sqlx::query_as("SELECT * FROM runs ORDER BY created_at DESC LIMIT ? OFFSET ?")
        .bind(page_size)
        .bind((page - 1) * page_size)
        .fetch_all(db.pool())
        .await?;
    Ok((rows, total))
}

/// Newest run of a type for one report date (idempotent triggers).
pub async fn run_last_of_type(db: &Db, run_type: &str, report_date: &str) -> Result<Option<RunRow>> {
    Ok(sqlx::query_as("SELECT * FROM runs WHERE run_type = ? AND report_date = ? ORDER BY created_at DESC LIMIT 1")
        .bind(run_type)
        .bind(report_date)
        .fetch_optional(db.pool())
        .await?)
}

/// Startup after a crash: an interrupted run is **settled**, not resumed with
/// half-lost in-memory context. Every non-terminal task gets an honest
/// terminal state and the run ends as `failed`, which lets the scheduler's
/// catch-up start a clean run for the same day. Base tasks and reports are
/// never created twice for the same run.
pub async fn run_recover_interrupted(db: &Db, now: &str) -> Result<Vec<RunRow>> {
    let active: Vec<RunRow> = sqlx::query_as("SELECT * FROM runs WHERE status = 'active'").fetch_all(db.pool()).await?;
    for run in &active {
        let mut tx = db.write().await?;
        sqlx::query(crate::dyn_sql(format!(
            "UPDATE tasks SET status = 'terminated', terminal_reason = 'process_restarted', lease_owner = NULL, lease_expires_at = NULL, ended_at = ?, updated_at = ? WHERE run_id = ? AND status IN {EXECUTING_LIST}"
        )))
        .bind(now)
        .bind(now)
        .bind(&run.id)
        .execute(&mut *tx)
        .await?;
        sqlx::query("UPDATE tasks SET status = 'deferred', terminal_reason = 'process_restarted', updated_at = ? WHERE run_id = ? AND status IN ('queued', 'waiting')")
            .bind(now)
            .bind(&run.id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE runs SET status = 'failed', phase = 'failed', finished_at = ?, is_partial = 1, error = 'process restarted during the run; unfinished work was settled, not resumed' WHERE id = ?")
            .bind(now)
            .bind(&run.id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
    }
    Ok(active)
}

// ---------------------------------------------------------------------------
// Tasks
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct NewTask<'a> {
    pub id: &'a str,
    pub run_id: &'a str,
    pub kind: &'a str,
    pub root_task_id: &'a str,
    pub parent_task_id: Option<&'a str>,
    pub depth: i64,
    pub source_id: Option<&'a str>,
    pub source_config_version: Option<i64>,
    pub clue_key: Option<&'a str>,
    pub offer_key: Option<&'a str>,
    /// De-duplication key within the run: source id, clue key, offer key …
    pub target_key: &'a str,
    pub label: &'a str,
    pub priority: i64,
    pub pool: &'a str,
    pub not_before: Option<&'a str>,
    pub deadline_at: Option<&'a str>,
}

async fn insert_task(conn: &mut SqliteConnection, t: &NewTask<'_>, now: &str) -> Result<bool> {
    let res = sqlx::query(
        "INSERT INTO tasks (id, run_id, kind, status, root_task_id, parent_task_id, depth, source_id, source_config_version, clue_key, offer_key, target_key, label, priority, pool, not_before, deadline_at, lease_generation, counters, root_counters, blocked_fingerprints, result, acceptance, created_at, updated_at) \
         VALUES (?, ?, ?, 'queued', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, '{}', '{}', '[]', 'null', 'null', ?, ?)",
    )
    .bind(t.id)
    .bind(t.run_id)
    .bind(t.kind)
    .bind(t.root_task_id)
    .bind(t.parent_task_id)
    .bind(t.depth)
    .bind(t.source_id)
    .bind(t.source_config_version)
    .bind(t.clue_key)
    .bind(t.offer_key)
    .bind(t.target_key)
    .bind(t.label)
    .bind(t.priority)
    .bind(t.pool)
    .bind(t.not_before)
    .bind(t.deadline_at)
    .bind(now)
    .bind(now)
    .execute(&mut *conn)
    .await;
    match res {
        Ok(_) => Ok(true),
        Err(sqlx::Error::Database(ref e)) if e.is_unique_violation() => {
            // Either a live task already owns this target (expected: the
            // caller subscribes to it) or the id was reused (a bug).
            let live: Option<(String,)> = sqlx::query_as(crate::dyn_sql(format!("SELECT id FROM tasks WHERE run_id = ? AND kind = ? AND target_key = ? AND status IN {LIVE_LIST}")))
                .bind(t.run_id)
                .bind(t.kind)
                .bind(t.target_key)
                .fetch_optional(&mut *conn)
                .await?;
            match live {
                Some(_) => Ok(false),
                None => Err(anyhow!("task id {} is already used", t.id)),
            }
        }
        Err(e) => Err(e.into()),
    }
}

/// Inserts a queued task. Returns `false` when a live task for the same
/// `(run, kind, target)` already exists — the caller then attaches to that
/// task instead of duplicating work.
pub async fn task_insert(db: &Db, t: &NewTask<'_>) -> Result<bool> {
    let mut conn = db.pool().acquire().await?;
    insert_task(&mut conn, t, &now_sql()).await
}

fn priority_rank(p: &str) -> i64 {
    match p {
        "P0" => 0,
        "P1" => 10,
        _ => 20,
    }
}

/// Freezes one base task per due source. Called exactly once per run before
/// any collection starts; the number of rows created is the run's fixed
/// denominator. A source that becomes due later, or is discovered during the
/// run, never changes it.
pub async fn tasks_freeze_base(db: &Db, run_id: &str, sources: &[SourceRow], deadline_at: Option<&str>) -> Result<Vec<String>> {
    let now = now_sql();
    let mut tx = db.write().await?;
    let mut ids = Vec::with_capacity(sources.len());
    for s in sources {
        let id = radar_core::ids::new_id("task");
        let t = NewTask {
            id: &id,
            run_id,
            kind: task_kind::SOURCE_BASE,
            root_task_id: &id,
            parent_task_id: None,
            depth: 0,
            source_id: Some(&s.id),
            source_config_version: Some(s.config_version),
            clue_key: None,
            offer_key: None,
            target_key: &s.id,
            label: &s.name,
            priority: priority_rank(&s.priority),
            pool: pool::BASE,
            not_before: None,
            deadline_at,
        };
        if !insert_task(&mut tx, &t, &now).await? {
            return Err(anyhow!("run {run_id} already has a live base task for source {}", s.id));
        }
        ids.push(id);
    }
    sqlx::query("UPDATE runs SET base_total = ? WHERE id = ?").bind(ids.len() as i64).bind(run_id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(ids)
}

pub async fn task_get(db: &Db, id: &str) -> Result<Option<TaskRow>> {
    Ok(sqlx::query_as("SELECT * FROM tasks WHERE id = ?").bind(id).fetch_optional(db.pool()).await?)
}

/// The live task owning `(kind, target)` in a run, if any.
pub async fn task_live_for_target(db: &Db, run_id: &str, kind: &str, target_key: &str) -> Result<Option<TaskRow>> {
    Ok(sqlx::query_as(crate::dyn_sql(format!("SELECT * FROM tasks WHERE run_id = ? AND kind = ? AND target_key = ? AND status IN {LIVE_LIST}")))
        .bind(run_id)
        .bind(kind)
        .bind(target_key)
        .fetch_optional(db.pool())
        .await?)
}

pub async fn tasks_list(db: &Db, run_id: &str, kind: Option<&str>, terminal: Option<bool>) -> Result<Vec<TaskRow>> {
    let mut sql = String::from("SELECT * FROM tasks WHERE run_id = ?");
    match kind {
        Some(_) => sql.push_str(" AND kind = ?"),
        None => sql.push_str(" AND ? IS NULL"),
    }
    match terminal {
        Some(true) => sql.push_str(&format!(" AND status IN {TERMINAL_LIST}")),
        Some(false) => sql.push_str(&format!(" AND status IN {LIVE_LIST}")),
        None => sql.push_str(" AND ? IS NULL"),
    }
    sql.push_str(" ORDER BY priority, created_at");
    Ok(sqlx::query_as(crate::dyn_sql(sql)).bind(run_id).bind(kind).bind(terminal).fetch_all(db.pool()).await?)
}

/// `(kind:status, count)` pairs for a run.
pub async fn tasks_count_by_status(db: &Db, run_id: &str) -> Result<Vec<(String, i64)>> {
    let rows: Vec<(String, i64)> = sqlx::query_as("SELECT kind || ':' || status AS k, count(*) AS n FROM tasks WHERE run_id = ? GROUP BY kind, status")
        .bind(run_id)
        .fetch_all(db.pool())
        .await?;
    Ok(rows)
}

/// Queued tasks that are due, best first. Base tasks come before derived
/// ones; inside a pool, priority is the configured rank lowered by two points
/// per minute of waiting (capped), so low-priority work is not starved by a
/// steady stream of urgent arrivals.
pub async fn task_candidates(db: &Db, run_id: &str, now: &str, limit: i64) -> Result<Vec<TaskRow>> {
    let mut rows: Vec<TaskRow> = sqlx::query_as("SELECT * FROM tasks WHERE run_id = ? AND status = 'queued' AND (not_before IS NULL OR not_before <= ?)")
        .bind(run_id)
        .bind(now)
        .fetch_all(db.pool())
        .await?;
    let now_ms = radar_core::clock::parse_sql(now).map(|t| t.timestamp_millis()).unwrap_or(0);
    rows.sort_by_key(|t| {
        let pool_rank = match t.pool.as_str() {
            pool::BASE => 0,
            pool::RESERVE => 1,
            _ => 2,
        };
        let waited_min = radar_core::clock::parse_sql(&t.created_at).map(|c| (now_ms - c.timestamp_millis()).max(0) / 60_000).unwrap_or(0);
        (pool_rank, t.priority - waited_min.min(15) * 2, t.created_at.clone())
    });
    rows.truncate(limit.max(0) as usize);
    Ok(rows)
}

/// Identifies one execution of a task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lease {
    pub task_id: String,
    pub generation: i64,
    pub owner: String,
}

/// Claims a queued task for `owner` with a compare-and-set on its status and
/// bumps the execution generation. `None` when somebody else got it first.
pub async fn task_claim(db: &Db, task_id: &str, owner: &str, now: &str, lease_seconds: i64) -> Result<Option<TaskRow>> {
    let started = radar_core::clock::parse_sql(now).ok_or_else(|| anyhow!("invalid timestamp {now}"))?;
    let expires = radar_core::clock::fmt_sql(&(started + chrono::Duration::seconds(lease_seconds.max(1))));
    let mut tx = db.write().await?;
    let r = sqlx::query(
        "UPDATE tasks SET status = 'running', lease_owner = ?, lease_generation = lease_generation + 1, lease_expires_at = ?, heartbeat_at = ?, \
         started_at = COALESCE(started_at, ?), updated_at = ? WHERE id = ? AND status = 'queued'",
    )
    .bind(owner)
    .bind(&expires)
    .bind(now)
    .bind(now)
    .bind(now)
    .bind(task_id)
    .execute(&mut *tx)
    .await?;
    if r.rows_affected() == 0 {
        return Ok(None);
    }
    let row: TaskRow = sqlx::query_as("SELECT * FROM tasks WHERE id = ?").bind(task_id).fetch_one(&mut *tx).await?;
    tx.commit().await?;
    Ok(Some(row))
}

/// True while the lease still belongs to `lease.generation` and the task is
/// in one of `statuses` (any status when empty).
pub async fn lease_valid(db: &Db, lease: &Lease, statuses: &[&str]) -> Result<bool> {
    let row: Option<(i64, String)> = sqlx::query_as("SELECT lease_generation, status FROM tasks WHERE id = ?").bind(&lease.task_id).fetch_optional(db.pool()).await?;
    Ok(match row {
        Some((gen, status)) => gen == lease.generation && (statuses.is_empty() || statuses.contains(&status.as_str())),
        None => false,
    })
}

async fn lease_guard(tx: &mut Tx, lease: &Lease) -> Result<bool> {
    let row: Option<(i64,)> = sqlx::query_as("SELECT lease_generation FROM tasks WHERE id = ?").bind(&lease.task_id).fetch_optional(&mut **tx).await?;
    Ok(row == Some((lease.generation,)))
}

/// Worker heartbeat; also extends the lease. `false` means the lease is no
/// longer ours — the worker must stop immediately.
pub async fn task_heartbeat(db: &Db, lease: &Lease, now: &str, lease_seconds: i64) -> Result<bool> {
    let Some(started) = radar_core::clock::parse_sql(now) else { return Ok(false) };
    let expires = radar_core::clock::fmt_sql(&(started + chrono::Duration::seconds(lease_seconds.max(1))));
    let r = sqlx::query(crate::dyn_sql(format!("UPDATE tasks SET heartbeat_at = ?, lease_expires_at = ?, updated_at = ? WHERE id = ? AND lease_generation = ? AND status IN {EXECUTING_LIST}")))
        .bind(now)
        .bind(&expires)
        .bind(now)
        .bind(&lease.task_id)
        .bind(lease.generation)
        .execute(db.pool())
        .await?;
    Ok(r.rows_affected() > 0)
}

/// Status change that only the current lease holder can make.
pub async fn task_transition(db: &Db, lease: &Lease, to: &str, now: &str) -> Result<bool> {
    let r = sqlx::query(crate::dyn_sql(format!("UPDATE tasks SET status = ?, updated_at = ? WHERE id = ? AND lease_generation = ? AND status IN {HELD_LIST}")))
        .bind(to)
        .bind(now)
        .bind(&lease.task_id)
        .bind(lease.generation)
        .execute(db.pool())
        .await?;
    Ok(r.rows_affected() > 0)
}

/// Releases the worker slot while the task waits for a shared tool or for
/// collaborative evidence. [`tasks_requeue_waiting`] puts it back.
pub async fn task_wait(db: &Db, lease: &Lease, now: &str, not_before: Option<&str>) -> Result<bool> {
    let r = sqlx::query(crate::dyn_sql(format!("UPDATE tasks SET status = 'waiting', lease_owner = NULL, lease_expires_at = NULL, not_before = COALESCE(?, not_before), updated_at = ? WHERE id = ? AND lease_generation = ? AND status IN {EXECUTING_LIST}")))
        .bind(not_before)
        .bind(now)
        .bind(&lease.task_id)
        .bind(lease.generation)
        .execute(db.pool())
        .await?;
    Ok(r.rows_affected() > 0)
}

/// Puts an executing task whose worker stopped heart-beating back into the
/// queue (the reaper's decision). The stale worker's lease generation is
/// bumped on the next claim, so its late writes are refused.
pub async fn task_requeue_stale(db: &Db, task_id: &str, expected_generation: i64, now: &str) -> Result<bool> {
    let r = sqlx::query(crate::dyn_sql(format!("UPDATE tasks SET status = 'queued', lease_owner = NULL, lease_expires_at = NULL, updated_at = ? WHERE id = ? AND lease_generation = ? AND status IN {EXECUTING_LIST}")))
        .bind(now)
        .bind(task_id)
        .bind(expected_generation)
        .execute(db.pool())
        .await?;
    Ok(r.rows_affected() > 0)
}

pub async fn tasks_requeue_waiting(db: &Db, run_id: &str, now: &str) -> Result<u64> {
    let r = sqlx::query("UPDATE tasks SET status = 'queued', updated_at = ? WHERE run_id = ? AND status = 'waiting' AND (not_before IS NULL OR not_before <= ?)")
        .bind(now)
        .bind(run_id)
        .bind(now)
        .execute(db.pool())
        .await?;
    Ok(r.rows_affected())
}

/// Terminal write: status, reason, result and acceptance in one guarded
/// update. `false` when the lease was lost — nothing is written then.
pub async fn task_finish(db: &Db, lease: &Lease, to: &str, terminal_reason: Option<&str>, result: &Value, acceptance: &Value, now: &str) -> Result<bool> {
    if !task_status::is_terminal(to) {
        return Err(anyhow!("{to} is not a terminal task status"));
    }
    let r = sqlx::query(crate::dyn_sql(format!(
        "UPDATE tasks SET status = ?, terminal_reason = ?, result = ?, acceptance = ?, ended_at = ?, lease_owner = NULL, lease_expires_at = NULL, updated_at = ? \
         WHERE id = ? AND lease_generation = ? AND status NOT IN {TERMINAL_LIST}"
    )))
    .bind(to)
    .bind(terminal_reason)
    .bind(j(result))
    .bind(j(acceptance))
    .bind(now)
    .bind(now)
    .bind(&lease.task_id)
    .bind(lease.generation)
    .execute(db.pool())
    .await?;
    Ok(r.rows_affected() > 0)
}

/// Ends tasks that are not claimed (queued/waiting): deadline sweeps and
/// cancellation. Returns the number of tasks settled.
pub async fn tasks_finish_unclaimed(db: &Db, run_id: &str, to: &str, terminal_reason: &str, result: &Value, now: &str) -> Result<u64> {
    if !task_status::is_terminal(to) {
        return Err(anyhow!("{to} is not a terminal task status"));
    }
    let r = sqlx::query("UPDATE tasks SET status = ?, terminal_reason = ?, result = ?, ended_at = ?, updated_at = ? WHERE run_id = ? AND status IN ('queued', 'waiting')")
        .bind(to)
        .bind(terminal_reason)
        .bind(j(result))
        .bind(now)
        .bind(now)
        .bind(run_id)
        .execute(db.pool())
        .await?;
    Ok(r.rows_affected())
}

/// Queued/waiting tasks whose own deadline has passed.
pub async fn tasks_past_deadline(db: &Db, run_id: &str, deadline: &str) -> Result<Vec<TaskRow>> {
    Ok(sqlx::query_as("SELECT * FROM tasks WHERE run_id = ? AND status IN ('queued', 'waiting') AND deadline_at IS NOT NULL AND deadline_at < ?")
        .bind(run_id)
        .bind(deadline)
        .fetch_all(db.pool())
        .await?)
}

/// Every task of the run that is not in a terminal state.
pub async fn tasks_unfinished(db: &Db, run_id: &str) -> Result<Vec<TaskRow>> {
    Ok(sqlx::query_as(crate::dyn_sql(format!("SELECT * FROM tasks WHERE run_id = ? AND status NOT IN {TERMINAL_LIST}"))).bind(run_id).fetch_all(db.pool()).await?)
}

pub async fn task_set_result(db: &Db, lease: &Lease, result: &Value, now: &str) -> Result<bool> {
    let r = sqlx::query("UPDATE tasks SET result = ?, updated_at = ? WHERE id = ? AND lease_generation = ?")
        .bind(j(result))
        .bind(now)
        .bind(&lease.task_id)
        .bind(lease.generation)
        .execute(db.pool())
        .await?;
    Ok(r.rows_affected() > 0)
}

/// Adds fingerprints to the task's blocked set. Calls with these fingerprints
/// are rejected outright from now on (supervisor level 2). Returns the full
/// blocked set (empty when the lease was lost).
pub async fn task_block_fingerprints(db: &Db, lease: &Lease, fingerprints: &[String], now: &str) -> Result<Vec<String>> {
    let mut tx = db.write().await?;
    if !lease_guard(&mut tx, lease).await? {
        return Ok(Vec::new());
    }
    let (raw,): (String,) = sqlx::query_as("SELECT blocked_fingerprints FROM tasks WHERE id = ?").bind(&lease.task_id).fetch_one(&mut *tx).await?;
    let mut blocked: Vec<String> = serde_json::from_str(&raw).unwrap_or_default();
    for f in fingerprints {
        if !blocked.contains(f) {
            blocked.push(f.clone());
        }
    }
    sqlx::query("UPDATE tasks SET blocked_fingerprints = ?, updated_at = ? WHERE id = ?").bind(j(&blocked)).bind(now).bind(&lease.task_id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(blocked)
}

/// Adds the numeric leaves of `delta` to `target` (missing keys start at 0;
/// non-numeric leaves are replaced).
pub fn counters_add(target: &mut Value, delta: &Value) {
    if let (Value::Object(t), Value::Object(d)) = (target, delta) {
        for (k, v) in d {
            let merged = match (t.get(k), v) {
                (Some(Value::Number(a)), Value::Number(b)) => match (a.as_i64(), b.as_i64()) {
                    (Some(x), Some(y)) => json!(x + y),
                    _ => json!(a.as_f64().unwrap_or(0.0) + b.as_f64().unwrap_or(0.0)),
                },
                (Some(Value::Object(_)), Value::Object(_)) => {
                    if let Some(inner) = t.get_mut(k) {
                        counters_add(inner, v);
                    }
                    continue;
                }
                _ => v.clone(),
            };
            t.insert(k.clone(), merged);
        }
    }
}

/// Adds to the task's own counters and, on the root row, to the counters of
/// the whole derived tree. `false` when the lease was lost (nothing written).
pub async fn task_counters_add(db: &Db, lease: &Lease, task_delta: &Value, root_delta: &Value, now: &str) -> Result<bool> {
    let mut tx = db.write().await?;
    if !lease_guard(&mut tx, lease).await? {
        return Ok(false);
    }
    let (raw_c, raw_r, root_id): (String, String, String) =
        sqlx::query_as("SELECT counters, root_counters, root_task_id FROM tasks WHERE id = ?").bind(&lease.task_id).fetch_one(&mut *tx).await?;
    let mut counters: Value = serde_json::from_str(&raw_c).unwrap_or_else(|_| json!({}));
    let mut root_counters: Value = serde_json::from_str(&raw_r).unwrap_or_else(|_| json!({}));
    counters_add(&mut counters, task_delta);
    counters_add(&mut root_counters, root_delta);
    sqlx::query("UPDATE tasks SET counters = ?, updated_at = ? WHERE id = ?").bind(j(&counters)).bind(now).bind(&lease.task_id).execute(&mut *tx).await?;
    sqlx::query("UPDATE tasks SET root_counters = ?, updated_at = ? WHERE id = ?").bind(j(&root_counters)).bind(now).bind(&root_id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(true)
}

/// Counters of a task and of its root (what budget checks read).
pub async fn task_counters(db: &Db, task_id: &str) -> Result<(Value, Value)> {
    let row: Option<(String, String)> =
        sqlx::query_as("SELECT t.counters, r.root_counters FROM tasks t JOIN tasks r ON r.id = t.root_task_id WHERE t.id = ?").bind(task_id).fetch_optional(db.pool()).await?;
    Ok(match row {
        Some((c, r)) => (serde_json::from_str(&c).unwrap_or_else(|_| json!({})), serde_json::from_str(&r).unwrap_or_else(|_| json!({}))),
        None => (json!({}), json!({})),
    })
}

/// Executing tasks whose heartbeat is older than `stale_before`. The caller
/// decides per task whether to re-queue it or terminate it.
pub async fn tasks_stale(db: &Db, stale_before: &str) -> Result<Vec<TaskRow>> {
    Ok(sqlx::query_as(crate::dyn_sql(format!("SELECT * FROM tasks WHERE status IN {EXECUTING_LIST} AND (heartbeat_at IS NULL OR heartbeat_at < ?)")))
        .bind(stale_before)
        .fetch_all(db.pool())
        .await?)
}

// ---------------------------------------------------------------------------
// Tool calls
// ---------------------------------------------------------------------------

pub struct NewToolCall<'a> {
    pub id: &'a str,
    pub run_id: &'a str,
    pub task_id: &'a str,
    pub generation: i64,
    pub seq: i64,
    pub tool: &'a str,
    pub args: &'a str,
    pub target: Option<&'a str>,
    pub fingerprint: &'a str,
}

/// The row is written *before* the tool runs, so a crash mid-call leaves a
/// visible `started` record.
pub async fn tool_call_start(db: &Db, c: &NewToolCall<'_>) -> Result<()> {
    sqlx::query(
        "INSERT INTO tool_calls (id, run_id, task_id, generation, seq, tool, args, target, fingerprint, status, resource_class, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 'started', 'none', ?)",
    )
    .bind(c.id)
    .bind(c.run_id)
    .bind(c.task_id)
    .bind(c.generation)
    .bind(c.seq)
    .bind(c.tool)
    .bind(c.args)
    .bind(c.target)
    .bind(c.fingerprint)
    .bind(now_sql())
    .execute(db.pool())
    .await?;
    Ok(())
}

pub struct ToolCallOutcome<'a> {
    pub status: &'a str,
    pub error_category: Option<&'a str>,
    pub error_message: Option<&'a str>,
    pub result_summary: Option<&'a str>,
    pub bytes: Option<i64>,
    pub duration_ms: Option<i64>,
    pub progress: bool,
    pub progress_note: Option<&'a str>,
    pub content_hash: Option<&'a str>,
    pub resource_class: &'a str,
}

pub async fn tool_call_finish(db: &Db, id: &str, o: &ToolCallOutcome<'_>) -> Result<()> {
    sqlx::query(
        "UPDATE tool_calls SET status = ?, error_category = ?, error_message = ?, result_summary = ?, bytes = ?, duration_ms = ?, progress = ?, progress_note = ?, content_hash = ?, resource_class = ? WHERE id = ?",
    )
    .bind(o.status)
    .bind(o.error_category)
    .bind(o.error_message)
    .bind(o.result_summary)
    .bind(o.bytes)
    .bind(o.duration_ms)
    .bind(o.progress)
    .bind(o.progress_note)
    .bind(o.content_hash)
    .bind(o.resource_class)
    .bind(id)
    .execute(db.pool())
    .await?;
    Ok(())
}

/// Writes a call that was rejected before it ran (invalid arguments, an
/// unknown tool) as a finished row, so it is still part of the record.
pub async fn tool_call_record(db: &Db, c: &NewToolCall<'_>, o: &ToolCallOutcome<'_>) -> Result<()> {
    tool_call_start(db, c).await?;
    tool_call_finish(db, c.id, o).await
}

pub async fn tool_calls_task(db: &Db, task_id: &str, generation: Option<i64>) -> Result<Vec<ToolCallRow>> {
    Ok(sqlx::query_as("SELECT * FROM tool_calls WHERE task_id = ? AND (? IS NULL OR generation = ?) ORDER BY generation DESC, seq")
        .bind(task_id)
        .bind(generation)
        .bind(generation)
        .fetch_all(db.pool())
        .await?)
}

/// Most recent fingerprints of the current execution, newest first.
pub async fn tool_call_fingerprints(db: &Db, task_id: &str, generation: i64, limit: i64) -> Result<Vec<String>> {
    let rows: Vec<(String,)> = sqlx::query_as("SELECT fingerprint FROM tool_calls WHERE task_id = ? AND generation = ? ORDER BY seq DESC LIMIT ?")
        .bind(task_id)
        .bind(generation)
        .bind(limit)
        .fetch_all(db.pool())
        .await?;
    Ok(rows.into_iter().map(|(f,)| f).collect())
}

pub async fn tool_calls_count(db: &Db, run_id: &str, tool: Option<&str>) -> Result<i64> {
    let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM tool_calls WHERE run_id = ? AND (? IS NULL OR tool = ?)")
        .bind(run_id)
        .bind(tool)
        .bind(tool)
        .fetch_one(db.pool())
        .await?;
    Ok(n)
}

/// Marks calls left in `started` by a crashed process.
pub async fn tool_calls_recover_started(db: &Db, older_than: &str) -> Result<u64> {
    let r = sqlx::query("UPDATE tool_calls SET status = 'unknown', error_category = 'process_restarted' WHERE status = 'started' AND created_at < ?")
        .bind(older_than)
        .execute(db.pool())
        .await?;
    Ok(r.rows_affected())
}

pub async fn tool_calls_prune(db: &Db, before: &str) -> Result<u64> {
    let r = sqlx::query("DELETE FROM tool_calls WHERE created_at < ?").bind(before).execute(db.pool()).await?;
    Ok(r.rows_affected())
}

// ---------------------------------------------------------------------------
// Interventions and recovery attempts
// ---------------------------------------------------------------------------

pub async fn intervention_insert(db: &Db, id: &str, run_id: &str, task_id: &str, level: i64, reason: &str, evidence: &str, counter: i64) -> Result<()> {
    sqlx::query("INSERT INTO interventions (id, run_id, task_id, level, reason, evidence, counter, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)")
        .bind(id)
        .bind(run_id)
        .bind(task_id)
        .bind(level)
        .bind(reason)
        .bind(evidence)
        .bind(counter)
        .bind(now_sql())
        .execute(db.pool())
        .await?;
    Ok(())
}

pub async fn intervention_set_outcome(db: &Db, id: &str, outcome: &str) -> Result<()> {
    sqlx::query("UPDATE interventions SET outcome = ? WHERE id = ?").bind(outcome).bind(id).execute(db.pool()).await?;
    Ok(())
}

pub async fn interventions_task(db: &Db, task_id: &str) -> Result<Vec<InterventionRow>> {
    Ok(sqlx::query_as("SELECT * FROM interventions WHERE task_id = ? ORDER BY created_at").bind(task_id).fetch_all(db.pool()).await?)
}

pub async fn interventions_run(db: &Db, run_id: &str) -> Result<Vec<InterventionRow>> {
    Ok(sqlx::query_as("SELECT * FROM interventions WHERE run_id = ? ORDER BY created_at").bind(run_id).fetch_all(db.pool()).await?)
}

pub struct NewRecovery<'a> {
    pub id: &'a str,
    pub run_id: &'a str,
    pub task_id: &'a str,
    pub source_id: Option<&'a str>,
    pub category: &'a str,
    pub url: Option<&'a str>,
    pub strategy: &'a str,
    pub tool: Option<&'a str>,
    pub target: Option<&'a str>,
}

pub async fn recovery_insert(db: &Db, r: &NewRecovery<'_>) -> Result<()> {
    sqlx::query("INSERT INTO recovery_attempts (id, run_id, task_id, source_id, category, url, strategy, tool, target, recovered, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?)")
        .bind(r.id)
        .bind(r.run_id)
        .bind(r.task_id)
        .bind(r.source_id)
        .bind(r.category)
        .bind(r.url)
        .bind(r.strategy)
        .bind(r.tool)
        .bind(r.target)
        .bind(now_sql())
        .execute(db.pool())
        .await?;
    Ok(())
}

pub async fn recovery_finish(db: &Db, id: &str, recovered: bool, new_evidence: Option<i64>, note: Option<&str>, duration_ms: Option<i64>) -> Result<()> {
    sqlx::query("UPDATE recovery_attempts SET recovered = ?, new_evidence = ?, note = ?, duration_ms = ? WHERE id = ?")
        .bind(recovered)
        .bind(new_evidence)
        .bind(note)
        .bind(duration_ms)
        .bind(id)
        .execute(db.pool())
        .await?;
    Ok(())
}

pub async fn recoveries_run(db: &Db, run_id: &str) -> Result<Vec<RecoveryAttemptRow>> {
    Ok(sqlx::query_as("SELECT * FROM recovery_attempts WHERE run_id = ? ORDER BY created_at").bind(run_id).fetch_all(db.pool()).await?)
}

pub async fn recoveries_task(db: &Db, task_id: &str) -> Result<Vec<RecoveryAttemptRow>> {
    Ok(sqlx::query_as("SELECT * FROM recovery_attempts WHERE task_id = ? ORDER BY created_at").bind(task_id).fetch_all(db.pool()).await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repo::sources::{self, NewSource};

    async fn seed_source(db: &Db, id: &str, priority: &str) -> SourceRow {
        sources::insert(
            db,
            NewSource {
                id: id.into(),
                name: format!("Source {id}"),
                category: "official_blog".into(),
                adapter: "html".into(),
                target_url: Some(format!("https://{id}.example/")),
                account_handle: None,
                product: None,
                region: None,
                priority: priority.into(),
                monitor_scope: None,
                official_domains: vec![],
                origin: "test".into(),
                user_modified: false,
                verification_note: None,
            },
        )
        .await
        .unwrap()
    }

    fn new_task<'a>(id: &'a str, run: &'a str, root: &'a str, target: &'a str) -> NewTask<'a> {
        NewTask {
            id,
            run_id: run,
            kind: task_kind::EXPLORE,
            root_task_id: root,
            parent_task_id: None,
            depth: 1,
            source_id: None,
            source_config_version: None,
            clue_key: None,
            offer_key: None,
            target_key: target,
            label: "explore",
            priority: 10,
            pool: pool::EXPLORE,
            not_before: None,
            deadline_at: None,
        }
    }

    async fn new_run(db: &Db, id: &str) -> Result<(), RunCreateError> {
        run_create(
            db,
            &NewRun {
                id,
                run_type: run_type::DAILY,
                report_date: "2026-12-05",
                started_at: "2026-12-05T01:00:00.000Z",
                collect_deadline: Some("2026-12-05T01:30:00.000Z"),
                send_mail: id == "run-1",
                budget: &json!({"base": 10}),
                config_snapshot: &json!({"n": 3}),
            },
        )
        .await
    }

    #[tokio::test]
    async fn one_active_run_and_generation_guarded_tasks() {
        let db = Db::open_memory().await.unwrap();
        let t0 = "2026-12-05T01:00:00.000Z";
        new_run(&db, "run-1").await.unwrap();
        let err = new_run(&db, "run-2").await.unwrap_err();
        assert!(matches!(&err, RunCreateError::ActiveRun(id) if id == "run-1"), "{err}");

        let s1 = seed_source(&db, "SRC-A", "P0").await;
        let s2 = seed_source(&db, "SRC-B", "P1").await;
        let ids = tasks_freeze_base(&db, "run-1", &[s1, s2], Some("2026-12-05T01:30:00.000Z")).await.unwrap();
        assert_eq!(ids.len(), 2);
        assert_eq!(run_get(&db, "run-1").await.unwrap().unwrap().base_total, 2);

        // Derived task: unique per (run, kind, target).
        assert!(task_insert(&db, &new_task("t-explore", "run-1", &ids[0], "clue-1")).await.unwrap());
        assert!(!task_insert(&db, &new_task("t-explore-dup", "run-1", &ids[0], "clue-1")).await.unwrap(), "duplicate live target must be rejected");
        assert!(task_live_for_target(&db, "run-1", task_kind::EXPLORE, "clue-1").await.unwrap().is_some());
        assert_eq!(tasks_list(&db, "run-1", Some(task_kind::EXPLORE), None).await.unwrap().len(), 1);

        // Base tasks are dispatched before derived ones regardless of arrival time.
        let cands = task_candidates(&db, "run-1", t0, 10).await.unwrap();
        assert_eq!(cands.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), vec![ids[0].as_str(), ids[1].as_str(), "t-explore"]);

        let claimed = task_claim(&db, &ids[0], "worker-1", t0, 5).await.unwrap().unwrap();
        assert_eq!(claimed.lease_generation, 1);
        assert!(task_claim(&db, &ids[0], "worker-2", t0, 5).await.unwrap().is_none(), "a claimed task cannot be claimed twice");
        let lease = Lease { task_id: ids[0].clone(), generation: 1, owner: "worker-1".into() };
        let stale = Lease { task_id: ids[0].clone(), generation: 0, owner: "ghost".into() };
        assert!(lease_valid(&db, &lease, &[task_status::RUNNING]).await.unwrap());
        assert!(!lease_valid(&db, &stale, &[]).await.unwrap());

        // Counters: task and root tree; stale leases cannot write.
        assert!(task_counters_add(&db, &lease, &json!({"steps": 1, "by_kind": {"source_base": {"steps": 1}}}), &json!({"steps": 1, "llm_calls": 2}), t0).await.unwrap());
        assert!(!task_counters_add(&db, &stale, &json!({"steps": 100}), &json!({"steps": 100}), t0).await.unwrap());
        let (c, r) = task_counters(&db, &ids[0]).await.unwrap();
        assert_eq!(c["steps"], 1);
        assert_eq!(c["by_kind"]["source_base"]["steps"], 1);
        assert_eq!(r["llm_calls"], 2);
        assert_eq!(r["steps"], 1);

        // Blocked fingerprints are a set; a stale lease changes nothing.
        let none = task_block_fingerprints(&db, &stale, &["x".to_string()], t0).await.unwrap();
        assert!(none.is_empty());
        let blocked = task_block_fingerprints(&db, &lease, &["fetch_url|https://a.example/".to_string()], t0).await.unwrap();
        assert_eq!(blocked.len(), 1);
        let blocked = task_block_fingerprints(&db, &lease, &["fetch_url|https://a.example/".to_string(), "web_search|q".to_string()], t0).await.unwrap();
        assert_eq!(blocked.len(), 2);

        // A stale lease cannot finish the task; the current one can, and then
        // the task is closed for good.
        assert!(!task_finish(&db, &stale, task_status::COMPLETED_WITHOUT_OFFERS, None, &json!({}), &json!({"ok": true}), t0).await.unwrap());
        assert!(task_finish(&db, &lease, task_status::COMPLETED_WITHOUT_OFFERS, Some("checked"), &json!({"items": 12}), &json!({"accepted": true}), t0).await.unwrap());
        let done = task_get(&db, &ids[0]).await.unwrap().unwrap();
        assert_eq!(done.status, task_status::COMPLETED_WITHOUT_OFFERS);
        assert_eq!(done.result["items"], 12);
        assert!(done.lease_owner.is_none());
        assert!(!task_transition(&db, &lease, task_status::RUNNING, t0).await.unwrap());
        assert!(!task_finish(&db, &lease, task_status::FAILED, None, &json!({}), &json!({}), t0).await.unwrap(), "terminal is final");

        // Waiting releases the worker and is re-queued when due.
        let second = task_claim(&db, &ids[1], "worker-1", t0, 5).await.unwrap().unwrap();
        let lease2 = Lease { task_id: ids[1].clone(), generation: second.lease_generation, owner: "worker-1".into() };
        assert!(task_wait(&db, &lease2, t0, Some("2026-12-05T01:00:10.000Z")).await.unwrap());
        assert_eq!(tasks_requeue_waiting(&db, "run-1", "2026-12-05T01:00:05.000Z").await.unwrap(), 0);
        assert_eq!(tasks_requeue_waiting(&db, "run-1", "2026-12-05T01:00:11.000Z").await.unwrap(), 1);
        let again = task_claim(&db, &ids[1], "worker-2", "2026-12-05T01:00:12.000Z", 5).await.unwrap().unwrap();
        assert_eq!(again.lease_generation, 2, "re-claimed tasks get a new generation");
        assert_eq!(again.started_at.as_deref(), Some(t0), "started_at keeps the first start");
        assert!(!task_heartbeat(&db, &lease2, "2026-12-05T01:00:13.000Z", 5).await.unwrap(), "the previous holder lost the lease");
        assert!(task_heartbeat(&db, &Lease { task_id: ids[1].clone(), generation: 2, owner: "worker-2".into() }, "2026-12-05T01:00:13.000Z", 5).await.unwrap());

        // Stale heartbeat detection and the tool call ledger.
        assert_eq!(tasks_stale(&db, "2026-12-05T01:00:20.000Z").await.unwrap().len(), 1);
        tool_call_start(&db, &NewToolCall { id: "tc-1", run_id: "run-1", task_id: &ids[1], generation: 2, seq: 1, tool: "fetch_url", args: "{\"url\":\"https://x.example/\"}", target: Some("https://x.example/"), fingerprint: "fetch_url|https://x.example/" })
            .await
            .unwrap();
        tool_call_finish(&db, "tc-1", &ToolCallOutcome { status: "ok", error_category: None, error_message: None, result_summary: Some("page, 1200 chars"), bytes: Some(1200), duration_ms: Some(88), progress: true, progress_note: Some("new content"), content_hash: Some("abc"), resource_class: "http" })
            .await
            .unwrap();
        assert_eq!(tool_call_fingerprints(&db, &ids[1], 2, 10).await.unwrap(), vec!["fetch_url|https://x.example/".to_string()]);
        assert_eq!(tool_calls_count(&db, "run-1", None).await.unwrap(), 1);
        assert_eq!(tool_calls_count(&db, "run-1", Some("web_search")).await.unwrap(), 0);

        // Unclaimed tasks are settled by sweeps.
        assert_eq!(tasks_finish_unclaimed(&db, "run-1", task_status::DEFERRED, "deadline", &json!({"remaining": ["clue-1"]}), t0).await.unwrap(), 1);
        assert_eq!(task_get(&db, "t-explore").await.unwrap().unwrap().terminal_reason.as_deref(), Some("deadline"));
        assert!(tasks_unfinished(&db, "run-1").await.unwrap().iter().any(|t| t.id == ids[1]));

        run_set_stage(&db, "run-1", "collect_started_at", t0).await.unwrap();
        assert_eq!(run_get(&db, "run-1").await.unwrap().unwrap().stages["collect_started_at"], t0);
        run_finish(&db, "run-1", run_status::COMPLETED, phase::COMPLETED, "2026-12-05T01:20:00.000Z", false, None).await.unwrap();
        new_run(&db, "run-2").await.unwrap();
        assert_eq!(run_active(&db).await.unwrap().unwrap().id, "run-2");
    }

    #[tokio::test]
    async fn restart_settles_interrupted_work_honestly() {
        let db = Db::open_memory().await.unwrap();
        let t0 = "2026-12-05T01:00:00.000Z";
        new_run(&db, "run-1").await.unwrap();
        task_insert(&db, &new_task("a", "run-1", "a", "k1")).await.unwrap();
        task_insert(&db, &new_task("b", "run-1", "b", "k2")).await.unwrap();
        task_insert(&db, &new_task("c", "run-1", "c", "k3")).await.unwrap();
        task_claim(&db, "a", "w", t0, 5).await.unwrap();
        let b = task_claim(&db, "b", "w", t0, 5).await.unwrap().unwrap();
        task_wait(&db, &Lease { task_id: "b".into(), generation: b.lease_generation, owner: "w".into() }, t0, None).await.unwrap();
        tool_call_start(&db, &NewToolCall { id: "tc", run_id: "run-1", task_id: "a", generation: 1, seq: 1, tool: "fetch_url", args: "{}", target: None, fingerprint: "f" }).await.unwrap();

        let settled = run_recover_interrupted(&db, "2026-12-05T01:10:00.000Z").await.unwrap();
        assert_eq!(settled.len(), 1);
        assert_eq!(tool_calls_recover_started(&db, "2999-01-01T00:00:00.000Z").await.unwrap(), 1);
        assert_eq!(tool_calls_recover_started(&db, "2999-01-01T00:00:00.000Z").await.unwrap(), 0, "marked once");
        assert_eq!(run_get(&db, "run-1").await.unwrap().unwrap().status, run_status::FAILED);
        for (id, expected) in [("a", task_status::TERMINATED), ("b", task_status::DEFERRED), ("c", task_status::DEFERRED)] {
            let t = task_get(&db, id).await.unwrap().unwrap();
            assert_eq!(t.status, expected, "{id}");
            assert_eq!(t.terminal_reason.as_deref(), Some("process_restarted"));
        }
        assert!(tasks_unfinished(&db, "run-1").await.unwrap().is_empty());
        assert!(run_recover_interrupted(&db, "2026-12-05T01:11:00.000Z").await.unwrap().is_empty());
    }

    #[test]
    fn counters_merge_numeric_leaves_only() {
        let mut c = json!({"steps": 2, "tags": ["a"], "by_kind": {"verify": {"steps": 1}}});
        counters_add(&mut c, &json!({"steps": 3, "tokens": 12.5, "tags": ["b"], "by_kind": {"verify": {"steps": 2, "calls": 1}}}));
        assert_eq!(c["steps"], 5);
        assert_eq!(c["tokens"], 12.5);
        assert_eq!(c["tags"], json!(["b"]));
        assert_eq!(c["by_kind"]["verify"]["steps"], 3);
        assert_eq!(c["by_kind"]["verify"]["calls"], 1);
    }
}
