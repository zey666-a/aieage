//! Raw material (`evidence`): what a tool actually fetched, stored with the
//! URL it was fetched from, the method, time, HTTP status and content hash.
//!
//! Nothing downstream (clues, offers, reports) may reference text that is not
//! in this table. Bodies are stored gzip-compressed and are dropped after the
//! retention period while metadata, hash and excerpt stay, because reports
//! keep citing them.

use std::io::Read;

use anyhow::Result;
use sqlx::sqlite::SqliteConnection;

use crate::models::{EvidenceRow, ImageRef, LinkRef};
use crate::{j, now_sql, Db};

/// `evidence.kind` — how the material was obtained and what it contains.
pub mod kind {
    /// A full article / announcement page.
    pub const PAGE: &str = "page";
    /// An index page made of entry links.
    pub const LIST: &str = "list";
    pub const FEED: &str = "feed";
    pub const API_JSON: &str = "api_json";
    /// Search result snippet only; never a full text.
    pub const SEARCH_SNIPPET: &str = "search_snippet";
    pub const BROWSER_RENDER: &str = "browser_render";
    /// Text read from an image by the vision model — an AI inference.
    pub const IMAGE_ANALYSIS: &str = "image_analysis";
    pub const GITHUB_README: &str = "github_readme";
    pub const GITHUB_RELEASE: &str = "github_release";
    pub const GITHUB_ISSUE: &str = "github_issue";
    pub const GITHUB_COMMIT: &str = "github_commit";
}

pub mod fetch_method {
    pub const HTTP: &str = "http";
    pub const RENDER: &str = "render";
    pub const SEARCH: &str = "search";
    pub const GITHUB: &str = "github";
    pub const VISION: &str = "vision";
    pub const MEDIA: &str = "media";
}

pub struct NewEvidence<'a> {
    pub id: &'a str,
    pub run_id: Option<&'a str>,
    pub task_id: Option<&'a str>,
    pub source_id: Option<&'a str>,
    /// URL actually requested (after the agent's `link_ref` was resolved).
    pub url: &'a str,
    pub final_url: Option<&'a str>,
    /// Evidence the agent followed a link from, when it did.
    pub discovered_from: Option<&'a str>,
    /// Reached through a link of another saved evidence page.
    pub link_grounded: bool,
    pub fetch_method: &'a str,
    pub http_status: Option<i64>,
    pub title: Option<&'a str>,
    pub author: Option<&'a str>,
    pub published_at: Option<&'a str>,
    pub language: Option<&'a str>,
    pub kind: &'a str,
    pub is_fulltext: bool,
    pub restricted: bool,
    pub restriction: Option<&'a str>,
    pub readable_items: i64,
    pub content_hash: &'a str,
    pub excerpt: Option<&'a str>,
    pub text: Option<&'a str>,
    pub images: &'a [ImageRef],
    pub links: &'a [LinkRef],
    pub search_snippet: bool,
    pub ai_inferred: bool,
}

pub fn compress(text: &str) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    if std::io::Write::write_all(&mut encoder, text.as_bytes()).is_ok() {
        if let Ok(bytes) = encoder.finish() {
            return bytes;
        }
    }
    text.as_bytes().to_vec()
}

/// Accepts both gzip bodies and (legacy / incompressible) plain UTF-8.
pub fn decompress(bytes: &[u8]) -> Option<String> {
    if bytes.starts_with(&[0x1f, 0x8b]) {
        let mut out = String::new();
        let ok = flate2::read::GzDecoder::new(bytes).read_to_string(&mut out).is_ok();
        return ok.then_some(out);
    }
    String::from_utf8(bytes.to_vec()).ok()
}

/// Extracted text of an evidence row, if the body is still stored.
pub fn text_of(row: &EvidenceRow) -> Option<String> {
    row.content.as_deref().and_then(decompress)
}

fn excerpt_of(text: &str, given: Option<&str>) -> Option<String> {
    if let Some(e) = given.filter(|e| !e.trim().is_empty()) {
        return Some(e.chars().take(600).collect());
    }
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    (!flat.is_empty()).then(|| flat.chars().take(600).collect())
}

pub async fn insert(conn: &mut SqliteConnection, e: &NewEvidence<'_>) -> Result<()> {
    let body = e.text.filter(|t| !t.trim().is_empty()).map(compress);
    let excerpt = e.text.and_then(|t| excerpt_of(t, e.excerpt));
    sqlx::query(
        "INSERT INTO evidence (id, run_id, task_id, source_id, url, final_url, discovered_from, link_grounded, fetch_method, fetched_at, http_status, title, author, published_at, language, kind, \
         is_fulltext, restricted, restriction, readable_items, content_hash, excerpt, content, has_images, images, links, search_snippet, ai_inferred, body_dropped, created_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?)",
    )
    .bind(e.id)
    .bind(e.run_id)
    .bind(e.task_id)
    .bind(e.source_id)
    .bind(e.url)
    .bind(e.final_url)
    .bind(e.discovered_from)
    .bind(e.link_grounded)
    .bind(e.fetch_method)
    .bind(now_sql())
    .bind(e.http_status)
    .bind(e.title)
    .bind(e.author)
    .bind(e.published_at)
    .bind(e.language)
    .bind(e.kind)
    .bind(e.is_fulltext)
    .bind(e.restricted)
    .bind(e.restriction)
    .bind(e.readable_items)
    .bind(e.content_hash)
    .bind(excerpt)
    .bind(body)
    .bind(!e.images.is_empty())
    .bind(j(e.images))
    .bind(j(e.links))
    .bind(e.search_snippet)
    .bind(e.ai_inferred)
    .bind(now_sql())
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn get(db: &Db, id: &str) -> Result<Option<EvidenceRow>> {
    Ok(sqlx::query_as("SELECT * FROM evidence WHERE id = ?").bind(id).fetch_optional(db.pool()).await?)
}

pub async fn get_many(db: &Db, ids: &[String]) -> Result<Vec<EvidenceRow>> {
    let mut rows = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(r) = get(db, id).await? {
            rows.push(r);
        }
    }
    Ok(rows)
}

pub async fn list_task(db: &Db, task_id: &str) -> Result<Vec<EvidenceRow>> {
    Ok(sqlx::query_as("SELECT * FROM evidence WHERE task_id = ? ORDER BY created_at").bind(task_id).fetch_all(db.pool()).await?)
}

pub async fn list_run(db: &Db, run_id: &str, limit: i64) -> Result<Vec<EvidenceRow>> {
    Ok(sqlx::query_as("SELECT * FROM evidence WHERE run_id = ? ORDER BY created_at LIMIT ?").bind(run_id).bind(limit).fetch_all(db.pool()).await?)
}

/// The evidence a `link_ref` points at: the link must exist in a saved page
/// so that "came from the official page's links" is a recorded fact.
pub async fn link_lookup(db: &Db, evidence_id: &str, url: &str) -> Result<Option<(EvidenceRow, LinkRef)>> {
    let Some(row) = get(db, evidence_id).await? else { return Ok(None) };
    let needle = url.trim();
    let found = row.links.iter().find(|l| l.url == needle).cloned();
    Ok(found.map(|l| (row, l)))
}

pub async fn find_by_url(db: &Db, run_id: &str, url: &str) -> Result<Vec<EvidenceRow>> {
    Ok(sqlx::query_as("SELECT * FROM evidence WHERE run_id = ? AND (url = ? OR final_url = ?) ORDER BY created_at")
        .bind(run_id)
        .bind(url)
        .bind(url)
        .fetch_all(db.pool())
        .await?)
}

/// Content hashes already stored for a task — lets the supervisor tell new
/// material from a re-read of the same page.
pub async fn hashes_task(db: &Db, task_id: &str) -> Result<Vec<String>> {
    let rows: Vec<(String,)> = sqlx::query_as("SELECT DISTINCT content_hash FROM evidence WHERE task_id = ?").bind(task_id).fetch_all(db.pool()).await?;
    Ok(rows.into_iter().map(|(h,)| h).collect())
}

/// How many evidence rows in the run carry `hash` (0 = new content).
pub async fn count_hash(db: &Db, run_id: &str, hash: &str) -> Result<i64> {
    let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM evidence WHERE run_id = ? AND content_hash = ?").bind(run_id).bind(hash).fetch_one(db.pool()).await?;
    Ok(n)
}

/// The oldest evidence of the run with this content hash, if any: what a
/// re-read of the same page should point at instead of counting as new.
pub async fn find_by_hash(db: &Db, run_id: &str, hash: &str) -> Result<Option<String>> {
    let row: Option<(String,)> = sqlx::query_as("SELECT id FROM evidence WHERE run_id = ? AND content_hash = ? AND restricted = 0 ORDER BY created_at LIMIT 1")
        .bind(run_id)
        .bind(hash)
        .fetch_optional(db.pool())
        .await?;
    Ok(row.map(|(id,)| id))
}

/// `(all, usable, restricted)` evidence rows of a task.
pub async fn counts_task(db: &Db, task_id: &str) -> Result<(i64, i64, i64)> {
    let row: (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*), sum(CASE WHEN restricted = 0 THEN 1 ELSE 0 END), sum(CASE WHEN restricted = 1 THEN 1 ELSE 0 END) FROM evidence WHERE task_id = ?",
    )
    .bind(task_id)
    .fetch_one(db.pool())
    .await?;
    Ok(row)
}

/// `(method, count)` for a run: `http`, `search`, `render`, …
pub async fn counts_by_method(db: &Db, run_id: &str) -> Result<Vec<(String, i64)>> {
    let rows: Vec<(Option<String>, i64)> = sqlx::query_as("SELECT fetch_method, count(*) FROM evidence WHERE run_id = ? GROUP BY fetch_method")
        .bind(run_id)
        .fetch_all(db.pool())
        .await?;
    Ok(rows.into_iter().map(|(m, n)| (m.unwrap_or_default(), n)).collect())
}

/// Retention: deletes bodies older than `before`, keeps metadata.
pub async fn drop_bodies(db: &Db, before: &str) -> Result<u64> {
    let r = sqlx::query("UPDATE evidence SET content = NULL, body_dropped = 1 WHERE created_at < ? AND content IS NOT NULL")
        .bind(before)
        .execute(db.pool())
        .await?;
    Ok(r.rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::LazyLock;

    static IMAGE: LazyLock<Vec<ImageRef>> = LazyLock::new(|| vec![ImageRef { url: "https://vendor.example/poster.png".into(), alt: "poster".into() }]);
    static LINKS: LazyLock<Vec<LinkRef>> =
        LazyLock::new(|| vec![LinkRef { url: "https://vendor.example/events/dec".into(), text: "活动中心".into(), hint: "activity".into() }]);

    fn sample<'a>(id: &'a str, text: &'a str) -> NewEvidence<'a> {
        NewEvidence {
            id,
            run_id: Some("run-1"),
            task_id: Some("task-1"),
            source_id: Some("SRC-1"),
            url: "https://vendor.example/news/dec",
            final_url: Some("https://vendor.example/news/dec"),
            discovered_from: Some("ev-parent"),
            link_grounded: true,
            fetch_method: fetch_method::HTTP,
            http_status: Some(200),
            title: Some("十二月活动"),
            author: None,
            published_at: Some("2026-12-03T10:00:00.000Z"),
            language: Some("zh"),
            kind: kind::PAGE,
            is_fulltext: true,
            restricted: false,
            restriction: None,
            readable_items: 1,
            content_hash: "h1",
            excerpt: None,
            text: Some(text),
            images: &IMAGE,
            links: &LINKS,
            search_snippet: false,
            ai_inferred: false,
        }
    }

    #[tokio::test]
    async fn stores_compressed_bodies_and_keeps_metadata_after_retention() {
        let db = Db::open_memory().await.unwrap();
        let text = "Qoder 十二月签到活动，每日签到可领取 100 积分。".repeat(40);
        let mut conn = db.pool().acquire().await.unwrap();
        insert(&mut conn, &sample("ev-1", &text)).await.unwrap();
        insert(&mut conn, &sample("ev-2", "")).await.unwrap();
        drop(conn);

        let row = get(&db, "ev-1").await.unwrap().unwrap();
        assert_eq!(text_of(&row).as_deref(), Some(text.as_str()));
        assert!(row.content.as_ref().unwrap().len() < text.len() / 2, "body must be compressed");
        assert!(row.has_images && row.link_grounded);
        assert_eq!(row.images.len(), 1);
        assert_eq!(row.links[0].hint, "activity");
        assert_eq!(row.excerpt.as_deref().map(|e| e.chars().count()), Some(600), "excerpt is derived when not given");
        assert_eq!(decompress(b"plain utf-8 \xe4\xb8\xad".as_slice()).as_deref(), Some("plain utf-8 中"));

        let empty = get(&db, "ev-2").await.unwrap().unwrap();
        assert!(empty.content.is_none() && empty.excerpt.is_none());

        // link_ref grounding only works for links that are really in the page.
        assert!(link_lookup(&db, "ev-1", "https://vendor.example/events/dec").await.unwrap().is_some());
        assert!(link_lookup(&db, "ev-1", "https://evil.example/").await.unwrap().is_none());
        assert!(link_lookup(&db, "missing", "https://vendor.example/events/dec").await.unwrap().is_none());

        assert_eq!(hashes_task(&db, "task-1").await.unwrap(), vec!["h1".to_string()]);
        assert_eq!(count_hash(&db, "run-1", "h1").await.unwrap(), 2);
        assert_eq!(counts_task(&db, "task-1").await.unwrap(), (2, 2, 0));
        assert_eq!(counts_by_method(&db, "run-1").await.unwrap(), vec![("http".to_string(), 2)]);
        assert_eq!(find_by_url(&db, "run-1", "https://vendor.example/news/dec").await.unwrap().len(), 2);

        assert_eq!(drop_bodies(&db, "2999-01-01T00:00:00.000Z").await.unwrap(), 1);
        let row = get(&db, "ev-1").await.unwrap().unwrap();
        assert!(row.body_dropped && row.content.is_none() && text_of(&row).is_none());
        assert!(row.excerpt.is_some() && row.content_hash == "h1", "metadata survives for reports that cite it");
    }

    #[test]
    fn round_trips_unicode_and_empty_text() {
        for t in ["", "中文 English 🎁", &"x".repeat(100_000)] {
            assert_eq!(decompress(&compress(t)).as_deref(), Some(t));
        }
    }
}
