//! Briefings (`reports`): immutable snapshots. One report per `(date,
//! version)`; a revision is a new version that supersedes the old one and
//! never rewrites it. Rows are only ever inserted here, apart from the mail
//! status, which is delivery bookkeeping and not report content.

use anyhow::Result;

use crate::models::{ReportRow, RunRow};
use crate::{Db, Tx};

pub struct NewReport<'a> {
    pub id: &'a str,
    pub run_id: Option<&'a str>,
    pub report_date: &'a str,
    pub version: i64,
    pub generated_at: &'a str,
    pub data_cutoff: &'a str,
    pub published_at: &'a str,
    pub is_partial: bool,
    pub supersedes_id: Option<&'a str>,
    /// JSON snapshot: sections, offers as shown, stats, gaps.
    pub snapshot: &'a str,
    pub html: &'a str,
    pub text: &'a str,
    pub content_hash: &'a str,
    /// `(offer_id, offer_version, section, position)` in display order.
    pub offers: &'a [(&'a str, i64, &'a str, i64)],
}

#[derive(Debug)]
pub enum ReportCreateError {
    /// `(report_date, version)` already exists.
    VersionExists,
    Db(anyhow::Error),
}

impl From<sqlx::Error> for ReportCreateError {
    fn from(e: sqlx::Error) -> Self {
        Self::Db(e.into())
    }
}

impl std::fmt::Display for ReportCreateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReportCreateError::VersionExists => write!(f, "this report version already exists"),
            ReportCreateError::Db(e) => write!(f, "{e}"),
        }
    }
}

/// Inserts the report and its offer links in one transaction. Fails with
/// [`ReportCreateError::VersionExists`] when the version is taken, so a
/// retry after a crash cannot publish twice.
pub async fn report_insert(db: &Db, r: &NewReport<'_>) -> Result<(), ReportCreateError> {
    let mut tx = db.write().await.map_err(|e| ReportCreateError::Db(e.into()))?;
    let res = sqlx::query(
        "INSERT INTO reports (id, run_id, report_date, version, generated_at, data_cutoff, published_at, is_partial, supersedes_id, snapshot, html, text, content_hash, mail_status) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'none')",
    )
    .bind(r.id)
    .bind(r.run_id)
    .bind(r.report_date)
    .bind(r.version)
    .bind(r.generated_at)
    .bind(r.data_cutoff)
    .bind(r.published_at)
    .bind(r.is_partial)
    .bind(r.supersedes_id)
    .bind(r.snapshot)
    .bind(r.html)
    .bind(r.text)
    .bind(r.content_hash)
    .execute(&mut *tx)
    .await;
    match res {
        Ok(_) => {}
        Err(sqlx::Error::Database(ref e)) if e.is_unique_violation() => return Err(ReportCreateError::VersionExists),
        Err(e) => return Err(e.into()),
    }
    for (offer_id, offer_version, section, position) in r.offers {
        sqlx::query("INSERT OR IGNORE INTO report_offers (report_id, offer_id, offer_version, section, position) VALUES (?, ?, ?, ?, ?)")
            .bind(r.id)
            .bind(offer_id)
            .bind(offer_version)
            .bind(section)
            .bind(position)
            .execute(&mut *tx)
            .await
            .map_err(|e| ReportCreateError::Db(e.into()))?;
    }
    if let Some(run_id) = r.run_id {
        sqlx::query("UPDATE runs SET report_id = ?, phase = 'delivering' WHERE id = ?")
            .bind(r.id)
            .bind(run_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| ReportCreateError::Db(e.into()))?;
    }
    tx.commit().await.map_err(|e| ReportCreateError::Db(e.into()))?;
    Ok(())
}

pub async fn report_get(db: &Db, id: &str) -> Result<Option<ReportRow>> {
    Ok(sqlx::query_as("SELECT * FROM reports WHERE id = ?").bind(id).fetch_optional(db.pool()).await?)
}

/// The newest version of a date.
pub async fn report_by_date(db: &Db, report_date: &str) -> Result<Option<ReportRow>> {
    Ok(sqlx::query_as("SELECT * FROM reports WHERE report_date = ? ORDER BY version DESC LIMIT 1").bind(report_date).fetch_optional(db.pool()).await?)
}

/// Accepts a report id or a report date.
pub async fn report_by_id_or_date(db: &Db, id_or_date: &str) -> Result<Option<ReportRow>> {
    match report_get(db, id_or_date).await? {
        Some(r) => Ok(Some(r)),
        None => report_by_date(db, id_or_date).await,
    }
}

pub async fn report_latest(db: &Db) -> Result<Option<ReportRow>> {
    Ok(sqlx::query_as("SELECT * FROM reports ORDER BY report_date DESC, version DESC LIMIT 1").fetch_optional(db.pool()).await?)
}

/// The next free version number for a date (1 for the first report).
pub async fn report_next_version(db: &Db, report_date: &str) -> Result<i64> {
    let row: Option<(Option<i64>,)> = sqlx::query_as("SELECT max(version) FROM reports WHERE report_date = ?").bind(report_date).fetch_optional(db.pool()).await?;
    Ok(row.and_then(|(v,)| v).unwrap_or(0) + 1)
}

/// Latest version per date, newest first — the history list.
pub async fn report_list(db: &Db, page: i64, page_size: i64) -> Result<(Vec<ReportRow>, i64)> {
    let page = page.max(1);
    let page_size = page_size.clamp(1, 200);
    let (total,): (i64,) = sqlx::query_as("SELECT count(DISTINCT report_date) FROM reports").fetch_one(db.pool()).await?;
    let rows: Vec<ReportRow> = sqlx::query_as(
        "SELECT * FROM reports r WHERE version = (SELECT max(version) FROM reports x WHERE x.report_date = r.report_date) ORDER BY report_date DESC, version DESC LIMIT ? OFFSET ?",
    )
    .bind(page_size)
    .bind((page - 1) * page_size)
    .fetch_all(db.pool())
    .await?;
    Ok((rows, total))
}

/// Older versions of a date, newest first.
pub async fn report_versions(db: &Db, report_date: &str) -> Result<Vec<ReportRow>> {
    Ok(sqlx::query_as("SELECT * FROM reports WHERE report_date = ? ORDER BY version DESC").bind(report_date).fetch_all(db.pool()).await?)
}

pub async fn report_set_mail(db: &Db, id: &str, status: &str, scheduled_at: Option<&str>, note: Option<&str>) -> Result<()> {
    sqlx::query("UPDATE reports SET mail_status = ?, mail_scheduled_at = COALESCE(?, mail_scheduled_at), mail_note = ? WHERE id = ?")
        .bind(status)
        .bind(scheduled_at)
        .bind(note)
        .bind(id)
        .execute(db.pool())
        .await?;
    Ok(())
}

/// `(report_id, offer_version, section, position)` for one report.
pub async fn report_offer_links(db: &Db, report_id: &str) -> Result<Vec<(String, i64, String, i64)>> {
    let rows: Vec<(String, i64, String, i64)> =
        sqlx::query_as("SELECT offer_id, offer_version, section, position FROM report_offers WHERE report_id = ? ORDER BY section, position").bind(report_id).fetch_all(db.pool()).await?;
    Ok(rows)
}

/// Dates on which an offer was reported (oldest first).
pub async fn offer_report_dates(db: &Db, offer_id: &str) -> Result<Vec<String>> {
    let rows: Vec<(String,)> = sqlx::query_as(
        "SELECT DISTINCT r.report_date FROM report_offers ro JOIN reports r ON r.id = ro.report_id WHERE ro.offer_id = ? ORDER BY r.report_date",
    )
    .bind(offer_id)
    .fetch_all(db.pool())
    .await?;
    Ok(rows.into_iter().map(|(d,)| d).collect())
}

/// Run of a report, if it was produced by one.
pub async fn report_run(db: &Db, report_id: &str) -> Result<Option<RunRow>> {
    let row: Option<(Option<String>,)> = sqlx::query_as("SELECT run_id FROM reports WHERE id = ?").bind(report_id).fetch_optional(db.pool()).await?;
    match row.and_then(|(r,)| r) {
        Some(run_id) => crate::repo::runs::run_get(db, &run_id).await,
        None => Ok(None),
    }
}

/// Used inside transactions that must read the report being published.
pub async fn report_get_tx(tx: &mut Tx, id: &str) -> Result<Option<ReportRow>> {
    Ok(sqlx::query_as("SELECT * FROM reports WHERE id = ?").bind(id).fetch_optional(&mut **tx).await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repo::runs::{self, NewRun};
    use serde_json::json;

    #[tokio::test]
    async fn reports_are_immutable_snapshots_with_unique_versions() {
        let db = Db::open_memory().await.unwrap();
        runs::run_create(
            &db,
            &NewRun { id: "run-1", run_type: runs::run_type::DAILY, report_date: "2026-12-05", started_at: "2026-12-05T01:00:00.000Z", collect_deadline: None, send_mail: false, budget: &json!({}), config_snapshot: &json!({}) },
        )
        .await
        .unwrap();
        assert_eq!(report_next_version(&db, "2026-12-05").await.unwrap(), 1);
        // A report may only link offers that exist (foreign key).
        for (id, product) in [("off-1", "Qoder"), ("off-2", "Trae")] {
            crate::repo::offers::offer_insert(
                &db,
                &crate::repo::offers::NewOffer {
                    id,
                    offer_key: id,
                    identity_confidence: "high",
                    product,
                    benefit_type: "credits",
                    category: None,
                    data: &Default::default(),
                    grade: "B",
                    grade_reason: None,
                    verification_status: crate::repo::offers::verification_status::UNVERIFIED,
                    activity_status: crate::repo::offers::activity_status::ACTIVE,
                    first_seen_run_id: "run-1",
                    first_seen_at: "2026-12-05T01:10:00.000Z",
                },
            )
            .await
            .unwrap();
        }
        let make = |id: &'static str, version: i64, supersedes: Option<&'static str>| NewReport {
            id,
            run_id: Some("run-1"),
            report_date: "2026-12-05",
            version,
            generated_at: "2026-12-05T01:20:00.000Z",
            data_cutoff: "2026-12-05T01:15:00.000Z",
            published_at: "2026-12-05T01:20:00.000Z",
            is_partial: false,
            supersedes_id: supersedes,
            snapshot: "{\"sections\":{}}",
            html: "<p>简报</p>",
            text: "简报",
            content_hash: "h",
            offers: &[("off-1", 2, "key", 0), ("off-2", 1, "new_changed", 1)],
        };
        report_insert(&db, &make("rep-1", 1, None)).await.unwrap();
        assert!(matches!(report_insert(&db, &make("rep-1-dup", 1, None)).await.unwrap_err(), ReportCreateError::VersionExists));
        assert!(report_insert(&db, &make("rep-1-dup", 2, Some("rep-1"))).await.is_ok());

        assert_eq!(report_next_version(&db, "2026-12-05").await.unwrap(), 3);
        assert_eq!(report_latest(&db).await.unwrap().unwrap().id, "rep-1-dup");
        assert_eq!(report_by_date(&db, "2026-12-05").await.unwrap().unwrap().version, 2);
        assert_eq!(report_by_id_or_date(&db, "rep-1").await.unwrap().unwrap().version, 1);
        assert_eq!(report_by_id_or_date(&db, "2026-12-05").await.unwrap().unwrap().version, 2);
        assert!(report_by_date(&db, "1999-01-01").await.unwrap().is_none());
        assert_eq!(report_versions(&db, "2026-12-05").await.unwrap().len(), 2);
        let (list, total) = report_list(&db, 1, 50).await.unwrap();
        assert_eq!((list.len(), total), (1, 1), "the history shows the latest version of a date");
        assert_eq!(list[0].version, 2);

        let links = report_offer_links(&db, "rep-1").await.unwrap();
        assert_eq!(links.len(), 2);
        assert_eq!((links[0].0.as_str(), links[0].1, links[0].2.as_str()), ("off-1", 2, "key"));
        assert_eq!(offer_report_dates(&db, "off-1").await.unwrap(), vec!["2026-12-05".to_string()]);
        assert_eq!(report_run(&db, "rep-1").await.unwrap().unwrap().id, "run-1");
        assert_eq!(runs::run_get(&db, "run-1").await.unwrap().unwrap().report_id.as_deref(), Some("rep-1-dup"), "the run points at its latest report");

        report_set_mail(&db, "rep-1", "sent", Some("2026-12-05T01:21:00.000Z"), None).await.unwrap();
        report_set_mail(&db, "rep-1", "pending", None, Some("retrying")).await.unwrap();
        let r = report_get(&db, "rep-1").await.unwrap().unwrap();
        assert_eq!((r.mail_status.as_str(), r.mail_scheduled_at.as_deref(), r.mail_note.as_deref()), ("pending", Some("2026-12-05T01:21:00.000Z"), Some("retrying")));
    }
}
