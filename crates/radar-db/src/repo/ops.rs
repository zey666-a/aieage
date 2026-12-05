//! Operational state: settings, daily usage counters, adapter health, schedule
//! fire claims.

use anyhow::Result;
use crate::models::AdapterHealthRow;
use crate::{now_sql, Db};

// ---------------------------------------------------------------------------
// Settings (protected dynamic settings; never exposed anonymously)
// ---------------------------------------------------------------------------

pub mod setting_keys {
    /// `1` once recipient settings have been initialised (from `.env` or UI).
    pub const MAIL_INITIALIZED: &str = "mail_initialized";
    pub const EMAIL_ENABLED: &str = "email_enabled";
}

pub async fn get_setting(db: &Db, key: &str) -> Result<Option<String>> {
    let row: Option<(String,)> = sqlx::query_as("SELECT value FROM settings WHERE key = ?").bind(key).fetch_optional(db.pool()).await?;
    Ok(row.map(|r| r.0))
}

pub async fn set_setting(db: &Db, key: &str, value: &str) -> Result<()> {
    let now = now_sql();
    sqlx::query("INSERT INTO settings (key, value, updated_at) VALUES (?, ?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at")
        .bind(key).bind(value).bind(&now).execute(db.pool()).await?;
    Ok(())
}

/// Sets a value only when the key does not exist yet. Returns `true` if set.
pub async fn set_setting_if_absent(db: &Db, key: &str, value: &str) -> Result<bool> {
    let now = now_sql();
    let r = sqlx::query("INSERT OR IGNORE INTO settings (key, value, updated_at) VALUES (?, ?, ?)").bind(key).bind(value).bind(&now).execute(db.pool()).await?;
    Ok(r.rows_affected() > 0)
}

// ---------------------------------------------------------------------------
// Daily usage (per timezone day)
// ---------------------------------------------------------------------------

pub mod usage_kinds {
    pub const LLM_TOKENS: &str = "llm_tokens";
    pub const LLM_COST_USD: &str = "llm_cost_usd";
    pub const SEARCH_REQUESTS: &str = "search_requests";
    pub const MEDIA_REQUESTS: &str = "media_requests";
    pub const HTTP_REQUESTS: &str = "http_requests";
}

pub async fn usage_get(db: &Db, day: &str, kind: &str) -> Result<f64> {
    let row: Option<(f64,)> = sqlx::query_as("SELECT used FROM daily_usage WHERE day = ? AND kind = ?").bind(day).bind(kind).fetch_optional(db.pool()).await?;
    Ok(row.map(|r| r.0).unwrap_or(0.0))
}

/// Atomically adds `amount` and returns the new total.
pub async fn usage_add(db: &Db, day: &str, kind: &str, amount: f64) -> Result<f64> {
    let now = now_sql();
    let mut tx = db.write().await?;
    sqlx::query("INSERT INTO daily_usage (day, kind, used, updated_at) VALUES (?, ?, ?, ?) ON CONFLICT(day, kind) DO UPDATE SET used = used + excluded.used, updated_at = excluded.updated_at")
        .bind(day).bind(kind).bind(amount).bind(&now).execute(&mut *tx).await?;
    let (used,): (f64,) = sqlx::query_as("SELECT used FROM daily_usage WHERE day = ? AND kind = ?").bind(day).bind(kind).fetch_one(&mut *tx).await?;
    tx.commit().await?;
    Ok(used)
}

// ---------------------------------------------------------------------------
// Adapter / provider health (shared circuit breaker)
// ---------------------------------------------------------------------------

pub async fn health_get(db: &Db, name: &str) -> Result<AdapterHealthRow> {
    let now = now_sql();
    sqlx::query("INSERT OR IGNORE INTO adapter_health (name, state, failures, successes, updated_at) VALUES (?, 'closed', 0, 0, ?)")
        .bind(name).bind(&now).execute(db.pool()).await?;
    let row: AdapterHealthRow = sqlx::query_as("SELECT * FROM adapter_health WHERE name = ?").bind(name).fetch_one(db.pool()).await?;
    Ok(row)
}

pub async fn health_put(db: &Db, row: &AdapterHealthRow) -> Result<()> {
    sqlx::query(
        "INSERT INTO adapter_health (name, state, failures, successes, cooldown_until, last_error_category, last_failure_at, opened_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT(name) DO UPDATE SET state = excluded.state, failures = excluded.failures, successes = excluded.successes, cooldown_until = excluded.cooldown_until, last_error_category = excluded.last_error_category, last_failure_at = excluded.last_failure_at, opened_at = excluded.opened_at, updated_at = excluded.updated_at",
    )
    .bind(&row.name).bind(&row.state).bind(row.failures).bind(row.successes).bind(&row.cooldown_until).bind(&row.last_error_category)
    .bind(&row.last_failure_at).bind(&row.opened_at).bind(&row.updated_at)
    .execute(db.pool()).await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Schedule fire claims (idempotent triggers)
// ---------------------------------------------------------------------------

/// Claims `(job, fire_key)`. Returns `true` when this caller is the first one;
/// later claims of the same key (after a restart, duplicate timer) return
/// `false`, so a time window never triggers twice.
pub async fn fire_claim(db: &Db, job: &str, fire_key: &str, run_id: Option<&str>, at: &str) -> Result<bool> {
    let r = sqlx::query("INSERT OR IGNORE INTO schedule_fires (job, fire_key, run_id, fired_at) VALUES (?, ?, ?, ?)")
        .bind(job).bind(fire_key).bind(run_id).bind(at).execute(db.pool()).await?;
    Ok(r.rows_affected() > 0)
}

pub async fn fire_attach_run(db: &Db, job: &str, fire_key: &str, run_id: &str) -> Result<()> {
    sqlx::query("UPDATE schedule_fires SET run_id = ? WHERE job = ? AND fire_key = ?").bind(run_id).bind(job).bind(fire_key).execute(db.pool()).await?;
    Ok(())
}

pub async fn fire_exists(db: &Db, job: &str, fire_key: &str) -> Result<bool> {
    let row: Option<(i64,)> = sqlx::query_as("SELECT 1 FROM schedule_fires WHERE job = ? AND fire_key = ?").bind(job).bind(fire_key).fetch_optional(db.pool()).await?;
    Ok(row.is_some())
}

pub async fn fire_prune(db: &Db, before: &str) -> Result<u64> {
    let r = sqlx::query("DELETE FROM schedule_fires WHERE fired_at < ?").bind(before).execute(db.pool()).await?;
    Ok(r.rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn settings_are_bootstrap_once_and_usage_is_atomic() {
        let db = Db::open_memory().await.unwrap();
        assert!(set_setting_if_absent(&db, "email_enabled", "true").await.unwrap());
        assert!(!set_setting_if_absent(&db, "email_enabled", "false").await.unwrap());
        assert_eq!(get_setting(&db, "email_enabled").await.unwrap().as_deref(), Some("true"));
        assert_eq!(usage_add(&db, "2026-12-05", "llm_tokens", 10.0).await.unwrap(), 10.0);
        assert_eq!(usage_add(&db, "2026-12-05", "llm_tokens", 5.0).await.unwrap(), 15.0);
        assert!(fire_claim(&db, "collection", "2026-12-05T02:00", None, "now").await.unwrap());
        assert!(!fire_claim(&db, "collection", "2026-12-05T02:00", None, "now").await.unwrap());
        let h = health_get(&db, "search:bing_rss").await.unwrap();
        assert_eq!(h.state, "closed");
    }
}
