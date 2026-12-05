//! Authorised media providers (WeChat Official Accounts, Xiaohongshu) behind
//! a generic JSON contract.
//!
//! The spec requires that these two channels be first-class *capabilities*
//! even though access depends on a licensed third-party interface. No such
//! interface ships with the project: the operator configures one
//! (`WECHAT_*` / `XIAOHONGSHU_*` in the `.env` file) and the system talks to
//! it through the mapping described below. Until then the capability is
//! reported honestly as `not_configured`, and sources of these categories are
//! never reported as checked.
//!
//! # Contract
//!
//! `{METHOD} {BASE_URL}{path}` with `{keyword}`, `{limit}` and `{api_key}`
//! substituted. `WECHAT_MAPPING_FILE` (optional) is a JSON file:
//!
//! ```json
//! {
//!   "method": "GET",
//!   "path": "/api/v1/search",
//!   "query": { "keyword": "{keyword}", "limit": "{limit}", "type": "article" },
//!   "headers": { "Authorization": "Bearer {api_key}" },
//!   "items_path": "data.articles",
//!   "fields": { "title": "title", "url": "url", "snippet": "digest",
//!               "published_at": "publish_time", "author": "author", "account": "account_name" }
//! }
//! ```
//!
//! Without a mapping file a sensible default is used: `GET {base}/search`
//! with `keyword` and `limit` query parameters, `Authorization: Bearer`,
//! items taken from the first array of objects in the answer.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use radar_core::config::{Config, DailyLimits, MediaProviderConfig};
use radar_db::repo::ops;
use radar_db::Db;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::error::{ToolError, categories};
use crate::health::{Breakers, names};
use crate::search::send;

pub mod kinds {
    pub const WECHAT: &str = "wechat";
    pub const XIAOHONGSHU: &str = "xiaohongshu";
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct MediaItem {
    pub title: String,
    pub url: String,
    pub snippet: String,
    pub published_at: Option<String>,
    pub author: Option<String>,
    /// Account name the provider attributes the item to.
    pub account: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MediaMapping {
    #[serde(default = "default_method")]
    pub method: String,
    #[serde(default = "default_path")]
    pub path: String,
    #[serde(default)]
    pub query: Vec<(String, String)>,
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    /// Dotted path to the array of items; empty = first array of objects.
    #[serde(default)]
    pub items_path: String,
    /// MediaItem field → dotted paths to try in an item, in order.
    #[serde(default)]
    pub fields: Vec<(String, Vec<String>)>,
}

fn default_method() -> String {
    "GET".into()
}
fn default_path() -> String {
    "/search".into()
}

impl Default for MediaMapping {
    fn default() -> Self {
        Self {
            method: default_method(),
            path: default_path(),
            query: vec![("keyword".into(), "{keyword}".into()), ("limit".into(), "{limit}".into())],
            headers: vec![("Authorization".into(), "Bearer {api_key}".into())],
            items_path: String::new(),
            fields: vec![
                ("title".into(), vec!["title".into(), "name".into()]),
                ("url".into(), vec!["url".into(), "link".into()]),
                ("snippet".into(), vec!["summary".into(), "digest".into(), "desc".into(), "description".into()]),
                ("published_at".into(), vec!["published_at".into(), "publish_time".into(), "create_time".into()]),
                ("author".into(), vec!["author".into(), "author_name".into()]),
                ("account".into(), vec!["account".into(), "account_name".into()]),
            ],
        }
    }
}

impl MediaMapping {
    /// Loads a mapping file; what the file leaves out falls back to the
    /// default contract.
    pub fn load(path: &Path) -> Result<Self, ToolError> {
        let text = std::fs::read_to_string(path).map_err(|e| ToolError::new(categories::PROVIDER_ERROR, format!("cannot read the media mapping file: {e}")))?;
        let file: Value = serde_json::from_str(&text).map_err(|e| ToolError::new(categories::PROVIDER_ERROR, format!("the media mapping file is not valid JSON: {e}")))?;
        let defaults = Self::default();
        let as_string = |v: &Value| v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string());
        let pairs = |key: &str| -> Vec<(String, String)> { file.get(key).and_then(|v| v.as_object()).map(|m| m.iter().map(|(k, v)| (k.clone(), as_string(v))).collect()).unwrap_or_default() };
        Ok(Self {
            method: file.get("method").and_then(|v| v.as_str()).unwrap_or(&defaults.method).to_ascii_uppercase(),
            path: file.get("path").and_then(|v| v.as_str()).unwrap_or(&defaults.path).to_string(),
            query: if file.get("query").is_some() { pairs("query") } else { defaults.query },
            headers: if file.get("headers").is_some() { pairs("headers") } else { defaults.headers },
            items_path: file.get("items_path").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            fields: match file.get("fields").and_then(|v| v.as_object()) {
                Some(m) => m
                    .iter()
                    .map(|(k, v)| {
                        let paths = match v {
                            Value::String(s) => vec![s.clone()],
                            Value::Array(a) => a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect(),
                            _ => Vec::new(),
                        };
                        (k.clone(), paths)
                    })
                    .collect(),
                None => defaults.fields,
            },
        })
    }

    fn render(&self, template: &str, keyword: &str, limit: usize, api_key: &str) -> String {
        template.replace("{keyword}", keyword).replace("{limit}", &limit.to_string()).replace("{api_key}", api_key)
    }
}

/// Follows a dotted path (`data.articles`) into JSON.
fn at<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.').filter(|p| !p.is_empty()).try_fold(v, |cur, key| cur.get(key))
}

fn first_items_array(v: &Value, depth: u32) -> Option<&Vec<Value>> {
    if depth > 4 {
        return None;
    }
    match v {
        Value::Array(a) if a.len() >= 2 && a.iter().all(|x| x.is_object()) => Some(a),
        Value::Array(a) => a.iter().filter_map(|x| first_items_array(x, depth + 1)).next(),
        Value::Object(m) => m.values().filter_map(|x| first_items_array(x, depth + 1)).max_by_key(|a| a.len()),
        _ => None,
    }
}

/// Reads items out of a provider answer using the mapping's field paths.
pub fn map_items(answer: &Value, mapping: &MediaMapping, limit: usize) -> Vec<MediaItem> {
    let items: Option<&Vec<Value>> = if mapping.items_path.is_empty() { first_items_array(answer, 0) } else { at(answer, &mapping.items_path).and_then(|v| v.as_array()) };
    let Some(items) = items else { return Vec::new() };
    let field = |item: &Value, name: &str| -> Option<String> {
        mapping
            .fields
            .iter()
            .find(|(k, _)| k == name)
            .and_then(|(_, paths)| paths.iter().find_map(|p| at(item, p).and_then(|v| v.as_str().map(str::to_string).or_else(|| v.is_number().then(|| v.to_string())))))
            .filter(|s| !s.trim().is_empty())
    };
    items
        .iter()
        .filter_map(|item| {
            let url = field(item, "url")?;
            let parsed = url::Url::parse(url.trim()).ok()?;
            if !matches!(parsed.scheme(), "http" | "https") {
                return None;
            }
            let title = field(item, "title")?;
            Some(MediaItem {
                title: title.chars().take(200).collect(),
                url: parsed.to_string(),
                snippet: field(item, "snippet").unwrap_or_default().chars().take(400).collect(),
                published_at: field(item, "published_at").and_then(|d| {
                    chrono::DateTime::parse_from_rfc3339(&d).ok().map(|t| radar_core::clock::fmt_sql(&t.with_timezone(&chrono::Utc))).or_else(|| crate::search::parse_pub_date(&d).map(|t| radar_core::clock::fmt_sql(&t))).or_else(|| crate::extract::parse_date_hint(&d, radar_core::clock::now()).map(|t| radar_core::clock::fmt_sql(&t)))
                }),
                author: field(item, "author"),
                account: field(item, "account"),
            })
        })
        .take(limit)
        .collect()
}

struct ProviderAdapter {
    kind: String,
    cfg: MediaProviderConfig,
    mapping: MediaMapping,
    client: reqwest::Client,
}

#[derive(Debug)]
pub struct MediaOutcome {
    pub kind: String,
    pub provider: String,
    pub items: Vec<MediaItem>,
}

pub struct MediaService {
    providers: Vec<ProviderAdapter>,
    db: Db,
    daily: DailyLimits,
    tz: chrono_tz::Tz,
    breakers: Arc<Breakers>,
    /// Problems found while loading mapping files (reported, never fatal to
    /// the whole service).
    pub notes: Vec<String>,
}

impl MediaService {
    /// A service without any provider: every search answers `not_configured`.
    pub fn empty(db: Db, breakers: Arc<Breakers>) -> Self {
        Self { providers: Vec::new(), db, daily: DailyLimits::default(), tz: chrono_tz::UTC, breakers, notes: Vec::new() }
    }

    pub fn from_config(cfg: &Config, db: Db, breakers: Arc<Breakers>) -> Self {
        let client = radar_llm::http::client_builder(Duration::from_secs(cfg.limits.http_timeout_seconds.clamp(5, 60))).build().unwrap_or_default();
        let mut providers = Vec::new();
        let mut notes = Vec::new();
        for (kind, mc) in [(kinds::WECHAT, cfg.wechat.as_ref()), (kinds::XIAOHONGSHU, cfg.xiaohongshu.as_ref())] {
            let Some(mc) = mc else { continue };
            let mapping = match mc.mapping_file.as_deref().map(Path::new) {
                Some(path) => match MediaMapping::load(path) {
                    Ok(m) => Some(m),
                    Err(e) => {
                        notes.push(format!("{kind}: {}", e.message));
                        None
                    }
                },
                None => None,
            };
            providers.push(ProviderAdapter { kind: kind.to_string(), cfg: mc.clone(), mapping: mapping.unwrap_or_default(), client: client.clone() });
        }
        Self { providers, db, daily: cfg.daily.clone(), tz: cfg.timezone, breakers, notes }
    }

    /// Kinds with a configured provider.
    pub fn available(&self) -> Vec<&str> {
        self.providers.iter().map(|p| p.kind.as_str()).collect()
    }

    pub async fn search(&self, kind: &str, query: &str, limit: usize, cancel: &CancellationToken) -> Result<MediaOutcome, ToolError> {
        let Some(p) = self.providers.iter().find(|p| p.kind == kind) else {
            return Err(ToolError::new(categories::NOT_CONFIGURED, format!("no authorised {kind} provider is configured"))
                .with_hints([format!("configure {kind}_PROVIDER, its API base URL and key in the .env file next to the executable"), "until then, cover this source through official announcements, public indexes and other authorised channels".to_string()]));
        };
        let query = query.trim();
        if query.chars().count() < 2 {
            return Err(ToolError::new("invalid_arguments", "the search query is too short"));
        }
        let limit = limit.clamp(1, 20);
        let breaker = names::media(&p.cfg.provider);
        self.breakers.check(&breaker).await?;
        let day = radar_core::clock::local_date_key(&radar_core::clock::now(), self.tz);
        if let Some(cap) = self.daily.media_request_limit {
            let used = ops::usage_get(&self.db, &day, ops::usage_kinds::MEDIA_REQUESTS).await.unwrap_or(f64::INFINITY);
            if used >= cap as f64 {
                return Err(ToolError::new(categories::BUDGET_DENIED, "the daily media request limit is reached"));
            }
        }
        let _ = ops::usage_add(&self.db, &day, ops::usage_kinds::MEDIA_REQUESTS, 1.0).await;

        let key = p.cfg.api_key.expose().to_string();
        let m = &p.mapping;
        let get = m.method == "GET";
        let mut url = url::Url::parse(&format!("{}{}", p.cfg.base_url, m.path)).map_err(|_| ToolError::new(categories::PROVIDER_ERROR, format!("{} base URL is not a valid URL", p.kind)))?;
        let mut form = serde_json::Map::new();
        for (k, v) in &m.query {
            let value = m.render(v, query, limit, &key);
            if get {
                url.query_pairs_mut().append_pair(k, &value);
            } else {
                form.insert(k.clone(), Value::String(value));
            }
        }
        let mut req = p.client.request(if get { reqwest::Method::GET } else { reqwest::Method::POST }, url).header(reqwest::header::ACCEPT, "application/json");
        if !get {
            req = req.json(&Value::Object(form));
        }
        for (k, v) in &m.headers {
            req = req.header(k.as_str(), m.render(v, query, limit, &key));
        }
        let (status, body) = send(req, cancel).await?;
        if !(200..299).contains(&status) {
            let err = crate::search::status_error_for(&p.cfg.provider, status, &body);
            self.breakers.record(&breaker, false, Some(&err.category)).await;
            return Err(err);
        }
        let answer: Value = serde_json::from_str(&body).map_err(|_| ToolError::new(categories::PARSE_ERROR, format!("{} provider returned data that is not JSON", p.kind)))?;
        // Many APIs signal failure inside a 200 answer.
        if let Some(code) = at(&answer, "code").and_then(|c| c.as_i64()) {
            if code != 0 && code != 200 {
                let msg = at(&answer, "message").or_else(|| at(&answer, "msg")).and_then(|m| m.as_str()).map(str::to_string).unwrap_or_else(|| "the provider reported an error".to_string());
                let err = ToolError::new(categories::PROVIDER_ERROR, format!("{} provider error {code}: {}", p.kind, msg.chars().take(160).collect::<String>()));
                self.breakers.record(&breaker, false, Some(&err.category)).await;
                return Err(err);
            }
        }
        self.breakers.record(&breaker, true, None).await;
        Ok(MediaOutcome { kind: kind.to_string(), provider: p.cfg.provider.clone(), items: map_items(&answer, m, limit) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::MockServer;
    use std::path::PathBuf;

    async fn service(wechat: Option<(String, Option<PathBuf>)>, limit: Option<u64>) -> MediaService {
        radar_llm::http::install_crypto_provider();
        let db = Db::open_memory().await.unwrap();
        let providers = wechat
            .into_iter()
            .map(|(base, mapping_file)| {
                let mapping = mapping_file.as_deref().map(MediaMapping::load).map(|r| r.unwrap()).unwrap_or_default();
                ProviderAdapter {
                kind: kinds::WECHAT.to_string(),
                cfg: MediaProviderConfig { provider: "acme-wechat".into(), base_url: base, api_key: radar_core::config::Secret::new("wx-secret-1".into()), mapping_file },
                mapping,
                client: reqwest::Client::new(),
                }
            })
            .collect();
        MediaService { providers, db, daily: DailyLimits { media_request_limit: limit, ..Default::default() }, tz: chrono_tz::Asia::Shanghai, breakers: Arc::new(Breakers::new(Db::open_memory().await.unwrap())), notes: Vec::new() }
    }

    #[tokio::test]
    async fn default_contract_searches_and_counts_requests() {
        let cancel = CancellationToken::new();
        let server = MockServer::start_with(|req| {
            assert!(req.starts_with("get /search?keyword=qoder"), "{req}");
            assert!(req.contains("authorization: bearer wx-secret-1") && req.contains("limit=5"), "{req}");
            (200, r#"{"code":0,"data":{"articles":[{"title":"Qoder 签到送积分","url":"https://mp.weixin.qq.com/s/abc","digest":"每日签到可领 100 积分","publish_time":"2026-12-04T08:00:00+08:00","account_name":"Qoder 官方"},{"title":"no url"},{"title":"bad","url":"javascript:alert(1)"}]}}"#.to_string())
        })
        .await;
        let svc = service(Some((server.url(), None)), Some(2)).await;
        assert_eq!(svc.available(), vec![kinds::WECHAT]);
        let out = svc.search(kinds::WECHAT, "qoder 积分", 5, &cancel).await.unwrap();
        assert_eq!(out.items.len(), 1);
        assert_eq!(out.items[0].account.as_deref(), Some("Qoder 官方"));
        assert_eq!(out.items[0].published_at.as_deref(), Some("2026-12-04T00:00:00.000Z"), "+08:00 is normalised to UTC");
        assert!(out.items[0].snippet.contains("100"));
        svc.search(kinds::WECHAT, "qoder 积分", 5, &cancel).await.unwrap();
        let err = svc.search(kinds::WECHAT, "qoder 积分", 5, &cancel).await.err().unwrap();
        assert_eq!(err.category, categories::BUDGET_DENIED, "media always needs a daily limit");
        assert_eq!(server.requests().len(), 2);
        let err = svc.search(kinds::XIAOHONGSHU, "x", 5, &cancel).await.err().unwrap();
        assert_eq!(err.category, categories::NOT_CONFIGURED);
    }

    #[tokio::test]
    async fn mapping_files_shape_the_request_and_errors_trip_the_breaker() {
        let cancel = CancellationToken::new();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("wechat.json");
        std::fs::write(&file, r#"{"method":"POST","path":"/v2/lookup","query":{"keyword":"{keyword}","size":"{limit}","mode":"article"},"headers":{"X-Token":"{api_key}"},"items_path":"result.list","fields":{"title":"title","url":"link","snippet":"text"}}"#).unwrap();
        let server = MockServer::start_with(|req| {
            assert!(req.starts_with("post /v2/lookup"), "{req}");
            assert!(req.contains("x-token: wx-secret-1") && req.contains("\"mode\":\"article\"") && !req.contains("keyword="), "{req}");
            (200, r#"{"result":{"list":[{"title":"A","link":"https://x.example/a","text":"t"}]}}"#.to_string())
        })
        .await;
        let svc = service(Some((server.url(), Some(file))), None).await;
        let out = svc.search(kinds::WECHAT, "积分", 3, &cancel).await.unwrap();
        assert_eq!((out.items.len(), out.items[0].url.as_str()), (1, "https://x.example/a"));

        let broken = MockServer::start((500, "{}".to_string())).await;
        let svc = service(Some((broken.url(), None)), None).await;
        for _ in 0..3 {
            assert_eq!(svc.search(kinds::WECHAT, "积分", 3, &cancel).await.err().unwrap().category, categories::HTTP_5XX);
        }
        assert_eq!(svc.search(kinds::WECHAT, "积分", 3, &cancel).await.err().unwrap().category, categories::PROVIDER_COOLING);
        assert_eq!(broken.requests().len(), 3);

        // A provider that answers 200 with an error code is an error.
        let soft = MockServer::start((200, r#"{"code":40125,"message":"invalid credential"}"#.to_string())).await;
        let svc = service(Some((soft.url(), None)), None).await;
        let err = svc.search(kinds::WECHAT, "积分", 3, &cancel).await.err().unwrap();
        assert_eq!(err.category, categories::PROVIDER_ERROR);
        assert!(err.message.contains("invalid credential"));
    }

    #[test]
    fn mapping_files_are_validated() {
        let dir = tempfile::tempdir().unwrap();
        let bad = dir.path().join("bad.json");
        std::fs::write(&bad, "{not json".to_string()).unwrap();
        assert!(MediaMapping::load(&bad).is_err());
        assert!(MediaMapping::load(&dir.path().join("missing.json")).is_err());
        let partial = dir.path().join("partial.json");
        std::fs::write(&partial, r#"{"path":"/x","items_path":"d","fields":{"title":"t","url":["u","link"]}}"#).unwrap();
        let m = MediaMapping::load(&partial).unwrap();
        assert_eq!(m.path, "/x");
        assert_eq!(m.method, "GET", "defaults are kept for what the file leaves out");
        assert_eq!(m.fields[1], ("url".into(), vec!["u".into(), "link".into()]));
        let answer = serde_json::json!({"d": [{"t": "T", "link": "https://e.example/p"}]});
        assert_eq!(map_items(&answer, &m, 5)[0].url, "https://e.example/p");
    }
}
