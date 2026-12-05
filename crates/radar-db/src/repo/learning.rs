//! Learning and self-correction: `strategy_memory` (what worked for a
//! source, with the evidence it worked on) and `config_changes` (proposals by
//! agents, their limited test, and who applied or rolled them back).

use anyhow::Result;

use crate::models::{ConfigChangeRow, StrategyMemoryRow};
use crate::{now_sql, Db};

pub mod strategy_state {
    /// Produced new usable material under the recorded evidence.
    pub const VERIFIED_EFFECTIVE: &str = "verified_effective";
    pub const FAILED: &str = "failed";
    /// Not confirmed recently; try again once before trusting it.
    pub const EXPIRED: &str = "expired";
}

pub struct NewStrategy<'a> {
    pub id: &'a str,
    /// `source` | `adapter` | `product` | `global`
    pub scope: &'a str,
    pub scope_id: Option<&'a str>,
    /// e.g. `entry_url`, `strategy`, `parse_rule`, `query`
    pub kind: &'a str,
    pub content: &'a str,
    pub evidence: Option<&'a str>,
    pub run_id: Option<&'a str>,
    pub expires_at: Option<&'a str>,
}

/// Records a strategy. A later record for the same `(scope, scope_id, kind,
/// content)` supersedes the earlier one instead of accumulating duplicates.
pub async fn strategy_upsert(db: &Db, s: &NewStrategy<'_>) -> Result<()> {
    let now = now_sql();
    let mut tx = db.write().await?;
    let updated = sqlx::query("UPDATE strategy_memory SET state = 'verified_effective', evidence = COALESCE(?, evidence), run_id = COALESCE(?, run_id), expires_at = ?, updated_at = ? WHERE scope = ? AND scope_id IS ? AND kind = ? AND content = ?")
        .bind(s.evidence)
        .bind(s.run_id)
        .bind(s.expires_at)
        .bind(&now)
        .bind(s.scope)
        .bind(s.scope_id)
        .bind(s.kind)
        .bind(s.content)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if updated == 0 {
        sqlx::query(
            "INSERT INTO strategy_memory (id, scope, scope_id, kind, content, state, evidence, run_id, success_count, fail_count, expires_at, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, 'verified_effective', ?, ?, 0, 0, ?, ?, ?)",
        )
        .bind(s.id)
        .bind(s.scope)
        .bind(s.scope_id)
        .bind(s.kind)
        .bind(s.content)
        .bind(s.evidence)
        .bind(s.run_id)
        .bind(s.expires_at)
        .bind(&now)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Strategies a task should be told about before it starts.
pub async fn strategies_for(db: &Db, scope: &str, scope_id: Option<&str>, now: &str) -> Result<Vec<StrategyMemoryRow>> {
    let rows: Vec<StrategyMemoryRow> = sqlx::query_as(
        "SELECT * FROM strategy_memory WHERE scope = ? AND scope_id IS ? AND state = 'verified_effective' AND (expires_at IS NULL OR expires_at > ?) ORDER BY success_count DESC, updated_at DESC",
    )
    .bind(scope)
    .bind(scope_id)
    .bind(now)
    .fetch_all(db.pool())
    .await?;
    Ok(rows)
}

/// Global strategies (e.g. "search engine X works for product news") apply to
/// every task.
pub async fn strategies_global(db: &Db, now: &str) -> Result<Vec<StrategyMemoryRow>> {
    strategies_for(db, "global", None, now).await
}

/// `success = false` lowers the record: three failures in a row mark it
/// `failed` so agents stop being handed a strategy that no longer works.
pub async fn strategy_record_outcome(db: &Db, id: &str, success: bool) -> Result<String> {
    let state = if success { strategy_state::VERIFIED_EFFECTIVE } else { strategy_state::FAILED };
    sqlx::query("UPDATE strategy_memory SET success_count = success_count + ?, fail_count = fail_count + ?, state = ?, updated_at = ? WHERE id = ?")
        .bind(i64::from(success))
        .bind(i64::from(!success))
        .bind(&state)
        .bind(now_sql())
        .bind(id)
        .execute(db.pool())
        .await?;
    Ok(state.to_string())
}

pub async fn strategy_get(db: &Db, id: &str) -> Result<Option<StrategyMemoryRow>> {
    Ok(sqlx::query_as("SELECT * FROM strategy_memory WHERE id = ?").bind(id).fetch_optional(db.pool()).await?)
}

/// Drops strategies that have been failing for a month; everything else is
/// kept, including failures, because "this did not work" is also knowledge.
pub async fn strategies_prune(db: &Db) -> Result<u64> {
    let r = sqlx::query(
        "DELETE FROM strategy_memory WHERE state = 'failed' AND fail_count >= 3 AND updated_at < strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-30 days')",
    )
    .execute(db.pool())
    .await?;
    Ok(r.rows_affected())
}

// ---------------------------------------------------------------------------
// Config changes
// ---------------------------------------------------------------------------

pub mod change_status {
    /// L4 suggestion for a maintainer; never applied by the system.
    pub const PROPOSAL: &str = "proposal";
    /// Backed up, being tested with a limited fetch.
    pub const TESTING: &str = "testing";
    pub const APPLIED: &str = "applied";
    pub const ROLLED_BACK: &str = "rolled_back";
    pub const REJECTED: &str = "rejected";
}

pub struct NewConfigChange<'a> {
    pub id: &'a str,
    /// `source` | `system`
    pub target_type: &'a str,
    pub target_id: &'a str,
    pub field: &'a str,
    pub old_value: Option<&'a str>,
    pub new_value: &'a str,
    pub reason: &'a str,
    pub status: &'a str,
    pub evidence: Option<&'a str>,
    pub proposed_by: &'a str,
    pub run_id: Option<&'a str>,
}

pub async fn change_insert(db: &Db, c: &NewConfigChange<'_>) -> Result<()> {
    sqlx::query(
        "INSERT INTO config_changes (id, target_type, target_id, field, old_value, new_value, reason, status, evidence, proposed_by, run_id, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(c.id)
    .bind(c.target_type)
    .bind(c.target_id)
    .bind(c.field)
    .bind(c.old_value)
    .bind(c.new_value)
    .bind(c.reason)
    .bind(c.status)
    .bind(c.evidence)
    .bind(c.proposed_by)
    .bind(c.run_id)
    .bind(now_sql())
    .execute(db.pool())
    .await?;
    Ok(())
}

pub async fn change_get(db: &Db, id: &str) -> Result<Option<ConfigChangeRow>> {
    Ok(sqlx::query_as("SELECT * FROM config_changes WHERE id = ?").bind(id).fetch_optional(db.pool()).await?)
}

pub async fn change_list(db: &Db, status: Option<&str>, limit: i64) -> Result<Vec<ConfigChangeRow>> {
    Ok(sqlx::query_as("SELECT * FROM config_changes WHERE (? IS NULL OR status = ?) ORDER BY created_at DESC LIMIT ?")
        .bind(status)
        .bind(status)
        .bind(limit)
        .fetch_all(db.pool())
        .await?)
}

/// Changes that wait for a human decision.
pub async fn change_pending(db: &Db) -> Result<Vec<ConfigChangeRow>> {
    change_list(db, Some(change_status::PROPOSAL), 200).await
}

pub async fn change_set_status(db: &Db, id: &str, status: &str, test_result: Option<&str>, version: Option<i64>, decided_by: Option<&str>) -> Result<()> {
    let now = now_sql();
    let (applied, rolled_back) = match status {
        change_status::APPLIED => (Some(now.as_str()), None),
        change_status::ROLLED_BACK => (None, Some(now.as_str())),
        _ => (None, None),
    };
    sqlx::query("UPDATE config_changes SET status = ?, test_result = COALESCE(?, test_result), version = COALESCE(?, version), applied_at = COALESCE(?, applied_at), rolled_back_at = COALESCE(?, rolled_back_at), decided_by = COALESCE(?, decided_by) WHERE id = ?")
        .bind(status)
        .bind(test_result)
        .bind(version)
        .bind(applied)
        .bind(rolled_back)
        .bind(decided_by)
        .bind(id)
        .execute(db.pool())
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn strategy_memory_supersedes_and_decays() {
        let db = Db::open_memory().await.unwrap();
        let now = "2026-12-05T01:00:00.000Z";
        strategy_upsert(&db, &NewStrategy { id: "s1", scope: "source", scope_id: Some("SRC-1"), kind: "entry_url", content: "https://a.example/feed", evidence: Some("ev-1"), run_id: Some("run-1"), expires_at: Some("2027-01-01T00:00:00.000Z") }).await.unwrap();
        strategy_upsert(&db, &NewStrategy { id: "s1-again", scope: "source", scope_id: Some("SRC-1"), kind: "entry_url", content: "https://a.example/feed", evidence: Some("ev-2"), run_id: Some("run-2"), expires_at: Some("2027-01-01T00:00:00.000Z") }).await.unwrap();
        strategy_upsert(&db, &NewStrategy { id: "s2", scope: "source", scope_id: Some("SRC-1"), kind: "query", content: "qoder 积分 活动", evidence: None, run_id: None, expires_at: None }).await.unwrap();
        strategy_upsert(&db, &NewStrategy { id: "g1", scope: "global", scope_id: None, kind: "search", content: "官方公告优先用站内 changelog", evidence: None, run_id: None, expires_at: None }).await.unwrap();

        let list = strategies_for(&db, "source", Some("SRC-1"), now).await.unwrap();
        assert_eq!(list.len(), 2, "the same strategy is updated, not duplicated");
        assert_eq!(list.iter().find(|s| s.kind == "entry_url").unwrap().id, "s1");
        assert_eq!(list.iter().find(|s| s.kind == "entry_url").unwrap().evidence.as_deref(), Some("ev-2"));
        assert_eq!(strategies_global(&db, now).await.unwrap().len(), 1);
        assert!(strategies_for(&db, "source", Some("SRC-2"), now).await.unwrap().is_empty());

        assert_eq!(strategy_record_outcome(&db, "s2", true).await.unwrap(), strategy_state::VERIFIED_EFFECTIVE);
        assert_eq!(strategy_record_outcome(&db, "s2", false).await.unwrap(), strategy_state::FAILED);
        assert_eq!(strategy_record_outcome(&db, "s2", true).await.unwrap(), strategy_state::VERIFIED_EFFECTIVE);
        let s = strategy_get(&db, "s2").await.unwrap().unwrap();
        assert_eq!((s.success_count, s.fail_count), (2, 1));
        // Expired strategies are no longer handed out.
        assert!(strategies_for(&db, "source", Some("SRC-1"), "2028-01-01T00:00:00.000Z").await.unwrap().iter().all(|s| s.kind != "entry_url"));
    }

    #[tokio::test]
    async fn config_changes_track_test_apply_rollback() {
        let db = Db::open_memory().await.unwrap();
        change_insert(&db, &NewConfigChange { id: "c1", target_type: "source", target_id: "SRC-1", field: "target_url", old_value: Some("https://old.example/"), new_value: "https://new.example/feed", reason: "old entry returned 404", status: change_status::TESTING, evidence: Some("ev-1"), proposed_by: "task-1", run_id: Some("run-1") }).await.unwrap();
        change_insert(&db, &NewConfigChange { id: "c2", target_type: "system", target_id: "-", field: "MAX_AGENT_STEPS", old_value: None, new_value: "40", reason: "sources keep hitting the step limit", status: change_status::PROPOSAL, evidence: None, proposed_by: "task-2", run_id: Some("run-1") }).await.unwrap();

        assert_eq!(change_pending(&db).await.unwrap().len(), 1, "L4 suggestions wait for a maintainer");
        change_set_status(&db, "c1", change_status::APPLIED, Some("fetch ok, 12 readable items"), Some(3), Some("program")).await.unwrap();
        let c = change_get(&db, "c1").await.unwrap().unwrap();
        assert_eq!((c.status.as_str(), c.version, c.applied_at.is_some(), c.decided_by.as_deref()), (change_status::APPLIED, Some(3), true, Some("program")));
        // Rollback keeps the record of what was tried.
        change_set_status(&db, "c1", change_status::ROLLED_BACK, None, None, Some("admin")).await.unwrap();
        let c = change_get(&db, "c1").await.unwrap().unwrap();
        assert!(c.rolled_back_at.is_some() && c.applied_at.is_some());
        assert_eq!(c.test_result.as_deref(), Some("fetch ok, 12 readable items"));
        assert_eq!(change_list(&db, Some(change_status::PROPOSAL), 10).await.unwrap().len(), 1);
        assert_eq!(change_list(&db, None, 10).await.unwrap().len(), 2);
    }
}
