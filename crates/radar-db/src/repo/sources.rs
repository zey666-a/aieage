//! Source registry: candidates, lifecycle, versions, health and scheduling.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::models::{ProductRow, SourceRow, SourceStrategy, SourceVersionRow};
use crate::{now_sql, Db};

/// Current version of the embedded seed file. Bump when the seed changes;
/// sources that the user has not modified are then refreshed on import.
pub const SEED_VERSION: i64 = 1;
/// The 300-candidate seed shipped with the project (public data, no secrets).
pub const SEED_SOURCES_JSON: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/ai_egg_sources_300.json"));

pub mod lifecycle {
    pub const CANDIDATE: &str = "candidate";
    pub const VALIDATING: &str = "validating";
    pub const READY: &str = "ready";
    pub const UNAVAILABLE: &str = "unavailable";
    pub const ENABLED: &str = "enabled";
    pub const DISABLED: &str = "disabled";
    pub const DEGRADED: &str = "degraded";
    pub const COOLING: &str = "cooling";
    pub const RETIRED: &str = "retired";
}

pub mod health {
    pub const OK: &str = "ok";
    pub const DEGRADED: &str = "degraded";
    pub const COOLING: &str = "cooling";
    pub const DOWN: &str = "down";
    pub const UNKNOWN: &str = "unknown";
}

pub mod verification {
    pub const UNVERIFIED: &str = "unverified";
    pub const PENDING: &str = "pending";
    pub const VERIFIED: &str = "verified";
    pub const FAILED: &str = "failed";
}

/// Map seed category (Chinese) to a stable internal key.
pub fn category_key(label: &str) -> &'static str {
    match label {
        "福利聚合" => "aggregator",
        "国内厂商" => "vendor_cn",
        "海外厂商" => "vendor_global",
        "媒体资讯" => "media",
        "社区讨论" => "community",
        "公众号监控" => "wechat",
        "小红书监控" => "xiaohongshu",
        "主动发现" => "discovery",
        other => match other {
            "aggregator" => "aggregator",
            "vendor_cn" => "vendor_cn",
            "vendor_global" => "vendor_global",
            "media" => "media",
            "community" => "community",
            "wechat" => "wechat",
            "xiaohongshu" => "xiaohongshu",
            "discovery" => "discovery",
            _ => "other",
        },
    }
}

pub fn category_label(key: &str) -> &'static str {
    match key {
        "aggregator" => "福利聚合",
        "vendor_cn" => "国内厂商",
        "vendor_global" => "海外厂商",
        "media" => "媒体资讯",
        "community" => "社区讨论",
        "wechat" => "公众号监控",
        "xiaohongshu" => "小红书监控",
        "discovery" => "主动发现",
        _ => "其他",
    }
}

pub const CATEGORIES: &[&str] = &["aggregator", "vendor_cn", "vendor_global", "media", "community", "wechat", "xiaohongshu", "discovery"];

/// Sources whose targets are accounts/searches rather than web addresses.
pub fn is_account_category(category: &str) -> bool {
    matches!(category, "wechat" | "xiaohongshu")
}

/// Sources that need an authorised media data provider to be checkable.
pub fn requires_media_provider(category: &str) -> Option<&'static str> {
    match category {
        "wechat" => Some("wechat"),
        "xiaohongshu" => Some("xiaohongshu"),
        _ => None,
    }
}

const TWO_LEVEL_SUFFIXES: &[&str] = &[
    "co.uk", "org.uk", "ac.uk", "gov.uk", "me.uk", "com.cn", "net.cn", "org.cn", "gov.cn", "edu.cn", "ac.cn", "com.au", "net.au",
    "org.au", "co.jp", "ne.jp", "or.jp", "ac.jp", "co.kr", "or.kr", "com.tw", "org.tw", "com.hk", "org.hk", "com.sg", "com.br",
    "com.mx", "co.in", "net.in", "co.nz", "com.tr", "com.ar", "co.za", "com.ru", "com.es", "co.id", "com.my", "com.ph", "com.vn",
    "com.ua", "com.pl", "com.pt", "com.eg", "com.sa", "com.ng", "com.pk", "com.bd", "com.lk",
];

/// Best-effort registrable domain (`www.qoder.cn` → `qoder.cn`,
/// `platform.stability.ai` → `stability.ai`). Used to decide whether a host is
/// an official vendor domain; the registry's `official_domains` is editable.
pub fn registrable_domain(host: &str) -> String {
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() <= 2 {
        return host;
    }
    let last_two = labels[labels.len() - 2..].join(".");
    if TWO_LEVEL_SUFFIXES.contains(&last_two.as_str()) && labels.len() >= 3 {
        labels[labels.len() - 3..].join(".")
    } else {
        last_two
    }
}

/// Extracts the product/brand from a source name (`Qoder · 公众号` → `Qoder`).
pub fn product_from_name(name: &str) -> String {
    name.split(" · ").next().unwrap_or(name).trim().to_string()
}

#[derive(Debug, Clone, Deserialize)]
pub struct SeedEntry {
    pub id: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub region: Option<String>,
    pub name: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default = "default_adapter")]
    pub adapter: String,
    #[serde(default = "default_priority")]
    pub priority: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub monitor: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

fn default_adapter() -> String {
    "official_web".into()
}
fn default_priority() -> String {
    "P1".into()
}

fn normalize_entry(mut e: SeedEntry) -> Result<SeedEntry> {
    e.id = e.id.trim().to_string();
    e.name = e.name.trim().to_string();
    if e.id.is_empty() || e.name.is_empty() {
        anyhow::bail!("entry is missing id or name");
    }
    if e.id.len() > 64 || !e.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        anyhow::bail!("invalid id `{}` (letters, digits, - and _ only)", e.id);
    }
    e.url = e.url.map(|u| u.trim().to_string()).filter(|u| !u.is_empty());
    if let Some(u) = &e.url {
        let parsed = url::Url::parse(u).with_context(|| format!("{}: invalid url", e.id))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            anyhow::bail!("{}: only http(s) urls are supported", e.id);
        }
    }
    if !matches!(e.priority.as_str(), "P0" | "P1" | "P2") {
        e.priority = "P1".into();
    }
    Ok(e)
}

#[derive(Debug, Default, Serialize)]
pub struct SeedStats {
    pub inserted: usize,
    pub updated: usize,
    pub skipped: usize,
    pub invalid: usize,
    pub errors: Vec<String>,
}

/// Imports the embedded 300-candidate seed (idempotent).
pub async fn import_seed(db: &Db) -> Result<SeedStats> {
    let file: serde_json::Value = serde_json::from_str(SEED_SOURCES_JSON).context("embedded seed file is not valid JSON")?;
    let entries: Vec<SeedEntry> = serde_json::from_value(file["sources"].clone()).context("seed file has no `sources` array")?;
    import_entries(db, entries, "seed").await
}

/// Imports (upserts) entries. With `source = "seed"` user-modified sources are
/// never overwritten and only older seed versions are refreshed; with
/// `"admin"` every written row is marked as user-modified.
pub async fn import_entries(db: &Db, entries: Vec<SeedEntry>, source: &str) -> Result<SeedStats> {
    let mut stats = SeedStats::default();
    let mut tx = db.write().await?;
    let now = now_sql();
    for raw in entries {
        let e = match normalize_entry(raw) {
            Ok(e) => e,
            Err(err) => {
                stats.invalid += 1;
                stats.errors.push(err.to_string());
                continue;
            }
        };
        let category = category_key(&e.category);
let _ = is_account_category(category);
        let product = match category {
            "vendor_cn" | "vendor_global" => Some(product_from_name(&e.name)),
            "aggregator" | "discovery" | "wechat" | "xiaohongshu" => None,
            _ => None,
        };
        let official_domains: Vec<String> = match (category, &e.url) {
            ("vendor_cn" | "vendor_global", Some(u)) => url::Url::parse(u)
                .ok()
                .and_then(|p| p.host_str().map(registrable_domain))
                .into_iter()
                .collect(),
            _ => Vec::new(),
        };
        let status_note = e.status.clone().unwrap_or_else(|| "候选入口·待接入验证".to_string());

        let existing: Option<SourceRow> = sqlx::query_as("SELECT * FROM sources WHERE id = ?").bind(&e.id).fetch_optional(&mut *tx).await?;
        match existing {
            None => {
                sqlx::query(
                    "INSERT INTO sources (id, name, category, region, adapter, target_url, account_handle, product, official_domains, priority, monitor_scope, check_interval_hours, strategies, lifecycle, health, verification_status, verification_note, enabled, user_modified, seed_version, config_version, consecutive_failures, origin, created_at, updated_at) \
                     VALUES (?, ?, ?, ?, ?, ?, NULL, ?, ?, ?, ?, 24, '[]', 'candidate', 'unknown', 'unverified', ?, 0, ?, ?, 1, 0, ?, ?, ?)",
                )
                .bind(&e.id)
                .bind(&e.name)
                .bind(category)
                .bind(&e.region)
                .bind(&e.adapter)
                .bind(&e.url)
                .bind(product.as_deref())
                .bind(j(&official_domains))
                .bind(&e.priority)
                .bind(&e.monitor)
                .bind(&status_note)
                .bind(source != "seed")
                .bind(if source == "seed" { SEED_VERSION } else { 0 })
                .bind(source)
                .bind(&now)
                .bind(&now)
                .execute(&mut *tx)
                .await?;
                if let (Some(product), Some(domain)) = (product, official_domains.first()) {
                    upsert_product_tx(&mut tx, &product, &[], std::slice::from_ref(domain), e.region.as_deref(), &now).await?;
                }
                stats.inserted += 1;
            }
            Some(row) => {
                if source != "seed" {
                    // Explicit admin import: overwrite and protect from seeds.
                    sqlx::query(
                        "UPDATE sources SET name = ?, category = ?, region = COALESCE(?, region), adapter = ?, target_url = ?, priority = ?, monitor_scope = COALESCE(?, monitor_scope), user_modified = 1, updated_at = ? WHERE id = ?",
                    )
                    .bind(&e.name).bind(category).bind(&e.region).bind(&e.adapter).bind(&e.url).bind(&e.priority).bind(&e.monitor).bind(&now).bind(&e.id)
                    .execute(&mut *tx).await?;
                    record_version_tx(&mut tx, &e.id, &row, source, Some("admin import"), None, &now).await?;
                    stats.updated += 1;
                } else if row.user_modified || row.seed_version >= SEED_VERSION {
                    stats.skipped += 1;
                } else {
                    // Refresh seed-controlled fields; runtime state is preserved.
                    sqlx::query(
                        "UPDATE sources SET name = ?, category = ?, region = COALESCE(?, region), adapter = ?, target_url = ?, priority = ?, monitor_scope = COALESCE(?, monitor_scope), seed_version = ?, updated_at = ? WHERE id = ?",
                    )
                    .bind(&e.name).bind(category).bind(&e.region).bind(&e.adapter).bind(&e.url).bind(&e.priority).bind(&e.monitor).bind(SEED_VERSION).bind(&now).bind(&e.id)
                    .execute(&mut *tx).await?;
                    stats.updated += 1;
                }
            }
        }
    }
    tx.commit().await?;
    Ok(stats)
}

fn j<T: Serialize>(v: &T) -> String {
    crate::j(v)
}

async fn record_version_tx(tx: &mut crate::Tx, source_id: &str, row: &SourceRow, changed_by: &str, reason: Option<&str>, change_id: Option<&str>, now: &str) -> Result<()> {
    let config = serde_json::json!({
        "name": row.name, "category": row.category, "adapter": row.adapter, "target_url": row.target_url,
        "account_handle": row.account_handle, "product": row.product, "official_domains": row.official_domains.0,
        "priority": row.priority, "monitor_scope": row.monitor_scope, "check_interval_hours": row.check_interval_hours,
        "strategies": row.strategies.0,
    });
    sqlx::query("INSERT INTO source_versions (id, source_id, version, config, changed_by, reason, config_change_id, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)")
        .bind(radar_core::ids::new_id("srcv"))
        .bind(source_id)
        .bind(row.config_version)
        .bind(j(&config))
        .bind(changed_by)
        .bind(reason)
        .bind(change_id)
        .bind(now)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub async fn list_all(db: &Db) -> Result<Vec<SourceRow>> {
    let sql = "SELECT * FROM sources ORDER BY category, priority, name";
    Ok(sqlx::query_as(sql).fetch_all(db.pool()).await?)
}

pub async fn list_by_category(db: &Db, category: &str) -> Result<Vec<SourceRow>> {
    let sql = "SELECT * FROM sources WHERE category = ? AND lifecycle <> 'retired' ORDER BY priority, name";
    Ok(sqlx::query_as(sql).bind(category).fetch_all(db.pool()).await?)
}

pub async fn get(db: &Db, id: &str) -> Result<Option<SourceRow>> {
    let sql = "SELECT * FROM sources WHERE id = ?";
    Ok(sqlx::query_as(sql).bind(id).fetch_optional(db.pool()).await?)
}

pub async fn get_tx(tx: &mut crate::Tx, id: &str) -> Result<Option<SourceRow>> {
    let sql = "SELECT * FROM sources WHERE id = ?";
    Ok(sqlx::query_as(sql).bind(id).fetch_optional(&mut **tx).await?)
}

pub async fn find_by_target_host(db: &Db, host: &str) -> Result<Vec<SourceRow>> {
    let like = format!("%://{host}/%");
    let like2 = format!("%://{host}%");
    let sql = "SELECT * FROM sources WHERE target_url LIKE ? OR target_url LIKE ? LIMIT 20";
    Ok(sqlx::query_as(sql).bind(like).bind(like2).fetch_all(db.pool()).await?)
}

pub async fn count(db: &Db) -> Result<i64> {
    let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM sources").fetch_one(db.pool()).await?;
    Ok(n)
}

/// Enabled, verified and due for a check at `now`.
pub async fn list_due(db: &Db, now: &str) -> Result<Vec<SourceRow>> {
    let sql = "SELECT * FROM sources WHERE enabled = 1 AND lifecycle = 'enabled' AND (next_due_at IS NULL OR next_due_at <= ?) AND retired_at IS NULL ORDER BY priority, id";
    Ok(sqlx::query_as(sql).bind(now).fetch_all(db.pool()).await?)
}

/// Every source that is enabled and verified regardless of due time.
/// Enabled sources that belong to one product (normalised comparison).
pub async fn list_by_product(db: &Db, product: &str) -> Result<Vec<SourceRow>> {
    let key = normalize_product(product);
    let all = list_enabled(db).await?;
    Ok(all.into_iter().filter(|s| s.product.as_deref().map(normalize_product) == Some(key.clone())).collect())
}

pub async fn list_enabled(db: &Db) -> Result<Vec<SourceRow>> {
    let sql = "SELECT * FROM sources WHERE enabled = 1 AND lifecycle IN ('enabled', 'degraded', 'cooling') AND retired_at IS NULL ORDER BY priority, id";
    Ok(sqlx::query_as(sql).fetch_all(db.pool()).await?)
}

pub async fn list_candidates(db: &Db) -> Result<Vec<SourceRow>> {
    let sql = "SELECT * FROM sources WHERE lifecycle = 'candidate' ORDER BY category, id";
    Ok(sqlx::query_as(sql).fetch_all(db.pool()).await?)
}

pub struct NewSource {
    pub id: String,
    pub name: String,
    pub category: String,
    pub adapter: String,
    pub target_url: Option<String>,
    pub account_handle: Option<String>,
    pub product: Option<String>,
    pub region: Option<String>,
    pub priority: String,
    pub monitor_scope: Option<String>,
    pub official_domains: Vec<String>,
    pub origin: String,
    pub user_modified: bool,
    pub verification_note: Option<String>,
}

pub async fn insert(db: &Db, n: NewSource) -> Result<SourceRow> {
    let now = now_sql();
    let mut tx = db.write().await?;
    sqlx::query(
        "INSERT INTO sources (id, name, category, region, adapter, target_url, account_handle, product, official_domains, priority, monitor_scope, check_interval_hours, strategies, lifecycle, health, verification_status, verification_note, enabled, user_modified, seed_version, config_version, consecutive_failures, origin, created_at, updated_at)          VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 24, '[]', 'candidate', 'unknown', 'unverified', ?, 0, ?, 0, 1, 0, ?, ?, ?)",
    )
    .bind(&n.id).bind(&n.name).bind(&n.category).bind(&n.region).bind(&n.adapter).bind(&n.target_url).bind(&n.account_handle)
    .bind(&n.product).bind(j(&n.official_domains)).bind(&n.priority).bind(&n.monitor_scope).bind(&n.verification_note)
    .bind(n.user_modified).bind(&n.origin).bind(&now).bind(&now)
    .execute(&mut *tx).await?;
    let row: SourceRow = sqlx::query_as("SELECT * FROM sources WHERE id = ?").bind(&n.id).fetch_one(&mut *tx).await?;
    record_version_tx(&mut tx, &n.id, &row, &n.origin, Some("created"), None, &now).await?;
    if let (Some(product), Some(domain)) = (&row.product, row.official_domains.0.first()) {
        upsert_product_tx(&mut tx, product, &[], std::slice::from_ref(domain), row.region.as_deref(), &now).await?;
    }
    tx.commit().await?;
    Ok(row)
}

const PATCHABLE: &[&str] = &["target_url", "account_handle", "priority", "check_interval_hours", "monitor_scope", "strategies", "name", "product", "official_domains", "region", "adapter", "category"];

/// Validates and applies a partial configuration change as a **new version**.
/// `patch` is a JSON object whose keys are limited to [`PATCHABLE`].
pub async fn update_config(db: &Db, id: &str, patch: &Value, changed_by: &str, reason: Option<&str>, change_id: Option<&str>) -> Result<SourceRow> {
    let Some(obj) = patch.as_object() else { anyhow::bail!("patch must be a JSON object") };
    for key in obj.keys() {
        if !PATCHABLE.contains(&key.as_str()) {
            anyhow::bail!("field `{key}` cannot be changed through a configuration patch");
        }
    }
    let mut tx = db.write().await?;
    let now = now_sql();
    let sql = "SELECT * FROM sources WHERE id = ?";
    let row: SourceRow = sqlx::query_as(sql).bind(id).fetch_optional(&mut *tx).await?.with_context(|| format!("source {id} not found"))?;

    let mut name = row.name.clone();
    let mut category = row.category.clone();
    let mut region = row.region.clone();
    let mut adapter = row.adapter.clone();
    let mut target_url = row.target_url.clone();
    let mut account_handle = row.account_handle.clone();
    let mut product = row.product.clone();
    let mut official_domains = row.official_domains.0.clone();
    let mut priority = row.priority.clone();
    let mut monitor_scope = row.monitor_scope.clone();
    let mut interval = row.check_interval_hours;

    if let Some(v) = obj.get("name") {
        name = v.as_str().context("name must be a string")?.trim().to_string();
        anyhow::ensure!(!name.is_empty(), "name cannot be empty");
    }
    if let Some(v) = obj.get("category") {
        category = v.as_str().context("category must be a string")?.to_string();
        anyhow::ensure!(CATEGORIES.contains(&category.as_str()), "unknown category");
    }
    if let Some(v) = obj.get("region") {
        region = v.as_str().map(str::to_string);
    }
    if let Some(v) = obj.get("adapter") {
        adapter = v.as_str().context("adapter must be a string")?.to_string();
    }
    if let Some(v) = obj.get("target_url") {
        target_url = match v.as_str() {
            Some(u) if !u.trim().is_empty() => {
                let parsed = url::Url::parse(u.trim()).context("target_url is not a valid URL")?;
                anyhow::ensure!(matches!(parsed.scheme(), "http" | "https"), "target_url must be http(s)");
                Some(u.trim().to_string())
            }
            _ => None,
        };
    }
    if let Some(v) = obj.get("account_handle") {
        account_handle = v.as_str().map(str::to_string);
    }
    if let Some(v) = obj.get("product") {
        product = v.as_str().map(str::to_string);
    }
    if let Some(v) = obj.get("official_domains") {
        official_domains = serde_json::from_value::<Vec<String>>(v.clone()).context("official_domains must be an array of strings")?;
    }
    if let Some(v) = obj.get("priority") {
        priority = v.as_str().context("priority must be a string")?.to_string();
        anyhow::ensure!(matches!(priority.as_str(), "P0" | "P1" | "P2"), "priority must be P0, P1 or P2");
    }
    if let Some(v) = obj.get("monitor_scope") {
        monitor_scope = v.as_str().map(str::to_string);
    }
    if let Some(v) = obj.get("check_interval_hours") {
        interval = v.as_i64().context("check_interval_hours must be an integer")?;
    }
    let mut strategies = row.strategies.0.clone();
    if let Some(v) = obj.get("strategies") {
        strategies = serde_json::from_value::<Vec<SourceStrategy>>(v.clone()).context("strategies must be an array of {kind, url, enabled, note}")?;
        for s in &strategies {
            if let Some(u) = &s.url {
                let parsed = url::Url::parse(u).context("strategy url is not a valid URL")?;
                anyhow::ensure!(matches!(parsed.scheme(), "http" | "https"), "strategy url must be http(s)");
            }
        }
    }

    let by_agent = changed_by.starts_with("agent:");
    sqlx::query(
        "UPDATE sources SET name = ?, category = ?, region = ?, adapter = ?, target_url = ?, account_handle = ?, product = ?, official_domains = ?, priority = ?, monitor_scope = ?, check_interval_hours = ?, strategies = ?, config_version = config_version + 1, user_modified = CASE WHEN ? THEN user_modified ELSE 1 END, updated_at = ? WHERE id = ?",
    )
    .bind(&name).bind(&category).bind(&region).bind(&adapter).bind(&target_url).bind(&account_handle).bind(&product)
    .bind(j(&official_domains)).bind(&priority).bind(&monitor_scope).bind(interval).bind(j(&strategies)).bind(by_agent).bind(&now).bind(id)
    .execute(&mut *tx).await?;

    let updated: SourceRow = sqlx::query_as(sql).bind(id).fetch_one(&mut *tx).await?;
    // Seed-imported sources have no initial snapshot: record the previous state
    // first so that every applied change can be rolled back.
    let prev_recorded: Option<(i64,)> = sqlx::query_as("SELECT version FROM source_versions WHERE source_id = ? AND version = ?")
        .bind(id)
        .bind(row.config_version)
        .fetch_optional(&mut *tx)
        .await?;
    if prev_recorded.is_none() {
        record_version_tx(&mut tx, id, &row, "system", Some("snapshot before change"), None, &now).await?;
    }
    record_version_tx(&mut tx, id, &updated, changed_by, reason, change_id, &now).await?;
    if let (Some(p), Some(d)) = (&updated.product, updated.official_domains.0.first()) {
        upsert_product_tx(&mut tx, p, &[], std::slice::from_ref(d), updated.region.as_deref(), &now).await?;
    }
    tx.commit().await?;
    Ok(updated)
}

pub async fn set_enabled(db: &Db, id: &str, enabled: bool) -> Result<Option<SourceRow>> {
    let now = now_sql();
    sqlx::query("UPDATE sources SET enabled = ?, lifecycle = CASE WHEN ? = 1 THEN 'enabled' WHEN lifecycle IN ('enabled', 'degraded', 'cooling') THEN 'disabled' ELSE lifecycle END, user_modified = 1, updated_at = ? WHERE id = ?")
        .bind(enabled).bind(enabled).bind(&now).bind(id).execute(db.pool()).await?;
    get(db, id).await
}

pub async fn set_lifecycle(db: &Db, id: &str, lifecycle: &str) -> Result<()> {
    let now = now_sql();
    sqlx::query("UPDATE sources SET lifecycle = ?, updated_at = ? WHERE id = ?").bind(lifecycle).bind(&now).bind(id).execute(db.pool()).await?;
    Ok(())
}

pub async fn set_lifecycle_many(db: &Db, ids: &[String], lifecycle: &str) -> Result<u64> {
    let now = now_sql();
    let mut tx = db.write().await?;
    let mut n = 0u64;
    for id in ids {
        let r = sqlx::query("UPDATE sources SET lifecycle = ?, updated_at = ? WHERE id = ?").bind(lifecycle).bind(&now).bind(id).execute(&mut *tx).await?;
        n += r.rows_affected();
    }
    tx.commit().await?;
    Ok(n)
}

pub async fn set_verification(db: &Db, id: &str, status: &str, note: Option<&str>, lifecycle: Option<&str>) -> Result<()> {
    let now = now_sql();
    sqlx::query("UPDATE sources SET verification_status = ?, verification_note = ?, lifecycle = COALESCE(?, lifecycle), updated_at = ? WHERE id = ?")
        .bind(status).bind(note).bind(lifecycle).bind(&now).bind(id).execute(db.pool()).await?;
    Ok(())
}

pub async fn set_health(db: &Db, id: &str, health: &str) -> Result<()> {
    let now = now_sql();
    sqlx::query("UPDATE sources SET health = ?, updated_at = ? WHERE id = ?").bind(health).bind(&now).bind(id).execute(db.pool()).await?;
    Ok(())
}

pub async fn record_success(db: &Db, id: &str, at: &str, next_due: Option<&str>) -> Result<()> {
    sqlx::query("UPDATE sources SET last_success_at = ?, consecutive_failures = 0, health = 'ok', lifecycle = CASE WHEN lifecycle IN ('enabled', 'degraded', 'cooling') THEN 'enabled' ELSE lifecycle END, next_due_at = COALESCE(?, next_due_at), updated_at = ? WHERE id = ?")
        .bind(at).bind(next_due).bind(at).bind(id).execute(db.pool()).await?;
    Ok(())
}

pub async fn record_failure(db: &Db, id: &str, at: &str, category: &str) -> Result<()> {
    sqlx::query("UPDATE sources SET last_failure_at = ?, last_error_category = ?, consecutive_failures = consecutive_failures + 1, health = 'degraded', lifecycle = CASE WHEN lifecycle = 'enabled' THEN 'degraded' ELSE lifecycle END, updated_at = ? WHERE id = ?")
        .bind(at).bind(category).bind(at).bind(id).execute(db.pool()).await?;
    Ok(())
}

pub async fn set_next_due(db: &Db, id: &str, at: Option<&str>) -> Result<()> {
    let now = now_sql();
    sqlx::query("UPDATE sources SET next_due_at = ?, updated_at = ? WHERE id = ?").bind(at).bind(&now).bind(id).execute(db.pool()).await?;
    Ok(())
}

pub async fn list_versions(db: &Db, source_id: &str) -> Result<Vec<SourceVersionRow>> {
    Ok(sqlx::query_as("SELECT * FROM source_versions WHERE source_id = ? ORDER BY version DESC LIMIT 50").bind(source_id).fetch_all(db.pool()).await?)
}

/// Restores the configuration of `version` and records it as a new version.
pub async fn rollback_to_version(db: &Db, source_id: &str, version: i64, changed_by: &str) -> Result<SourceRow> {
    let v: SourceVersionRow = sqlx::query_as("SELECT * FROM source_versions WHERE source_id = ? AND version = ?")
        .bind(source_id).bind(version).fetch_one(db.pool()).await.context("version not found")?;
    let config: Value = serde_json::from_str(&v.config)?;
    let mut patch = serde_json::Map::new();
    for key in ["name", "category", "adapter", "target_url", "account_handle", "product", "official_domains", "priority", "monitor_scope", "check_interval_hours", "strategies"] {
        if let Some(v) = config.get(key) {
            patch.insert(key.to_string(), v.clone());
        }
    }
    update_config(db, source_id, &Value::Object(patch), changed_by, Some(&format!("rollback to version {version}")), None).await
}

// ---------------------------------------------------------------------------
// Products (official domain registry used by verification grading)
// ---------------------------------------------------------------------------

async fn upsert_product_tx(tx: &mut crate::Tx, name: &str, aliases: &[String], domains: &[String], region: Option<&str>, now: &str) -> Result<()> {
    let key = normalize_product(name);
    let existing: Option<ProductRow> = sqlx::query_as("SELECT * FROM products WHERE name = ?").bind(&key).fetch_optional(&mut **tx).await?;
    match existing {
        None => {
            sqlx::query("INSERT INTO products (id, name, aliases, official_domains, region, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?)")
                .bind(radar_core::ids::new_id("prod")).bind(&key).bind(j(&aliases)).bind(j(&domains)).bind(region).bind(now).bind(now)
                .execute(&mut **tx).await?;
        }
        Some(p) => {
            let mut merged = p.official_domains.0.clone();
            for d in domains {
                if !merged.iter().any(|x| x.eq_ignore_ascii_case(d)) {
                    merged.push(d.clone());
                }
            }
            let mut merged_aliases = p.aliases.0.clone();
            for a in aliases {
                if !merged_aliases.contains(a) {
                    merged_aliases.push(a.clone());
                }
            }
            sqlx::query("UPDATE products SET official_domains = ?, aliases = ?, region = COALESCE(region, ?), updated_at = ? WHERE id = ?")
                .bind(j(&merged)).bind(j(&merged_aliases)).bind(region).bind(now).bind(&p.id)
                .execute(&mut **tx).await?;
        }
    }
    Ok(())
}

/// Lower-cases, trims and removes spaces/punctuation so that
/// `Qoder CN` and `qoder-cn` compare equal.
pub fn normalize_product(name: &str) -> String {
    name.to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub async fn list_products(db: &Db) -> Result<Vec<ProductRow>> {
    Ok(sqlx::query_as("SELECT * FROM products ORDER BY name").fetch_all(db.pool()).await?)
}

pub async fn upsert_product(db: &Db, name: &str, aliases: &[String], domains: &[String], region: Option<&str>) -> Result<()> {
    let mut tx = db.write().await?;
    upsert_product_tx(&mut tx, name, aliases, domains, region, &now_sql()).await?;
    tx.commit().await?;
    Ok(())
}

/// Official domains for a product name (or one of its aliases). Unknown
/// products return an empty list — they are never treated as official.
pub async fn official_domains_for(db: &Db, product: &str) -> Result<Vec<String>> {
    let key = normalize_product(product);
    let rows: Vec<ProductRow> = sqlx::query_as("SELECT * FROM products").fetch_all(db.pool()).await?;
    Ok(rows
        .into_iter()
        .filter(|p| p.name == key || p.aliases.0.iter().any(|a| normalize_product(a) == key) || key.contains(&p.name) || p.name.contains(&key))
        .flat_map(|p| p.official_domains.0)
        .collect())
}

#[derive(Debug, Default, Serialize)]
pub struct CategoryCounts {
    pub total: i64,
    pub enabled: i64,
    pub ready: i64,
    pub candidates: i64,
    pub unavailable: i64,
}

#[derive(Debug, Default, Serialize)]
pub struct SourceTotals {
    pub candidates: i64,
    pub enabled: i64,
    pub ready: i64,
    pub due_today: i64,
    pub verified_usable: i64,
}

#[derive(Debug, Default, Serialize)]
pub struct SourceSummary {
    pub by_category: std::collections::BTreeMap<String, CategoryCounts>,
    pub totals: SourceTotals,
}

pub async fn summary(db: &Db, now: &str) -> Result<SourceSummary> {
    let rows = list_all(db).await?;
    let due = list_due(db, now).await?.len() as i64;
    let mut s = SourceSummary::default();
    s.totals.due_today = due;
    for r in rows {
        let c = s.by_category.entry(category_label(&r.category).to_string()).or_default();
        c.total += 1;
        if r.enabled {
            c.enabled += 1;
            s.totals.enabled += 1;
        }
        match r.lifecycle.as_str() {
            lifecycle::CANDIDATE | lifecycle::VALIDATING => {
                c.candidates += 1;
                s.totals.candidates += 1;
            }
            lifecycle::READY => {
                c.ready += 1;
                s.totals.ready += 1;
            }
            lifecycle::UNAVAILABLE => c.unavailable += 1,
            _ => {}
        }
        if r.verification_status == verification::VERIFIED {
            s.totals.verified_usable += 1;
        }
    }
    Ok(s)
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registrable_domains() {
        assert_eq!(registrable_domain("www.qoder.cn"), "qoder.cn");
        assert_eq!(registrable_domain("platform.stability.ai"), "stability.ai");
        assert_eq!(registrable_domain("cloud.tencent.com"), "tencent.com");
        assert_eq!(registrable_domain("education.github.com"), "github.com");
        assert_eq!(registrable_domain("foo.co.uk"), "foo.co.uk");
        assert_eq!(registrable_domain("a.b.co.uk"), "b.co.uk");
        assert_eq!(registrable_domain("qoder.cn"), "qoder.cn");
    }

    #[test]
    fn category_and_product_helpers() {
        assert_eq!(category_key("公众号监控"), "wechat");
        assert_eq!(category_label("vendor_cn"), "国内厂商");
        assert!(is_account_category("xiaohongshu"));
        assert_eq!(product_from_name("Qoder · 公众号"), "Qoder");
        assert_eq!(normalize_product("  Qoder-CN  "), "qoder cn");
    }

    #[tokio::test]
    async fn seed_import_is_idempotent_and_protects_user_changes() {
        let db = Db::open_memory().await.unwrap();
        let first = import_seed(&db).await.unwrap();
        assert_eq!(first.inserted, 300, "errors: {:?}", first.errors);
        assert_eq!(count(&db).await.unwrap(), 300);
        let again = import_seed(&db).await.unwrap();
        assert_eq!((again.inserted, again.updated, again.skipped), (0, 0, 300));

        let s = get(&db, "SRC-001").await.unwrap().unwrap();
        assert!(!s.enabled);
        assert_eq!(s.lifecycle, "candidate");
        assert_eq!(s.category, "aggregator");

        // A user edit is never overwritten by a later seed import.
        let patched = update_config(&db, "SRC-001", &serde_json::json!({"priority": "P2"}), "admin:test", None, None).await.unwrap();
        assert_eq!(patched.priority, "P2");
        assert_eq!(patched.config_version, 2);
        assert!(patched.user_modified);
        let third = import_seed(&db).await.unwrap();
        assert_eq!((third.inserted, third.updated, third.skipped), (0, 0, 300));
        assert_eq!(get(&db, "SRC-001").await.unwrap().unwrap().priority, "P2");
        // snapshot of the previous state + the applied change
        assert_eq!(list_versions(&db, "SRC-001").await.unwrap().len(), 2);

        // Account-type candidates carry no URL and stay unverified.
        let wx = get(&db, "SRC-221").await.unwrap().unwrap();
        assert!(wx.target_url.is_none());
        assert_eq!(wx.category, "wechat");

        // Enabling an unverified source for the schedule: only enabled+verified are due.
        set_verification(&db, "SRC-001", "verified", Some("ok"), Some("ready")).await.unwrap();
        set_enabled(&db, "SRC-001", true).await.unwrap();
        assert_eq!(list_due(&db, "2026-12-05T00:00:00.000Z").await.unwrap().len(), 1);
        let sum = summary(&db, "2026-12-05T00:00:00.000Z").await.unwrap();
        assert_eq!(sum.totals.enabled, 1);
        assert_eq!(sum.totals.verified_usable, 1);
        assert_eq!(sum.totals.candidates, 299);

        // Official domains were derived for vendor sources.
        let domains = official_domains_for(&db, "Qoder").await.unwrap();
        assert!(domains.iter().any(|d| d == "qoder.cn"), "{domains:?}");
    }

    #[tokio::test]
    async fn patches_are_validated() {
        let db = Db::open_memory().await.unwrap();
        import_seed(&db).await.unwrap();
        let err = update_config(&db, "SRC-001", &serde_json::json!({"enabled": true}), "admin:x", None, None).await.unwrap_err();
        assert!(err.to_string().contains("cannot be changed"));
        let bad = update_config(&db, "SRC-001", &serde_json::json!({"target_url": "javascript:alert(1)"}), "admin:x", None, None).await.unwrap_err();
        assert!(bad.to_string().contains("http"));
        // Rollback restores the previous configuration as a new version.
        // SRC-001 is P0 in the seed.
        update_config(&db, "SRC-001", &serde_json::json!({"priority": "P2"}), "admin:x", None, None).await.unwrap();
        let back = rollback_to_version(&db, "SRC-001", 1, "admin:x").await.unwrap();
        assert_eq!(back.priority, "P0");
        assert_eq!(back.config_version, 3);
    }
}
