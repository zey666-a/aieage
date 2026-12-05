//! Admin authentication support: sessions, login throttling and the audit
//! trail. Session tokens are stored only as SHA-256 hashes.

use anyhow::Result;

use crate::models::{AdminSessionRow, AuditRow};
use crate::{now_sql, Db};

pub async fn session_create(db: &Db, id: &str, token_hash: &str, expires_at: &str, ip: Option<&str>, user_agent: Option<&str>) -> Result<()> {
    let now = now_sql();
    sqlx::query("INSERT INTO admin_sessions (id, token_hash, created_at, expires_at, last_seen_at, revoked, ip, user_agent) VALUES (?, ?, ?, ?, ?, 0, ?, ?)")
        .bind(id).bind(token_hash).bind(&now).bind(expires_at).bind(&now).bind(ip).bind(user_agent)
        .execute(db.pool()).await?;
    Ok(())
}

pub async fn session_by_hash(db: &Db, token_hash: &str) -> Result<Option<AdminSessionRow>> {
    let row: Option<AdminSessionRow> = sqlx::query_as("SELECT * FROM admin_sessions WHERE token_hash = ? AND revoked = 0")
        .bind(token_hash).fetch_optional(db.pool()).await?;
    Ok(row)
}

pub async fn session_touch(db: &Db, id: &str, at: &str) -> Result<()> {
    sqlx::query("UPDATE admin_sessions SET last_seen_at = ? WHERE id = ?").bind(at).bind(id).execute(db.pool()).await?;
    Ok(())
}

pub async fn session_revoke(db: &Db, id: &str) -> Result<()> {
    sqlx::query("UPDATE admin_sessions SET revoked = 1 WHERE id = ?").bind(id).execute(db.pool()).await?;
    Ok(())
}

pub async fn sessions_purge(db: &Db, now: &str) -> Result<u64> {
    let r = sqlx::query("DELETE FROM admin_sessions WHERE expires_at < ? OR revoked = 1").bind(now).execute(db.pool()).await?;
    Ok(r.rows_affected())
}

pub async fn login_record(db: &Db, ip: &str, ok: bool, at: &str) -> Result<()> {
    sqlx::query("INSERT INTO login_attempts (ip, ok, created_at) VALUES (?, ?, ?)").bind(ip).bind(ok).bind(at).execute(db.pool()).await?;
    Ok(())
}

pub async fn login_failures_since(db: &Db, ip: &str, since: &str) -> Result<i64> {
    let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM login_attempts WHERE ip = ? AND ok = 0 AND created_at >= ?")
        .bind(ip).bind(since).fetch_one(db.pool()).await?;
    Ok(n)
}

pub async fn audit(db: &Db, actor: &str, action: &str, target: Option<&str>, detail: Option<&str>, ip: Option<&str>) -> Result<()> {
    sqlx::query("INSERT INTO audit_log (actor, action, target, detail, ip, created_at) VALUES (?, ?, ?, ?, ?, ?)")
        .bind(actor).bind(action).bind(target).bind(detail).bind(ip).bind(now_sql())
        .execute(db.pool()).await?;
    Ok(())
}

pub async fn audit_list(db: &Db, page: i64, page_size: i64) -> Result<(Vec<AuditRow>, i64)> {
    let page = page.max(1);
    let page_size = page_size.clamp(1, 200);
    let (total,): (i64,) = sqlx::query_as("SELECT count(*) FROM audit_log").fetch_one(db.pool()).await?;
    let rows: Vec<AuditRow> = sqlx::query_as("SELECT * FROM audit_log ORDER BY id DESC LIMIT ? OFFSET ?")
        .bind(page_size).bind((page - 1) * page_size).fetch_all(db.pool()).await?;
    Ok((rows, total))
}
