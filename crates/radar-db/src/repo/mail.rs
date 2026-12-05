//! Mail settings (protected) and the idempotent delivery queue.

use anyhow::{Context, Result};

use crate::models::{DeliveryRow, RecipientRow};
use crate::{now_sql, Db};

// ---------------------------------------------------------------------------
// Recipients
// ---------------------------------------------------------------------------

pub async fn recipients_list(db: &Db) -> Result<Vec<RecipientRow>> {
    Ok(sqlx::query_as("SELECT * FROM recipients ORDER BY created_at, id").fetch_all(db.pool()).await?)
}

pub async fn recipients_list_enabled(db: &Db) -> Result<Vec<RecipientRow>> {
    Ok(sqlx::query_as("SELECT * FROM recipients WHERE enabled = 1 ORDER BY created_at, id").fetch_all(db.pool()).await?)
}

pub async fn recipient_get(db: &Db, id: &str) -> Result<Option<RecipientRow>> {
    Ok(sqlx::query_as("SELECT * FROM recipients WHERE id = ?").bind(id).fetch_optional(db.pool()).await?)
}

pub async fn recipient_insert(db: &Db, id: &str, email: &str, enabled: bool) -> Result<RecipientRow> {
    let now = now_sql();
    sqlx::query("INSERT INTO recipients (id, email, enabled, created_at, updated_at) VALUES (?, ?, ?, ?, ?)")
        .bind(id).bind(email).bind(enabled).bind(&now).bind(&now).execute(db.pool()).await
        .context("duplicate recipient")?;
    recipient_get(db, id).await?.context("recipient vanished")
}

pub async fn recipient_update(db: &Db, id: &str, email: Option<&str>, enabled: Option<bool>) -> Result<RecipientRow> {
    let now = now_sql();
    sqlx::query("UPDATE recipients SET email = COALESCE(?, email), enabled = COALESCE(?, enabled), updated_at = ? WHERE id = ?")
        .bind(email).bind(enabled).bind(&now).bind(id).execute(db.pool()).await?;
    recipient_get(db, id).await?.context("recipient not found")
}

pub async fn recipient_delete(db: &Db, id: &str) -> Result<bool> {
    let r = sqlx::query("DELETE FROM recipients WHERE id = ?").bind(id).execute(db.pool()).await?;
    Ok(r.rows_affected() > 0)
}

// ---------------------------------------------------------------------------
// Deliveries
// ---------------------------------------------------------------------------

pub mod delivery_status {
    pub const PENDING: &str = "pending";
    pub const SENDING: &str = "sending";
    pub const SENT: &str = "sent";
    pub const FAILED: &str = "failed";
    pub const UNCERTAIN: &str = "uncertain";
    pub const SKIPPED: &str = "skipped";
}

pub struct NewDelivery<'a> {
    pub kind: &'a str,
    pub report_id: Option<&'a str>,
    pub recipient_id: Option<&'a str>,
    pub recipient_email: &'a str,
    pub status: &'a str,
    pub skip_reason: Option<&'a str>,
    pub next_attempt_at: Option<&'a str>,
}

/// Inserts one delivery; an identical `(kind, report_id, recipient_email)`
/// already present is left untouched (returns `false`), so restarts and
/// retries never create duplicate e-mails.
pub async fn delivery_insert(conn: &mut sqlx::SqliteConnection, d: &NewDelivery<'_>) -> Result<bool> {
    let now = now_sql();
    let r = sqlx::query(
        "INSERT OR IGNORE INTO deliveries (id, kind, report_id, recipient_id, recipient_email, status, skip_reason, attempts, next_attempt_at, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, 0, ?, ?, ?)",
    )
    .bind(radar_core::ids::new_id("dlv"))
    .bind(d.kind)
    .bind(d.report_id)
    .bind(d.recipient_id)
    .bind(d.recipient_email)
    .bind(d.status)
    .bind(d.skip_reason)
    .bind(d.next_attempt_at)
    .bind(&now)
    .bind(&now)
    .execute(conn)
    .await?;
    Ok(r.rows_affected() > 0)
}

pub async fn delivery_get(db: &Db, id: &str) -> Result<Option<DeliveryRow>> {
    Ok(sqlx::query_as("SELECT * FROM deliveries WHERE id = ?").bind(id).fetch_optional(db.pool()).await?)
}

pub async fn deliveries_due(db: &Db, now: &str, limit: i64) -> Result<Vec<DeliveryRow>> {
    Ok(sqlx::query_as("SELECT * FROM deliveries WHERE status IN ('pending', 'failed') AND next_attempt_at IS NOT NULL AND next_attempt_at <= ? ORDER BY next_attempt_at LIMIT ?")
        .bind(now).bind(limit).fetch_all(db.pool()).await?)
}

pub async fn delivery_update(db: &Db, id: &str, status: &str, attempts: i64, next_attempt_at: Option<&str>, last_error: Option<&str>, sent_at: Option<&str>) -> Result<()> {
    let now = now_sql();
    sqlx::query("UPDATE deliveries SET status = ?, attempts = ?, next_attempt_at = ?, last_error = ?, sent_at = COALESCE(?, sent_at), updated_at = ? WHERE id = ?")
        .bind(status).bind(attempts).bind(next_attempt_at).bind(last_error).bind(sent_at).bind(&now).bind(id)
        .execute(db.pool()).await?;
    Ok(())
}

/// Marks rows stuck in `sending` (process died mid-send) as `uncertain`:
/// whether the server accepted the message is unknown, so they are never
/// retried automatically.
pub async fn deliveries_recover_sending(db: &Db) -> Result<u64> {
    let now = now_sql();
    let r = sqlx::query("UPDATE deliveries SET status = 'uncertain', last_error = 'interrupted while sending; delivery state unknown', updated_at = ? WHERE status = 'sending'")
        .bind(&now).execute(db.pool()).await?;
    Ok(r.rows_affected())
}

pub async fn deliveries_for_report(db: &Db, report_id: &str, page: i64, page_size: i64) -> Result<(Vec<DeliveryRow>, i64)> {
    let (total,): (i64,) = sqlx::query_as("SELECT count(*) FROM deliveries WHERE report_id = ?").bind(report_id).fetch_one(db.pool()).await?;
    let rows: Vec<DeliveryRow> = sqlx::query_as("SELECT * FROM deliveries WHERE report_id = ? ORDER BY created_at LIMIT ? OFFSET ?")
        .bind(report_id).bind(page_size.clamp(1, 200)).bind((page.max(1) - 1) * page_size).fetch_all(db.pool()).await?;
    Ok((rows, total))
}

pub async fn deliveries_list(db: &Db, page: i64, page_size: i64) -> Result<(Vec<DeliveryRow>, i64)> {
    let (total,): (i64,) = sqlx::query_as("SELECT count(*) FROM deliveries").fetch_one(db.pool()).await?;
    let rows: Vec<DeliveryRow> = sqlx::query_as("SELECT * FROM deliveries ORDER BY created_at DESC LIMIT ? OFFSET ?")
        .bind(page_size.clamp(1, 200)).bind((page.max(1) - 1) * page_size).fetch_all(db.pool()).await?;
    Ok((rows, total))
}

/// Overall mail state of a report without exposing recipients.
pub async fn report_mail_status(db: &Db, report_id: &str) -> Result<Option<(String, Option<String>, Option<String>)>> {
    let rows: Vec<(String, i64)> = sqlx::query_as("SELECT status, count(*) FROM deliveries WHERE report_id = ? AND kind = 'report' GROUP BY status")
        .bind(report_id).fetch_all(db.pool()).await?;
    if rows.is_empty() {
        return Ok(None);
    }
    let get = |s: &str| rows.iter().find(|(k, _)| k == s).map(|(_, n)| *n).unwrap_or(0);
    let (sent, pending, failed, uncertain, skipped) = (get("sent"), get("pending") + get("sending"), get("failed"), get("uncertain"), get("skipped"));
    let status = if sent > 0 && pending == 0 && failed == 0 && uncertain == 0 {
        "sent"
    } else if sent > 0 {
        "partial"
    } else if skipped > 0 && pending == 0 && failed == 0 && uncertain == 0 {
        "skipped"
    } else if uncertain > 0 {
        "uncertain"
    } else if pending > 0 {
        "pending"
    } else {
        "failed"
    };
    let last: (Option<String>,) = sqlx::query_as("SELECT MAX(updated_at) FROM deliveries WHERE report_id = ?").bind(report_id).fetch_one(db.pool()).await?;
    Ok(Some((status.to_string(), None, last.0)))
}
