//! Benefits ("offers"): one row per stable activity identity, an immutable
//! version history, evidence relations carrying the official/independence
//! verdicts, and explicit field conflicts.
//!
//! Concurrency rule (design doc 02 §6): new evidence is *appended* through
//! the relation table, never overwriting another agent's rows; changing an
//! offer's data requires the version the caller read
//! ([`offer_apply_version`]).

use anyhow::Result;

use crate::models::{ConflictValue, EvidenceRow, FieldChange, FieldClaim, FieldConflictRow, OfferData, OfferEvidenceRow, OfferRow, OfferVersionRow};
use crate::{j, now_sql, Db};

/// Record lifecycle. `activity_status` says whether the benefit is live.
pub mod offer_status {
    /// Discovered, not yet included in a report.
    pub const CANDIDATE: &str = "candidate";
    pub const CURRENT: &str = "current";
    /// Withdrawn: merged into another offer or found to be invalid.
    pub const RETIRED: &str = "retired";
}

pub mod activity_status {
    pub const ACTIVE: &str = "active";
    pub const EXPIRING: &str = "expiring";
    pub const ENDED: &str = "ended";
    pub const UNKNOWN: &str = "unknown";
}

pub mod verification_status {
    pub const UNVERIFIED: &str = "unverified";
    pub const VERIFIED: &str = "verified";
    pub const PARTIAL: &str = "partial";
    pub const CONFLICT: &str = "conflict";
}

pub mod consistency {
    pub const CONSISTENT: &str = "consistent";
    pub const PARTIAL: &str = "partial";
    pub const CONFLICT: &str = "conflict";
    pub const UNVERIFIED: &str = "unverified";
}

pub mod conflict_resolution {
    /// The official, time-matching statement decides; recorded, not hidden.
    pub const RESOLVED_BY_OFFICIAL: &str = "resolved_by_official";
    pub const UNRESOLVED: &str = "unresolved";
}

pub struct NewOffer<'a> {
    pub id: &'a str,
    pub offer_key: &'a str,
    pub identity_confidence: &'a str,
    pub product: &'a str,
    pub benefit_type: &'a str,
    pub category: Option<&'a str>,
    /// Dates are taken from `data`; the columns mirror them for queries.
    pub data: &'a OfferData,
    pub grade: &'a str,
    pub grade_reason: Option<&'a str>,
    pub verification_status: &'a str,
    pub activity_status: &'a str,
    pub first_seen_run_id: &'a str,
    pub first_seen_at: &'a str,
}

pub async fn offer_insert(db: &Db, o: &NewOffer<'_>) -> Result<()> {
    let mut tx = db.write().await?;
    sqlx::query(
        "INSERT INTO offers (id, offer_key, identity_confidence, version, status, product, benefit_type, category, data, grade, grade_reason, verification_status, activity_status, \
         first_seen_run_id, first_seen_at, last_seen_run_id, last_seen_at, published_at, starts_at, ends_at, is_new, times_seen, created_at, updated_at) \
         VALUES (?, ?, ?, 1, 'candidate', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, 1, ?, ?)",
    )
    .bind(o.id)
    .bind(o.offer_key)
    .bind(o.identity_confidence)
    .bind(o.product)
    .bind(o.benefit_type)
    .bind(o.category)
    .bind(j(o.data))
    .bind(o.grade)
    .bind(o.grade_reason)
    .bind(o.verification_status)
    .bind(o.activity_status)
    .bind(o.first_seen_run_id)
    .bind(o.first_seen_at)
    .bind(o.first_seen_run_id)
    .bind(o.first_seen_at)
    .bind(&o.data.published_at)
    .bind(&o.data.starts_at)
    .bind(&o.data.ends_at)
    .bind(now_sql())
    .bind(now_sql())
    .execute(&mut *tx)
    .await?;
    // Version 1 is recorded with the insert so the history is complete.
    sqlx::query("INSERT INTO offer_versions (id, offer_id, version, changed_at, reason, run_id, changes, data) VALUES (?, ?, 1, ?, 'first seen', ?, '[]', ?)")
        .bind(radar_core::ids::new_id("ofv"))
        .bind(o.id)
        .bind(o.first_seen_at)
        .bind(o.first_seen_run_id)
        .bind(j(o.data))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn offer_get(db: &Db, id: &str) -> Result<Option<OfferRow>> {
    Ok(sqlx::query_as("SELECT * FROM offers WHERE id = ?").bind(id).fetch_optional(db.pool()).await?)
}

pub async fn offer_by_key(db: &Db, offer_key: &str) -> Result<Option<OfferRow>> {
    Ok(sqlx::query_as("SELECT * FROM offers WHERE offer_key = ?").bind(offer_key).fetch_optional(db.pool()).await?)
}

/// Non-retired offers of one product (identity matching, report grouping).
pub async fn offers_by_product(db: &Db, product: &str) -> Result<Vec<OfferRow>> {
    Ok(sqlx::query_as("SELECT * FROM offers WHERE product = ? AND status != 'retired' ORDER BY first_seen_at DESC").bind(product).fetch_all(db.pool()).await?)
}

pub async fn offer_mark_seen(db: &Db, id: &str, run_id: &str, at: &str) -> Result<()> {
    sqlx::query("UPDATE offers SET last_seen_run_id = ?, last_seen_at = ?, times_seen = times_seen + 1, updated_at = ? WHERE id = ?")
        .bind(run_id)
        .bind(at)
        .bind(now_sql())
        .bind(id)
        .execute(db.pool())
        .await?;
    Ok(())
}

pub async fn offer_set_flags(db: &Db, id: &str, is_new: bool, is_changed: bool, newly_confirmed: bool, changed_fields: &[String]) -> Result<()> {
    sqlx::query("UPDATE offers SET is_new = ?, is_changed = ?, newly_confirmed = ?, changed_fields = ?, updated_at = ? WHERE id = ?")
        .bind(is_new)
        .bind(is_changed)
        .bind(newly_confirmed)
        .bind(j(changed_fields))
        .bind(now_sql())
        .bind(id)
        .execute(db.pool())
        .await?;
    Ok(())
}

/// After a report is published its new/changed flags are consumed so the
/// next report does not repeat them. Offers only seen by a later run keep
/// theirs.
pub async fn offers_consume_flags(db: &Db, run_id: &str) -> Result<u64> {
    let r = sqlx::query(
        "UPDATE offers SET is_new = 0, is_changed = 0, newly_confirmed = 0, changed_fields = '[]', \
         status = CASE WHEN status = 'candidate' THEN 'current' ELSE status END, updated_at = ? WHERE last_seen_run_id = ?",
    )
    .bind(now_sql())
    .bind(run_id)
    .execute(db.pool())
    .await?;
    Ok(r.rows_affected())
}

/// The grade is a program decision (design doc 03 §4); this only stores it.
pub async fn offer_set_grade(db: &Db, id: &str, grade: &str, reason: Option<&str>, verification_status: &str) -> Result<()> {
    sqlx::query("UPDATE offers SET grade = ?, grade_reason = ?, verification_status = ?, updated_at = ? WHERE id = ?")
        .bind(grade)
        .bind(reason)
        .bind(verification_status)
        .bind(now_sql())
        .bind(id)
        .execute(db.pool())
        .await?;
    Ok(())
}

pub async fn offer_set_activity(db: &Db, id: &str, activity_status: &str) -> Result<()> {
    sqlx::query("UPDATE offers SET activity_status = ?, updated_at = ? WHERE id = ?").bind(activity_status).bind(now_sql()).bind(id).execute(db.pool()).await?;
    Ok(())
}

pub async fn offer_set_verified(db: &Db, id: &str, run_id: &str, at: &str) -> Result<()> {
    sqlx::query("UPDATE offers SET last_verified_at = ?, last_verified_run_id = ?, updated_at = ? WHERE id = ?")
        .bind(at)
        .bind(run_id)
        .bind(now_sql())
        .bind(id)
        .execute(db.pool())
        .await?;
    Ok(())
}

/// Records the verification task working on the offer and counts it.
pub async fn offer_set_verify_task(db: &Db, id: &str, task_id: Option<&str>) -> Result<()> {
    sqlx::query("UPDATE offers SET verify_task_id = ?, verify_count = verify_count + ?, updated_at = ? WHERE id = ?")
        .bind(task_id)
        .bind(i64::from(task_id.is_some()))
        .bind(now_sql())
        .bind(id)
        .execute(db.pool())
        .await?;
    Ok(())
}

pub async fn offer_retire(db: &Db, id: &str, status: &str) -> Result<()> {
    sqlx::query("UPDATE offers SET status = ?, updated_at = ? WHERE id = ?").bind(status).bind(now_sql()).bind(id).execute(db.pool()).await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Versions
// ---------------------------------------------------------------------------

/// Applies a substantive change as a new version. Returns `None` when the
/// offer changed in the meantime (the caller re-reads and merges) and
/// `Some(new_version)` otherwise.
pub async fn offer_apply_version(
    db: &Db,
    offer_id: &str,
    expected_version: i64,
    data: &OfferData,
    changes: &[FieldChange],
    reason: Option<&str>,
    run_id: Option<&str>,
    task_id: Option<&str>,
    now: &str,
) -> Result<Option<i64>> {
    if changes.is_empty() {
        return Ok(None);
    }
    let mut tx = db.write().await?;
    let (current,): (i64,) = sqlx::query_as("SELECT version FROM offers WHERE id = ?").bind(offer_id).fetch_one(&mut *tx).await?;
    if current != expected_version {
        return Ok(None);
    }
    let version = current + 1;
    sqlx::query("INSERT INTO offer_versions (id, offer_id, version, changed_at, reason, run_id, task_id, changes, data) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)")
        .bind(radar_core::ids::new_id("ofv"))
        .bind(offer_id)
        .bind(version)
        .bind(now)
        .bind(reason)
        .bind(run_id)
        .bind(task_id)
        .bind(j(changes))
        .bind(j(data))
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "UPDATE offers SET version = ?, data = ?, is_changed = 1, changed_fields = ?, published_at = ?, starts_at = ?, ends_at = ?, updated_at = ? WHERE id = ?",
    )
    .bind(version)
    .bind(j(data))
    .bind(j(&changes.iter().map(|c| c.field.clone()).collect::<Vec<_>>()))
    .bind(&data.published_at)
    .bind(&data.starts_at)
    .bind(&data.ends_at)
    .bind(now)
    .bind(offer_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Some(version))
}

pub async fn offer_versions(db: &Db, offer_id: &str) -> Result<Vec<OfferVersionRow>> {
    Ok(sqlx::query_as("SELECT * FROM offer_versions WHERE offer_id = ? ORDER BY version DESC").bind(offer_id).fetch_all(db.pool()).await?)
}

/// The data of an offer as it was shown in the report of `report_date`
/// (falls back to the current data when the report did not record a version).
pub async fn offer_data_at_version(db: &Db, offer_id: &str, version: i64) -> Result<Option<OfferData>> {
    let row: Option<(String,)> = sqlx::query_as("SELECT data FROM offer_versions WHERE offer_id = ? AND version = ?").bind(offer_id).bind(version).fetch_optional(db.pool()).await?;
    Ok(row.and_then(|(d,)| serde_json::from_str(&d).ok()))
}

// ---------------------------------------------------------------------------
// Evidence relations
// ---------------------------------------------------------------------------

pub struct NewOfferEvidence<'a> {
    pub offer_id: &'a str,
    pub evidence_id: &'a str,
    /// `source` (found by the collector) | `verification` (brought by a verifier)
    pub role: &'a str,
    pub is_official: bool,
    pub official_basis: Option<&'a str>,
    pub independence_group: Option<&'a str>,
    pub is_independent: bool,
    pub consistency: &'a str,
    pub participates: bool,
    pub supports: &'a [String],
    pub conflicts: &'a [String],
    pub cites: &'a [String],
    pub field_claims: &'a [FieldClaim],
    pub verified_at: Option<&'a str>,
    pub verified_by_task: Option<&'a str>,
    pub note: Option<&'a str>,
    pub added_run_id: &'a str,
}

const EVIDENCE_COLUMNS: &str = "offer_id, evidence_id, role, is_official, official_basis, independence_group, is_independent, consistency, participates, supports, conflicts, cites, field_claims, verified_at, verified_by_task, note, added_run_id, added_at";
const EVIDENCE_VALUES: &str = "?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?";

fn bind_evidence<'q>(
    q: sqlx::query::Query<'q, sqlx::Sqlite, sqlx::sqlite::SqliteArguments>,
    e: &'q NewOfferEvidence<'q>,
) -> sqlx::query::Query<'q, sqlx::Sqlite, sqlx::sqlite::SqliteArguments> {
    q.bind(e.offer_id)
        .bind(e.evidence_id)
        .bind(e.role)
        .bind(e.is_official)
        .bind(e.official_basis)
        .bind(e.independence_group)
        .bind(e.is_independent)
        .bind(e.consistency)
        .bind(e.participates)
        .bind(j(e.supports))
        .bind(j(e.conflicts))
        .bind(j(e.cites))
        .bind(j(e.field_claims))
        .bind(e.verified_at)
        .bind(e.verified_by_task)
        .bind(e.note)
        .bind(e.added_run_id)
        .bind(now_sql())
}

/// Links evidence to an offer. Idempotent: `false` when the relation already
/// exists (another agent got there first) — nothing is overwritten.
pub async fn offer_link_evidence(db: &Db, e: &NewOfferEvidence<'_>) -> Result<bool> {
    let r = bind_evidence(sqlx::query(crate::dyn_sql(format!("INSERT OR IGNORE INTO offer_evidence ({EVIDENCE_COLUMNS}) VALUES ({EVIDENCE_VALUES})"))), e)
        .execute(db.pool())
        .await?;
    Ok(r.rows_affected() > 0)
}

/// Writes the verification verdict of one evidence row for one offer,
/// replacing an earlier verdict of the same relation.
pub async fn offer_evidence_set_verdict(db: &Db, e: &NewOfferEvidence<'_>) -> Result<()> {
    let sql = format!(
        "INSERT INTO offer_evidence ({EVIDENCE_COLUMNS}) VALUES ({EVIDENCE_VALUES}) \
         ON CONFLICT(offer_id, evidence_id) DO UPDATE SET role = excluded.role, is_official = excluded.is_official, official_basis = excluded.official_basis, \
         independence_group = excluded.independence_group, is_independent = excluded.is_independent, consistency = excluded.consistency, \
         participates = excluded.participates, supports = excluded.supports, conflicts = excluded.conflicts, cites = excluded.cites, \
         field_claims = excluded.field_claims, verified_at = excluded.verified_at, verified_by_task = excluded.verified_by_task, note = COALESCE(excluded.note, offer_evidence.note)"
    );
    bind_evidence(sqlx::query(crate::dyn_sql(sql)), e).execute(db.pool()).await?;
    Ok(())
}

pub async fn offer_evidence_list(db: &Db, offer_id: &str) -> Result<Vec<OfferEvidenceRow>> {
    Ok(sqlx::query_as("SELECT * FROM offer_evidence WHERE offer_id = ? ORDER BY added_at").bind(offer_id).fetch_all(db.pool()).await?)
}

/// Evidence relations of an offer together with the evidence rows.
pub async fn offer_evidence_full(db: &Db, offer_id: &str) -> Result<Vec<(OfferEvidenceRow, EvidenceRow)>> {
    let relations = offer_evidence_list(db, offer_id).await?;
    let mut out = Vec::with_capacity(relations.len());
    for rel in relations {
        if let Some(ev) = crate::repo::evidence::get(db, &rel.evidence_id).await? {
            out.push((rel, ev));
        }
    }
    Ok(out)
}

/// `(offer_id, relation)` for every offer an evidence row is linked to.
pub async fn offers_for_evidence(db: &Db, evidence_id: &str) -> Result<Vec<(String, OfferEvidenceRow)>> {
    let rels: Vec<OfferEvidenceRow> = sqlx::query_as("SELECT * FROM offer_evidence WHERE evidence_id = ?").bind(evidence_id).fetch_all(db.pool()).await?;
    Ok(rels.into_iter().map(|r| (r.offer_id.clone(), r)).collect())
}

// ---------------------------------------------------------------------------
// Field conflicts
// ---------------------------------------------------------------------------

pub async fn conflict_upsert(db: &Db, id: &str, offer_id: &str, field: &str, official_value: Option<&str>, other_values: &[ConflictValue], resolution: &str, note: Option<&str>) -> Result<()> {
    let now = now_sql();
    sqlx::query(
        "INSERT INTO field_conflicts (id, offer_id, field, official_value, other_values, resolution, note, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT(offer_id, field) DO UPDATE SET official_value = excluded.official_value, other_values = excluded.other_values, resolution = excluded.resolution, note = excluded.note, updated_at = excluded.updated_at",
    )
    .bind(id)
    .bind(offer_id)
    .bind(field)
    .bind(official_value)
    .bind(j(other_values))
    .bind(resolution)
    .bind(note)
    .bind(&now)
    .bind(&now)
    .execute(db.pool())
    .await?;
    Ok(())
}

pub async fn conflicts_list(db: &Db, offer_id: &str) -> Result<Vec<FieldConflictRow>> {
    Ok(sqlx::query_as("SELECT * FROM field_conflicts WHERE offer_id = ? ORDER BY field").bind(offer_id).fetch_all(db.pool()).await?)
}

pub async fn conflict_delete(db: &Db, id: &str) -> Result<()> {
    sqlx::query("DELETE FROM field_conflicts WHERE id = ?").bind(id).execute(db.pool()).await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Listing
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Clone, Copy)]
pub struct OfferFilter<'a> {
    /// `active` | `expiring` | `ended` | `unknown`; `None` = everything not ended.
    pub activity: Option<&'a str>,
    pub grade: Option<&'a str>,
    pub category: Option<&'a str>,
    pub q: Option<&'a str>,
    /// Only offers flagged new or changed by this run.
    pub new_changed_in_run: Option<&'a str>,
    /// Only offers whose verification is below "verified".
    pub unverified_only: bool,
}

fn filter_sql(f: &OfferFilter<'_>) -> String {
    let mut sql = String::from(" status != 'retired'");
    match f.activity {
        Some(_) => sql.push_str(" AND activity_status = ?"),
        None => sql.push_str(" AND activity_status != 'ended'"),
    }
    if f.grade.is_some() {
        sql.push_str(" AND grade = ?");
    }
    if f.category.is_some() {
        sql.push_str(" AND category = ?");
    }
    if f.q.is_some_and(|q| !q.trim().is_empty()) {
        sql.push_str(&format!(" AND (product LIKE {LIKE_PATTERN} ESCAPE '\\' OR data LIKE {LIKE_PATTERN} ESCAPE '\\')"));
    }
    if f.new_changed_in_run.is_some() {
        sql.push_str(" AND last_seen_run_id = ? AND (is_new = 1 OR is_changed = 1 OR newly_confirmed = 1)");
    }
    if f.unverified_only {
        sql.push_str(" AND verification_status != 'verified'");
    }
    sql
}

fn bind_filter<'q, O: for<'r> sqlx::FromRow<'r, sqlx::sqlite::SqliteRow>>(
    q: sqlx::query::QueryAs<'q, sqlx::Sqlite, O, sqlx::sqlite::SqliteArguments>,
    f: &'q OfferFilter<'q>,
) -> sqlx::query::QueryAs<'q, sqlx::Sqlite, O, sqlx::sqlite::SqliteArguments> {
    let q = match f.activity {
        Some(a) => q.bind(a),
        None => q,
    };
    let q = match f.grade {
        Some(g) => q.bind(g),
        None => q,
    };
    let q = match f.category {
        Some(c) => q.bind(c),
        None => q,
    };
    let q = match f.q.filter(|q| !q.trim().is_empty()) {
        Some(s) => q.bind(s).bind(s),
        None => q,
    };
    match f.new_changed_in_run {
        Some(run) => q.bind(run),
        None => q,
    }
}

const GRADE_ORDER: &str = "CASE grade WHEN 'S' THEN 0 WHEN 'A' THEN 1 WHEN 'B' THEN 2 WHEN 'C' THEN 3 ELSE 4 END";
/// `%<bound text>%` with LIKE wildcards inside the text escaped, so search
/// input can only ever match literally.
const LIKE_PATTERN: &str = "'%' || replace(replace(replace(?, '\\', '\\\\'), '%', '\\%'), '_', '\\_') || '%'";

/// Offers, most valuable first (grade, then urgency, then expiry date).
pub async fn offers_list(db: &Db, f: &OfferFilter<'_>, page: i64, page_size: i64) -> Result<(Vec<OfferRow>, i64)> {
    let page = page.max(1);
    let page_size = page_size.clamp(1, 200);
    let where_sql = filter_sql(f);
    let (total,): (i64,) = bind_filter(sqlx::query_as(crate::dyn_sql(format!("SELECT count(*) FROM offers WHERE{where_sql}"))), f).fetch_one(db.pool()).await?;
    let rows: Vec<OfferRow> = bind_filter(
        sqlx::query_as(crate::dyn_sql(format!(
            "SELECT * FROM offers WHERE{where_sql} ORDER BY {GRADE_ORDER}, CASE activity_status WHEN 'expiring' THEN 0 WHEN 'active' THEN 1 ELSE 2 END, COALESCE(ends_at, '9999'), first_seen_at DESC LIMIT ? OFFSET ?"
        ))),
        f,
    )
    .bind(page_size)
    .bind((page - 1) * page_size)
    .fetch_all(db.pool())
    .await?;
    Ok((rows, total))
}

/// Offers new or changed in a run, in report order.
pub async fn offers_new_changed(db: &Db, run_id: &str) -> Result<Vec<OfferRow>> {
    Ok(sqlx::query_as(crate::dyn_sql(format!(
        "SELECT * FROM offers WHERE last_seen_run_id = ? AND (is_new = 1 OR is_changed = 1 OR newly_confirmed = 1) AND status != 'retired' AND activity_status != 'ended' ORDER BY {GRADE_ORDER}, first_seen_at"
    )))
    .bind(run_id)
    .fetch_all(db.pool())
    .await?)
}

/// Live offers whose `ends_at` falls within `[now, until]`, soonest first.
pub async fn offers_expiring(db: &Db, now: &str, until: &str) -> Result<Vec<OfferRow>> {
    Ok(sqlx::query_as(
        "SELECT * FROM offers WHERE status != 'retired' AND activity_status IN ('active', 'expiring') AND ends_at IS NOT NULL AND ends_at >= ? AND ends_at <= ? ORDER BY ends_at",
    )
    .bind(now)
    .bind(until)
    .fetch_all(db.pool())
    .await?)
}

/// Live offers that need a `Recheck` task: not verified since
/// `verified_before` and either valuable, expiring or not yet verified.
/// Offers with an open end are included; the others only while not ended.
pub async fn offers_recheck_due(db: &Db, now: &str, verified_before: &str, limit: i64) -> Result<Vec<OfferRow>> {
    Ok(sqlx::query_as(crate::dyn_sql(format!(
        "SELECT * FROM offers WHERE status != 'retired' AND activity_status IN ('active', 'expiring', 'unknown') AND (ends_at IS NULL OR ends_at >= ?) \
         AND COALESCE(last_verified_at, '') < ? AND (grade IN ('S', 'A') OR activity_status = 'expiring' OR verification_status != 'verified') \
         ORDER BY {GRADE_ORDER}, COALESCE(ends_at, '9999') LIMIT ?"
    )))
    .bind(now)
    .bind(verified_before)
    .bind(limit)
    .fetch_all(db.pool())
    .await?)
}

/// Offers whose `ends_at` lies in the past and must now be marked ended.
pub async fn offers_past_end(db: &Db, now: &str) -> Result<Vec<OfferRow>> {
    Ok(sqlx::query_as("SELECT * FROM offers WHERE status != 'retired' AND activity_status IN ('active', 'expiring') AND ends_at IS NOT NULL AND ends_at < ?")
        .bind(now)
        .fetch_all(db.pool())
        .await?)
}

/// Live offers that end within `horizon` and are not yet flagged expiring.
pub async fn offers_mark_expiring(db: &Db, now: &str, until: &str) -> Result<u64> {
    let r = sqlx::query("UPDATE offers SET activity_status = 'expiring', updated_at = ? WHERE status != 'retired' AND activity_status = 'active' AND ends_at IS NOT NULL AND ends_at >= ? AND ends_at <= ?")
        .bind(now_sql())
        .bind(now)
        .bind(until)
        .execute(db.pool())
        .await?;
    Ok(r.rows_affected())
}

/// Counters for the report and the status page; the web API and the mail
/// body both read these so they cannot disagree.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct OfferCounts {
    pub total: i64,
    pub active: i64,
    pub expiring: i64,
    pub ended: i64,
    pub by_grade: std::collections::BTreeMap<String, i64>,
    pub new_in_run: i64,
    pub changed_in_run: i64,
    pub newly_confirmed_in_run: i64,
    pub unverified: i64,
    pub with_official: i64,
    pub unresolved_conflicts: i64,
}

/// `expiring` counts live offers ending within `[now, expiring_until]`.
pub async fn offer_counts(db: &Db, run_id: &str, now: &str, expiring_until: &str) -> Result<OfferCounts> {
    let mut c = OfferCounts::default();
    let rows: Vec<(Option<String>, i64, i64)> = sqlx::query_as(
        "SELECT grade, sum(CASE WHEN activity_status IN ('active', 'expiring', 'unknown') THEN 1 ELSE 0 END), sum(CASE WHEN activity_status = 'ended' THEN 1 ELSE 0 END) \
         FROM offers WHERE status != 'retired' GROUP BY grade",
    )
    .fetch_all(db.pool())
    .await?;
    for (grade, live, ended) in rows {
        let n = live + ended;
        c.total += n;
        c.active += live;
        c.ended += ended;
        c.by_grade.insert(grade.unwrap_or_default(), n);
    }
    let (new, changed, confirmed, unverified, expiring): (i64, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT \
         sum(CASE WHEN last_seen_run_id = ? AND is_new = 1 THEN 1 ELSE 0 END), \
         sum(CASE WHEN last_seen_run_id = ? AND is_changed = 1 THEN 1 ELSE 0 END), \
         sum(CASE WHEN last_seen_run_id = ? AND newly_confirmed = 1 THEN 1 ELSE 0 END), \
         sum(CASE WHEN activity_status != 'ended' AND verification_status != 'verified' THEN 1 ELSE 0 END), \
         sum(CASE WHEN activity_status IN ('active', 'expiring') AND ends_at IS NOT NULL AND ends_at >= ? AND ends_at <= ? THEN 1 ELSE 0 END) \
         FROM offers WHERE status != 'retired'",
    )
    .bind(run_id)
    .bind(run_id)
    .bind(run_id)
    .bind(now)
    .bind(expiring_until)
    .fetch_one(db.pool())
    .await?;
    c.new_in_run = new;
    c.changed_in_run = changed;
    c.newly_confirmed_in_run = confirmed;
    c.unverified = unverified;
    c.expiring = expiring;
    let (official, conflicts): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(DISTINCT offer_id) FROM offer_evidence WHERE is_official = 1), (SELECT count(*) FROM field_conflicts WHERE resolution = 'unresolved')",
    )
    .fetch_one(db.pool())
    .await?;
    c.with_official = official;
    c.unresolved_conflicts = conflicts;
    Ok(c)
}

/// `(evidence_count, independent_groups, official_count)` per offer id.
pub async fn offer_evidence_summary(db: &Db, offer_ids: &[String]) -> Result<Vec<(String, i64, i64, i64)>> {
    let mut out = Vec::with_capacity(offer_ids.len());
    for id in offer_ids {
        let (evidence, groups, official): (i64, i64, i64) = sqlx::query_as(
            "SELECT count(*), count(DISTINCT CASE WHEN is_independent = 1 AND is_official = 0 THEN independence_group END), sum(CASE WHEN is_official = 1 THEN 1 ELSE 0 END) FROM offer_evidence WHERE offer_id = ?",
        )
        .bind(id)
        .fetch_one(db.pool())
        .await?;
        out.push((id.clone(), evidence, groups, official));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::OfferLink;
    use crate::repo::evidence::{self, NewEvidence};
    use crate::repo::runs::{self, NewRun};
    use serde_json::json;
    use std::sync::LazyLock;

    static AMOUNT: LazyLock<Vec<String>> = LazyLock::new(|| vec!["amount".to_string()]);
    static AMOUNT_AND_END: LazyLock<Vec<String>> = LazyLock::new(|| vec!["amount".to_string(), "ends_at".to_string()]);
    static CLAIM_AMOUNT: LazyLock<Vec<FieldClaim>> = LazyLock::new(|| vec![FieldClaim { field: "amount".into(), value: "100".into() }]);

    async fn db_with_run() -> Db {
        let db = Db::open_memory().await.unwrap();
        runs::run_create(
            &db,
            &NewRun { id: "run-1", run_type: runs::run_type::DAILY, report_date: "2026-12-05", started_at: "2026-12-05T01:00:00.000Z", collect_deadline: None, send_mail: false, budget: &json!({}), config_snapshot: &json!({}) },
        )
        .await
        .unwrap();
        db
    }

    async fn seed_evidence(db: &Db, id: &str) {
        let mut conn = db.pool().acquire().await.unwrap();
        let url = format!("https://{id}.example/a");
        evidence::insert(
            &mut conn,
            &NewEvidence {
                id,
                run_id: Some("run-1"),
                task_id: None,
                source_id: None,
                url: &url,
                final_url: None,
                discovered_from: None,
                link_grounded: false,
                fetch_method: "http",
                http_status: Some(200),
                title: Some("t".into()),
                author: None,
                published_at: None,
                language: None,
                kind: "page",
                is_fulltext: true,
                restricted: false,
                restriction: None,
                readable_items: 1,
                content_hash: id,
                excerpt: None,
                text: Some("body"),
                images: &[],
                links: &[],
                search_snippet: false,
                ai_inferred: false,
            },
        )
        .await
        .unwrap();
    }

    fn data(amount: f64, ends: Option<&str>) -> OfferData {
        OfferData {
            title: "签到送积分".into(),
            summary: "每日签到可领取积分".into(),
            amount: Some(amount),
            unit: Some("积分".into()),
            ends_at: ends.map(str::to_string),
            links: vec![OfferLink { kind: "claim".into(), url: "https://vendor.example/events".into(), label: None, source_id: None, source_name: None, is_official: true, requires_login: None, status: "unchecked".into(), note: None }],
            ..Default::default()
        }
    }

    fn new_offer<'a>(id: &'a str, key: &'a str, product: &'a str, grade: &'a str, data: &'a OfferData, activity: &'a str, now: &'a str) -> NewOffer<'a> {
        NewOffer {
            id,
            offer_key: key,
            identity_confidence: "high",
            product,
            benefit_type: "credits",
            category: Some("official_blog"),
            data,
            grade,
            grade_reason: Some("test"),
            verification_status: if grade == "A" { verification_status::VERIFIED } else { verification_status::UNVERIFIED },
            activity_status: activity,
            first_seen_run_id: "run-1",
            first_seen_at: now,
        }
    }

    #[tokio::test]
    async fn versions_are_guarded_and_evidence_is_appended() {
        let db = db_with_run().await;
        seed_evidence(&db, "ev-1").await;
        seed_evidence(&db, "ev-2").await;
        let now = "2026-12-05T01:10:00.000Z";
        offer_insert(&db, &new_offer("off-1", "qoder|credits|2026-12|", "Qoder", "C", &data(100.0, Some("2026-12-31T15:59:59.000Z")), activity_status::ACTIVE, now)).await.unwrap();
        assert_eq!(offer_versions(&db, "off-1").await.unwrap().len(), 1, "the first version is recorded with the insert");
        assert_eq!(offer_by_key(&db, "qoder|credits|2026-12|").await.unwrap().unwrap().status, offer_status::CANDIDATE);
        assert!(offers_by_product(&db, "Qoder").await.unwrap().iter().any(|o| o.id == "off-1"));

        // Evidence links are append-only and idempotent.
        let rel = |ev: &'static str, official: bool, group: &'static str| NewOfferEvidence {
            offer_id: "off-1",
            evidence_id: ev,
            role: "source",
            is_official: official,
            official_basis: official.then_some("host in product official domains"),
            independence_group: Some(group),
            is_independent: !official,
            consistency: consistency::CONSISTENT,
            participates: true,
            supports: &AMOUNT,
            conflicts: &[],
            cites: &[],
            field_claims: &CLAIM_AMOUNT,
            verified_at: Some(now),
            verified_by_task: Some("task-v"),
            note: Some("first"),
            added_run_id: "run-1",
        };
        assert!(offer_link_evidence(&db, &rel("ev-1", false, "g1")).await.unwrap());
        assert!(!offer_link_evidence(&db, &rel("ev-1", false, "g2")).await.unwrap(), "the first relation is not overwritten");
        assert!(offer_link_evidence(&db, &rel("ev-2", true, "official")).await.unwrap());
        let rels = offer_evidence_list(&db, "off-1").await.unwrap();
        assert_eq!(rels.len(), 2);
        assert_eq!(rels[0].independence_group.as_deref(), Some("g1"));
        assert_eq!(offer_evidence_full(&db, "off-1").await.unwrap().len(), 2);
        assert_eq!(offers_for_evidence(&db, "ev-2").await.unwrap()[0].0, "off-1");

        // A verification verdict replaces the earlier one for that relation.
        let mut v2 = rel("ev-2", true, "official");
        v2.consistency = consistency::PARTIAL;
        v2.supports = &AMOUNT_AND_END;
        v2.note = None;
        offer_evidence_set_verdict(&db, &v2).await.unwrap();
        let rels = offer_evidence_list(&db, "off-1").await.unwrap();
        assert_eq!(rels.len(), 2);
        assert_eq!(rels[1].consistency, consistency::PARTIAL);
        assert_eq!(rels[1].supports.len(), 2);
        assert_eq!(rels[1].note.as_deref(), Some("first"), "a verdict without a note keeps the earlier note");
        let summary = offer_evidence_summary(&db, &["off-1".to_string()]).await.unwrap();
        assert_eq!(summary[0], ("off-1".to_string(), 2, 1, 1));

        // Versioning: optimistic check on the version the caller read.
        let change = vec![FieldChange { field: "amount".into(), old: Some("100".into()), new: Some("200".into()) }];
        assert_eq!(offer_apply_version(&db, "off-1", 1, &data(200.0, Some("2026-12-31T15:59:59.000Z")), &change, Some("official page raised the amount"), Some("run-1"), Some("task-v"), now).await.unwrap(), Some(2));
        assert_eq!(offer_apply_version(&db, "off-1", 1, &data(300.0, None), &change, None, None, None, now).await.unwrap(), None, "a stale version cannot overwrite");
        assert_eq!(offer_apply_version(&db, "off-1", 2, &data(200.0, None), &[], None, None, None, now).await.unwrap(), None, "no change, no version");
        let o = offer_get(&db, "off-1").await.unwrap().unwrap();
        assert_eq!(o.version, 2);
        assert_eq!(o.data.amount, Some(200.0));
        assert!(o.is_changed);
        assert_eq!(*o.changed_fields, vec!["amount".to_string()]);
        let versions = offer_versions(&db, "off-1").await.unwrap();
        assert_eq!(versions.iter().map(|v| v.version).collect::<Vec<_>>(), vec![2, 1]);
        assert_eq!(versions[0].changes[0].new.as_deref(), Some("200"));
        assert_eq!(offer_data_at_version(&db, "off-1", 1).await.unwrap().unwrap().amount, Some(100.0));

        // Flags are consumed once the report is out.
        offer_mark_seen(&db, "off-1", "run-1", now).await.unwrap();
        assert_eq!(offer_get(&db, "off-1").await.unwrap().unwrap().times_seen, 2);
        assert_eq!(offers_new_changed(&db, "run-1").await.unwrap().len(), 1);
        assert_eq!(offers_consume_flags(&db, "run-1").await.unwrap(), 1);
        let o = offer_get(&db, "off-1").await.unwrap().unwrap();
        assert!(!o.is_new && !o.is_changed);
        assert_eq!(o.status, offer_status::CURRENT);
        assert!(offers_new_changed(&db, "run-1").await.unwrap().is_empty());

        // Conflicts are explicit, one row per field.
        conflict_upsert(&db, "fc-1", "off-1", "amount", Some("200"), &[ConflictValue { value: "100".into(), evidence_ids: vec!["ev-1".into()] }], conflict_resolution::RESOLVED_BY_OFFICIAL, Some("official page is newer")).await.unwrap();
        conflict_upsert(&db, "fc-1", "off-1", "amount", Some("200"), &[ConflictValue { value: "500".into(), evidence_ids: vec!["ev-9".into()] }], conflict_resolution::UNRESOLVED, None).await.unwrap();
        let conflicts = conflicts_list(&db, "off-1").await.unwrap();
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].other_values[0].value, "500");
        assert_eq!(conflicts[0].resolution, conflict_resolution::UNRESOLVED);
        conflict_delete(&db, "fc-1").await.unwrap();
        assert!(conflicts_list(&db, "off-1").await.unwrap().is_empty());

        offer_set_verified(&db, "off-1", "run-1", now).await.unwrap();
        offer_set_verify_task(&db, "off-1", Some("task-v2")).await.unwrap();
        let o = offer_get(&db, "off-1").await.unwrap().unwrap();
        assert_eq!((o.last_verified_at.as_deref(), o.verify_count), (Some(now), 1));
    }

    #[tokio::test]
    async fn listing_filters_and_counts() {
        let db = db_with_run().await;
        let now = "2026-12-05T01:10:00.000Z";
        let rows = [
            ("off-0", "Qoder", "A", Some("2026-12-06T00:00:00.000Z"), activity_status::EXPIRING),
            ("off-1", "Qoder", "B", Some("2026-12-31T00:00:00.000Z"), activity_status::ACTIVE),
            ("off-2", "Trae", "C", None, activity_status::UNKNOWN),
            ("off-3", "Gone", "A", Some("2026-12-01T00:00:00.000Z"), activity_status::ENDED),
        ];
        for (id, product, grade, ends, activity) in rows {
            let key = format!("{id}-key");
            offer_insert(&db, &new_offer(id, &key, product, grade, &data(10.0, ends), activity, now)).await.unwrap();
            offer_mark_seen(&db, id, "run-1", now).await.unwrap();
        }
        offer_set_grade(&db, "off-0", "S", Some("official + independent"), verification_status::VERIFIED).await.unwrap();

        let (all, total) = offers_list(&db, &OfferFilter::default(), 1, 50).await.unwrap();
        assert_eq!((all.len(), total), (3, 3), "ended offers are hidden by default");
        assert_eq!(all[0].grade, "S", "best grade first");
        let (ended, _) = offers_list(&db, &OfferFilter { activity: Some(activity_status::ENDED), ..Default::default() }, 1, 50).await.unwrap();
        assert_eq!(ended.len(), 1);
        let (q, _) = offers_list(&db, &OfferFilter { q: Some("qoder"), ..Default::default() }, 1, 50).await.unwrap();
        assert_eq!(q.len(), 2);
        let (cat, _) = offers_list(&db, &OfferFilter { category: Some("official_blog"), ..Default::default() }, 1, 50).await.unwrap();
        assert_eq!(cat.len(), 3);
        let (unverified, _) = offers_list(&db, &OfferFilter { unverified_only: true, ..Default::default() }, 1, 50).await.unwrap();
        assert_eq!(unverified.len(), 2);
        let (run, _) = offers_list(&db, &OfferFilter { new_changed_in_run: Some("run-1"), ..Default::default() }, 1, 50).await.unwrap();
        assert_eq!(run.len(), 3, "flagged new for this run, ended excluded");
        let (page, _) = offers_list(&db, &OfferFilter::default(), 2, 2).await.unwrap();
        assert_eq!(page.len(), 1);

        assert_eq!(offers_expiring(&db, now, "2026-12-07T00:00:00.000Z").await.unwrap().len(), 1);
        assert_eq!(offers_mark_expiring(&db, now, "2026-12-31T23:59:59.000Z").await.unwrap(), 1);
        assert_eq!(offer_get(&db, "off-1").await.unwrap().unwrap().activity_status, activity_status::EXPIRING);
        assert_eq!(offers_past_end(&db, "2026-12-10T00:00:00.000Z").await.unwrap().len(), 1);
        assert_eq!(offers_recheck_due(&db, now, "2999-01-01T00:00:00.000Z", 10).await.unwrap().len(), 3, "live offers, ended excluded");

        let c = offer_counts(&db, "run-1", now, "2026-12-31T23:59:59.000Z").await.unwrap();
        assert_eq!(c.total, 4);
        assert_eq!((c.active, c.ended), (3, 1));
        assert_eq!(c.by_grade["S"], 1);
        assert_eq!((c.new_in_run, c.unverified, c.expiring), (4, 2, 2));
    }
}
