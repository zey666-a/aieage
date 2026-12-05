//! Communication between agents: the append-only `events` log (inbox
//! delivery, idempotent by key) and the `clues` blackboard.
//!
//! The tables are the source of truth. In-process channels only wake readers;
//! anything lost in transit is recovered from here.

use anyhow::Result;
use serde_json::Value;

use crate::models::{ClueRow, EventRow};
use crate::{j, Db};

pub mod event_kind {
    pub const CLUE_DISCOVERED: &str = "clue_discovered";
    pub const EVIDENCE_FOUND: &str = "evidence_found";
    pub const VERIFICATION_REQUESTED: &str = "verification_requested";
    pub const VERIFICATION_COMPLETED: &str = "verification_completed";
    pub const CONFLICT_DETECTED: &str = "conflict_detected";
    pub const TASK_DELEGATED: &str = "task_delegated";
    pub const TASK_REJECTED: &str = "task_rejected";
    pub const STRATEGY_CORRECTED: &str = "strategy_corrected";
    pub const RECOVERY_SUCCEEDED: &str = "recovery_succeeded";
    pub const RECOVERY_FAILED: &str = "recovery_failed";
    pub const TASK_TERMINATED: &str = "task_terminated";
    pub const TASK_COMPLETED: &str = "task_completed";
}

pub struct NewEvent<'a> {
    pub id: &'a str,
    pub kind: &'a str,
    pub run_id: &'a str,
    pub sender_task_id: Option<&'a str>,
    /// Direct message: the receiving task's inbox.
    pub target_task_id: Option<&'a str>,
    /// Blackboard topic for subscribers (`offer:<key>`, `product:<name>`).
    pub topic: Option<&'a str>,
    pub ref_type: Option<&'a str>,
    pub ref_id: Option<&'a str>,
    pub root_task_id: Option<&'a str>,
    pub idempotency_key: &'a str,
    pub payload: &'a Value,
}

/// Appends an event. Returns `false` when the idempotency key was already
/// used — the event is then a duplicate and is not written again.
pub async fn publish(db: &Db, e: &NewEvent<'_>) -> Result<bool> {
    let r = sqlx::query(
        "INSERT OR IGNORE INTO events (id, kind, run_id, sender_task_id, target_task_id, topic, ref_type, ref_id, root_task_id, idempotency_key, payload, delivered, created_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?)",
    )
    .bind(e.id)
    .bind(e.kind)
    .bind(e.run_id)
    .bind(e.sender_task_id)
    .bind(e.target_task_id)
    .bind(e.topic)
    .bind(e.ref_type)
    .bind(e.ref_id)
    .bind(e.root_task_id)
    .bind(e.idempotency_key)
    .bind(j(e.payload))
    .bind(crate::now_sql())
    .execute(db.pool())
    .await?;
    Ok(r.rows_affected() > 0)
}

/// Undelivered direct messages of a task, oldest first. Callers mark them
/// delivered after the model has seen them ([`mark_delivered`]).
pub async fn inbox(db: &Db, target_task_id: &str, limit: i64) -> Result<Vec<EventRow>> {
    Ok(sqlx::query_as("SELECT * FROM events WHERE target_task_id = ? AND delivered = 0 ORDER BY created_at LIMIT ?")
        .bind(target_task_id)
        .bind(limit)
        .fetch_all(db.pool())
        .await?)
}

pub async fn mark_delivered(db: &Db, ids: &[String]) -> Result<u64> {
    let mut n = 0;
    for id in ids {
        let r = sqlx::query("UPDATE events SET delivered = 1 WHERE id = ? AND delivered = 0").bind(id).execute(db.pool()).await?;
        n += r.rows_affected();
    }
    Ok(n)
}

/// Events on a topic for a run (e.g. everything known about one offer).
pub async fn topic(db: &Db, run_id: &str, topic: &str, limit: i64) -> Result<Vec<EventRow>> {
    Ok(sqlx::query_as("SELECT * FROM events WHERE run_id = ? AND topic = ? ORDER BY created_at LIMIT ?").bind(run_id).bind(topic).bind(limit).fetch_all(db.pool()).await?)
}

pub async fn events_ref(db: &Db, run_id: &str, ref_type: &str, ref_id: &str) -> Result<Vec<EventRow>> {
    Ok(sqlx::query_as("SELECT * FROM events WHERE run_id = ? AND ref_type = ? AND ref_id = ? ORDER BY created_at")
        .bind(run_id)
        .bind(ref_type)
        .bind(ref_id)
        .fetch_all(db.pool())
        .await?)
}

/// Newest events of a run, for the public activity feed. Payloads are not
/// exposed by the API — only kinds and references.
pub async fn events_run(db: &Db, run_id: &str, limit: i64) -> Result<Vec<EventRow>> {
    Ok(sqlx::query_as("SELECT * FROM events WHERE run_id = ? ORDER BY created_at DESC LIMIT ?").bind(run_id).bind(limit).fetch_all(db.pool()).await?)
}

/// Events created after `after_id` (ids sort by time) — the SSE tail.
pub async fn events_after(db: &Db, run_id: &str, after: &str, limit: i64) -> Result<Vec<EventRow>> {
    Ok(sqlx::query_as("SELECT * FROM events WHERE run_id = ? AND created_at > ? ORDER BY created_at LIMIT ?")
        .bind(run_id)
        .bind(after)
        .bind(limit)
        .fetch_all(db.pool())
        .await?)
}

pub async fn events_prune(db: &Db, before: &str) -> Result<u64> {
    let r = sqlx::query("DELETE FROM events WHERE created_at < ?").bind(before).execute(db.pool()).await?;
    Ok(r.rows_affected())
}

// ---------------------------------------------------------------------------
// Clues (blackboard)
// ---------------------------------------------------------------------------

pub mod clue_status {
    /// Published, no task has picked it up yet.
    pub const OPEN: &str = "open";
    /// A derived task exists for it.
    pub const TASK_CREATED: &str = "task_created";
    /// Attached to an already running task as a subscriber.
    pub const ATTACHED: &str = "attached";
    /// Turned into (or merged with) an offer.
    pub const RESOLVED: &str = "resolved";
    /// Explored and found to be nothing actionable.
    pub const DISMISSED: &str = "dismissed";
    /// No budget/time left in this run; carried to the next one.
    pub const DEFERRED: &str = "deferred";
}

pub struct NewClue<'a> {
    pub id: &'a str,
    /// `hash(normalised product + benefit + time window + region)`.
    pub clue_key: &'a str,
    pub run_id: &'a str,
    pub root_task_id: &'a str,
    pub product: &'a str,
    pub suspected_benefit: &'a str,
    pub origin_evidence_id: &'a str,
    pub trigger_excerpt: &'a str,
    pub proposed_next_step: Option<&'a str>,
    pub reason: Option<&'a str>,
    pub known_time: Option<&'a str>,
    pub known_region: Option<&'a str>,
    pub priority: i64,
    pub depth: i64,
    pub task_id: &'a str,
}

/// Publishes a clue. Returns `false` when the same clue key already exists in
/// this run: repeated clues never create repeated work.
pub async fn clue_insert(db: &Db, c: &NewClue<'_>) -> Result<bool> {
    let now = crate::now_sql();
    let r = sqlx::query(
        "INSERT OR IGNORE INTO clues (id, clue_key, run_id, root_task_id, product, suspected_benefit, origin_evidence_id, trigger_excerpt, proposed_next_step, reason, known_time, known_region, priority, status, depth, task_id, task_created, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'open', ?, ?, 0, ?, ?)",
    )
    .bind(c.id)
    .bind(c.clue_key)
    .bind(c.run_id)
    .bind(c.root_task_id)
    .bind(c.product)
    .bind(c.suspected_benefit)
    .bind(c.origin_evidence_id)
    .bind(&c.trigger_excerpt.chars().take(400).collect::<String>())
    .bind(c.proposed_next_step)
    .bind(c.reason)
    .bind(c.known_time)
    .bind(c.known_region)
    .bind(c.priority)
    .bind(c.depth)
    .bind(c.task_id)
    .bind(&now)
    .bind(&now)
    .execute(db.pool())
    .await?;
    Ok(r.rows_affected() > 0)
}

pub async fn clue_get(db: &Db, id: &str) -> Result<Option<ClueRow>> {
    Ok(sqlx::query_as("SELECT * FROM clues WHERE id = ?").bind(id).fetch_optional(db.pool()).await?)
}

pub async fn clue_find(db: &Db, run_id: &str, clue_key: &str) -> Result<Option<ClueRow>> {
    Ok(sqlx::query_as("SELECT * FROM clues WHERE run_id = ? AND clue_key = ? ORDER BY created_at LIMIT 1").bind(run_id).bind(clue_key).fetch_optional(db.pool()).await?)
}

pub async fn clue_set_status(db: &Db, id: &str, status: &str, note: Option<&str>, task_id: Option<&str>, task_created: Option<bool>) -> Result<()> {
    sqlx::query("UPDATE clues SET status = ?, note = COALESCE(?, note), task_id = COALESCE(?, task_id), task_created = COALESCE(?, task_created), updated_at = ? WHERE id = ?")
        .bind(status)
        .bind(note)
        .bind(task_id)
        .bind(task_created)
        .bind(crate::now_sql())
        .bind(id)
        .execute(db.pool())
        .await?;
    Ok(())
}

pub async fn clues_run(db: &Db, run_id: &str, status: Option<&str>) -> Result<Vec<ClueRow>> {
    Ok(sqlx::query_as("SELECT * FROM clues WHERE run_id = ? AND (? IS NULL OR status = ?) ORDER BY priority, created_at")
        .bind(run_id)
        .bind(status)
        .bind(status)
        .fetch_all(db.pool())
        .await?)
}

/// Clues left open or deferred by earlier runs: the first thing the next
/// run's Orchestrator looks at.
pub async fn clues_carried_over(db: &Db, before_run_created_at: &str, limit: i64) -> Result<Vec<ClueRow>> {
    Ok(sqlx::query_as(
        "SELECT * FROM clues WHERE status IN ('open', 'deferred') AND run_id IN (SELECT id FROM runs WHERE created_at < ?) ORDER BY priority, created_at LIMIT ?",
    )
    .bind(before_run_created_at)
    .bind(limit)
    .fetch_all(db.pool())
    .await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repo::runs::{self, NewRun};
    use serde_json::json;

    async fn seed_run(db: &Db) {
        runs::run_create(
            db,
            &NewRun { id: "run-1", run_type: runs::run_type::DAILY, report_date: "2026-12-05", started_at: "2026-12-05T01:00:00.000Z", collect_deadline: None, send_mail: false, budget: &json!({}), config_snapshot: &json!({}) },
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn events_are_idempotent_and_inboxes_are_per_task() {
        let db = Db::open_memory().await.unwrap();
        seed_run(&db).await;
        static PAYLOAD: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| json!({"offer_key": "k1", "evidence_ids": ["ev-1"]}));
        let e = |id: &'static str, target: &'static str, key: &'static str| NewEvent {
            id,
            kind: event_kind::VERIFICATION_REQUESTED,
            run_id: "run-1",
            sender_task_id: Some("task-a"),
            target_task_id: Some(target),
            topic: Some("offer:k1"),
            ref_type: Some("offer"),
            ref_id: Some("k1"),
            root_task_id: Some("task-a"),
            idempotency_key: key,
            payload: &PAYLOAD,
        };
        assert!(publish(&db, &e("ev-1", "task-b", "req-1")).await.unwrap());
        assert!(!publish(&db, &e("ev-1-dup", "task-b", "req-1")).await.unwrap(), "an idempotency key is used once");
        assert!(publish(&db, &e("ev-2", "task-c", "req-2")).await.unwrap());

        let inbox_b = inbox(&db, "task-b", 10).await.unwrap();
        assert_eq!(inbox_b.len(), 1);
        let payload: Value = serde_json::from_str(&inbox_b[0].payload).unwrap();
        assert_eq!(payload["offer_key"], "k1");
        assert!(inbox(&db, "nobody", 10).await.unwrap().is_empty());
        assert_eq!(mark_delivered(&db, &["ev-1".to_string()]).await.unwrap(), 1);
        assert!(inbox(&db, "task-b", 10).await.unwrap().is_empty());
        assert_eq!(mark_delivered(&db, &["ev-1".to_string()]).await.unwrap(), 0);

        assert_eq!(topic(&db, "run-1", "offer:k1", 10).await.unwrap().len(), 2);
        assert_eq!(events_ref(&db, "run-1", "offer", "k1").await.unwrap().len(), 2);
        assert_eq!(events_after(&db, "run-1", "1970-01-01T00:00:00.000Z", 10).await.unwrap().len(), 2);
        assert_eq!(events_run(&db, "run-1", 10).await.unwrap()[0].id, "ev-2");
    }

    #[tokio::test]
    async fn repeated_clues_do_not_create_repeated_work() {
        let db = Db::open_memory().await.unwrap();
        seed_run(&db).await;
        let clue = |id: &'static str| NewClue {
            id,
            clue_key: "ck-1",
            run_id: "run-1",
            root_task_id: "task-a",
            product: "Qoder",
            suspected_benefit: "签到送积分",
            origin_evidence_id: "ev-1",
            trigger_excerpt: "每日签到可领取 100 积分",
            proposed_next_step: Some("核对官网活动页"),
            reason: Some("第三方转载，需官方确认"),
            known_time: None,
            known_region: Some("cn"),
            priority: 10,
            depth: 1,
            task_id: "task-a",
        };
        assert!(clue_insert(&db, &clue("clue-1")).await.unwrap());
        assert!(!clue_insert(&db, &clue("clue-dup")).await.unwrap());
        assert_eq!(clues_run(&db, "run-1", Some(clue_status::OPEN)).await.unwrap().len(), 1);
        assert_eq!(clue_find(&db, "run-1", "ck-1").await.unwrap().unwrap().id, "clue-1");
        clue_set_status(&db, "clue-1", clue_status::TASK_CREATED, Some("explore task t-9"), Some("t-9"), Some(true)).await.unwrap();
        let c = clue_get(&db, "clue-1").await.unwrap().unwrap();
        assert_eq!(c.status, clue_status::TASK_CREATED);
        assert_eq!(c.task_id, "t-9");
        assert!(c.task_created);
        assert!(clues_carried_over(&db, "2999-01-01T00:00:00.000Z", 10).await.unwrap().is_empty(), "task_created clues are not carried over");
    }
}
