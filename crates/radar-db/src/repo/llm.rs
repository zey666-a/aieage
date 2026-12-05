//! Per-call model usage ledger. Every real model call — successful, failed,
//! retried, cancelled or lost to a crash — is one row here.

use anyhow::Result;
use sqlx::sqlite::SqliteConnection;

use crate::models::LlmCallRow;
use crate::{now_sql, Db};

/// A call is about to be made. The row starts in status `started` so that a
/// crash mid-call leaves a visible "usage unknown" record instead of silence.
pub async fn call_start(conn: &mut SqliteConnection, id: &str, run_id: Option<&str>, task_id: Option<&str>, attempt: i64, purpose: &str, provider: &str, model: &str) -> Result<()> {
    sqlx::query("INSERT INTO llm_calls (id, run_id, task_id, attempt, purpose, provider, model, status, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, \x27started\x27, ?)")
        .bind(id).bind(run_id).bind(task_id).bind(attempt).bind(purpose).bind(provider).bind(model).bind(now_sql())
        .execute(conn).await?;
    Ok(())
}

pub struct CallOutcome<'a> {
    pub status: &'a str,
    pub request_id: Option<&'a str>,
    pub prompt_tokens: Option<i64>,
    pub completion_tokens: Option<i64>,
    pub total_tokens: Option<i64>,
    pub reasoning_tokens: Option<i64>,
    pub cached_tokens: Option<i64>,
    pub cost_usd: Option<f64>,
    pub cost_is_estimate: bool,
    pub cost_note: Option<&'a str>,
    pub duration_ms: Option<i64>,
    pub error: Option<&'a str>,
}

pub async fn call_finish(conn: &mut SqliteConnection, id: &str, o: &CallOutcome<'_>) -> Result<()> {
    let usage_known = o.prompt_tokens.is_some() && o.completion_tokens.is_some();
    sqlx::query(
        "UPDATE llm_calls SET status = ?, request_id = COALESCE(?, request_id), prompt_tokens = ?, completion_tokens = ?, total_tokens = ?, reasoning_tokens = ?, cached_tokens = ?, usage_known = ?, cost_usd = ?, cost_is_estimate = ?, cost_note = ?, duration_ms = ?, error = ?, finished_at = ? WHERE id = ?",
    )
    .bind(o.status)
    .bind(o.request_id)
    .bind(o.prompt_tokens)
    .bind(o.completion_tokens)
    .bind(o.total_tokens)
    .bind(o.reasoning_tokens)
    .bind(o.cached_tokens)
    .bind(usage_known)
    .bind(o.cost_usd)
    .bind(o.cost_is_estimate)
    .bind(o.cost_note)
    .bind(o.duration_ms)
    .bind(o.error)
    .bind(now_sql())
    .bind(id)
    .execute(conn)
    .await?;
    Ok(())
}

/// Marks calls left in `started` by a crashed process as `unknown`.
pub async fn recover_started(db: &Db, older_than: &str) -> Result<u64> {
    let r = sqlx::query("UPDATE llm_calls SET status = \x27unknown\x27, error = \x27process stopped during the call; usage unknown\x27, finished_at = ? WHERE status = \x27started\x27 AND created_at < ?")
        .bind(now_sql()).bind(older_than).execute(db.pool()).await?;
    Ok(r.rows_affected())
}

pub async fn list_task(db: &Db, task_id: &str) -> Result<Vec<LlmCallRow>> {
    Ok(sqlx::query_as("SELECT * FROM llm_calls WHERE task_id = ? ORDER BY created_at, attempt").bind(task_id).fetch_all(db.pool()).await?)
}

/// Aggregated usage of a run. Token sums cover calls with known usage only;
/// `calls_without_usage` says how many are missing, so totals are never
/// mistaken for complete.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct LlmUsageAgg {
    pub calls: i64,
    pub prompt_tokens: Option<i64>,
    pub completion_tokens: Option<i64>,
    pub cached_tokens: Option<i64>,
    pub reasoning_tokens: Option<i64>,
    pub calls_without_usage: i64,
    pub failed_calls: i64,
    pub cost_usd: Option<f64>,
    pub cost_is_estimate: bool,
}

#[derive(sqlx::FromRow)]
struct AggRow {
    calls: i64,
    prompt: Option<i64>,
    completion: Option<i64>,
    cached: Option<i64>,
    reasoning: Option<i64>,
    without: i64,
    failed: i64,
    cost: Option<f64>,
    estimate_max: Option<i64>,
}

pub async fn usage_run(db: &Db, run_id: &str) -> Result<LlmUsageAgg> {
    let row: AggRow = sqlx::query_as(
        "SELECT count(*) AS calls, sum(prompt_tokens) AS prompt, sum(completion_tokens) AS completion, sum(cached_tokens) AS cached, sum(reasoning_tokens) AS reasoning, \
         sum(CASE WHEN usage_known = 0 THEN 1 ELSE 0 END) AS without, \
         sum(CASE WHEN status NOT IN (\x27ok\x27, \x27truncated\x27) THEN 1 ELSE 0 END) AS failed, \
         sum(cost_usd) AS cost, max(cost_is_estimate) AS estimate_max \
         FROM llm_calls WHERE run_id = ?",
    )
    .bind(run_id)
    .fetch_one(db.pool())
    .await?;
    Ok(LlmUsageAgg {
        calls: row.calls,
        prompt_tokens: row.prompt,
        completion_tokens: row.completion,
        cached_tokens: row.cached,
        reasoning_tokens: row.reasoning,
        calls_without_usage: row.without,
        failed_calls: row.failed,
        cost_usd: row.cost,
        cost_is_estimate: row.estimate_max.unwrap_or(1) == 1,
    })
}

#[derive(Debug, Clone, serde::Serialize, sqlx::FromRow)]
pub struct ModelUsage {
    pub model: String,
    pub calls: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
}

pub async fn usage_by_model(db: &Db, run_id: &str) -> Result<Vec<ModelUsage>> {
    Ok(sqlx::query_as(
        "SELECT model, count(*) AS calls, COALESCE(sum(prompt_tokens), 0) AS prompt_tokens, COALESCE(sum(completion_tokens), 0) AS completion_tokens FROM llm_calls WHERE run_id = ? GROUP BY model ORDER BY calls DESC",
    )
    .bind(run_id)
    .fetch_all(db.pool())
    .await?)
}

/// `purpose` → calls for one task (used to reconcile per-task budgets).
pub async fn task_llm_calls(db: &Db, task_id: &str) -> Result<i64> {
    let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM llm_calls WHERE task_id = ?").bind(task_id).fetch_one(db.pool()).await?;
    Ok(n)
}

pub async fn prune_before(db: &Db, before: &str) -> Result<u64> {
    let r = sqlx::query("DELETE FROM llm_calls WHERE created_at < ?").bind(before).execute(db.pool()).await?;
    Ok(r.rows_affected())
}
