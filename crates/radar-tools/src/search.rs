//! Web search adapters behind one trait: the keyless Bing RSS endpoint and
//! the paid APIs of Tavily, Serper and Brave.
//!
//! Requests go to fixed, operator-configured API hosts — never to a URL an
//! agent made up — so they bypass the per-URL policy but are still limited
//! per day (`DAILY_SEARCH_REQUEST_LIMIT`) and share a breaker. Search results
//! are snippets, never full text.
//!
//! Licensing note: Bing's RSS feed states that it is meant for personal,
//! non-commercial RSS aggregator use. It is the built-in *fallback* for a
//! machine without a search API key; a commercial deployment should
//! configure a licensed search provider.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use once_cell::sync::Lazy;
use radar_core::config::{Config, DailyLimits, SearchConfig};
use radar_db::repo::ops;
use radar_db::Db;
use regex::Regex;
use serde::Serialize;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::error::{ToolError, categories};
use crate::health::{Breakers, names};

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SearchHit {
    pub title: String,
    pub url: String,
    pub snippet: String,
    /// UTC RFC 3339 when the provider stated a date.
    pub published_at: Option<String>,
}

#[async_trait::async_trait]
pub trait SearchProvider: Send + Sync {
    fn name(&self) -> &str;
    fn paid(&self) -> bool;
    async fn search(&self, query: &str, limit: usize, cancel: &CancellationToken) -> Result<Vec<SearchHit>, ToolError>;
}

const MAX_BODY: usize = 2 * 1024 * 1024;

/// Sends a request to a provider API and returns `(status, body)`.
pub(crate) async fn send(req: reqwest::RequestBuilder, cancel: &CancellationToken) -> Result<(u16, String), ToolError> {
    let fut = async {
        let mut resp = req.send().await.map_err(|e| if e.is_timeout() { ToolError::new(categories::TIMEOUT, "search provider did not answer in time") } else { ToolError::new(categories::NETWORK, "cannot reach the search provider") })?;
        let status = resp.status().as_u16();
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|_| ToolError::new(categories::NETWORK, "connection to the search provider broke"))? {
            if body.len() + chunk.len() > MAX_BODY {
                break;
            }
            body.extend_from_slice(&chunk);
        }
        Ok::<_, ToolError>((status, String::from_utf8_lossy(&body).into_owned()))
    };
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(ToolError::cancelled()),
        r = fut => r,
    }
}

/// Turns a non-2xx provider answer into a classified error.
fn status_error(provider: &str, status: u16, body: &str, retry_after: Option<&str>) -> ToolError {
    let mut err = ToolError::from_status(status);
    // The provider's own message helps the agent, but is kept short and
    // never contains the key (it is not echoed back by these APIs).
    if let Ok(v) = serde_json::from_str::<Value>(body) {
        let msg = v.get("error").and_then(|e| e.as_str().or_else(|| e.get("message").and_then(|m| m.as_str()))).or_else(|| v.get("message").and_then(|m| m.as_str())).or_else(|| v.get("msg").and_then(|m| m.as_str()));
        if let Some(m) = msg {
            err.message = format!("{} ({})", err.message, m.chars().take(160).collect::<String>());
        }
    }
    if let Some(secs) = retry_after.and_then(|s| s.trim().parse::<u64>().ok()) {
        err = err.with_retry(secs.min(3600));
    } else if status == 429 {
        err = err.with_retry(30);
    }
    err.message = format!("{provider}: {}", err.message);
    err
}

/// A provider failure as shown to agents; shared with the media adapters.
pub fn status_error_for(provider: &str, status: u16, body: &str) -> ToolError {
    status_error(provider, status, body, None)
}

fn keep_url(u: &str) -> Option<String> {
    let parsed = url::Url::parse(u.trim()).ok()?;
    matches!(parsed.scheme(), "http" | "https").then(|| parsed.to_string())
}

fn clean(s: &str, max: usize) -> String {
    let flat = s.split_whitespace().collect::<Vec<_>>().join(" ");
    flat.chars().take(max).collect()
}

// ---------------------------------------------------------------------------
// Bing RSS (keyless)
// ---------------------------------------------------------------------------

pub struct BingRssProvider {
    client: reqwest::Client,
    base: String,
}

static ITEM_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?s)<item>(.*?)</item>").unwrap());
static CN_PUBDATE_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(\d{1,2})\s+(\d{1,2})月\s+(\d{4})\s+(\d{1,2}):(\d{2}):(\d{2})").unwrap());
static LATIN_PUBDATE_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)(\d{1,2})\s+([A-Za-z]{3,9})\.?\s+(\d{4})\s+(\d{1,2}):(\d{2}):(\d{2})").unwrap());

/// Takes the text of an XML element, whatever its casing; `<![CDATA[…]]>`
/// wrappers and entities are resolved.
fn element<'a>(item: &'a str, tag: &str) -> Option<&'a str> {
    let lower = item.to_ascii_lowercase();
    let open = format!("<{tag}");
    let start = lower.find(&open).filter(|i| lower.as_bytes().get(i + open.len()).is_some_and(|c| *c == b'>' || *c == b' '))?;
    let after_open = lower[start..].find('>')? + start + 1;
    let close = lower[after_open..].find(&format!("</{tag}>"))? + after_open;
    let mut text = &item[after_open..close];
    if let Some(inner) = text.trim().strip_prefix("<![CDATA[").and_then(|t| t.strip_suffix("]]>")) {
        text = inner;
    }
    Some(text)
}

/// `Fri, 04 Dec 2026 06:45:00 GMT`, Bing's localised `周五, 04 12月 2026
/// 06:45:00 GMT`, and month names in the main Latin-script languages.
pub fn parse_pub_date(s: &str) -> Option<DateTime<Utc>> {
    let s = s.trim();
    if let Ok(d) = DateTime::parse_from_rfc2822(s) {
        return Some(d.with_timezone(&Utc));
    }
    if let Some(c) = CN_PUBDATE_RE.captures(s) {
        let (d, m, y) = (c[1].parse::<u32>().ok()?, c[2].parse::<u32>().ok()?, c[3].parse::<i32>().ok()?);
        let naive = NaiveDate::from_ymd_opt(y, m, d)?.and_hms_opt(c[4].parse().ok()?, c[5].parse().ok()?, c[6].parse().ok()?)?;
        return Some(Utc.from_utc_datetime(&naive));
    }
    if let Some(c) = LATIN_PUBDATE_RE.captures(s) {
        const MONTHS: &[&[&str]] = &[
            &["jan", "january", "janv", "enero", "janeiro", "gen"],
            &["feb", "february", "fevr", "febrero", "fevereiro", "fev"],
            &["mar", "march", "mars", "marzo", "marzo", "mär", "maer"],
            &["apr", "april", "avr", "abril", "abr"],
            &["may", "mayo", "mai", "maio", "mag"],
            &["jun", "june", "junho", "juin", "giu"],
            &["jul", "july", "julho", "juillet", "lug"],
            &["aug", "august", "augusto", "août", "aout", "agos", "ago"],
            &["sep", "sept", "september", "setembro", "settembre", "sei"],
            &["oct", "october", "okt", "oktober", "octobre", "outubro", "ott"],
            &["nov", "november", "novembre", "novembro"],
            &["dec", "december", "dez", "dezember", "décembre", "decembre", "dic", "des"],
        ];
        let name = c[2].to_ascii_lowercase();
        let month = MONTHS.iter().position(|names| names.contains(&name.as_str())).map(|i| i as u32 + 1)?;
        let naive = NaiveDate::from_ymd_opt(c[3].parse().ok()?, month, c[1].parse().ok()?)?.and_hms_opt(c[4].parse().ok()?, c[5].parse().ok()?, c[6].parse().ok()?)?;
        return Some(Utc.from_utc_datetime(&naive));
    }
    None
}

/// Reads `<item>` entries of an RSS document. Deliberately tolerant: search
/// feeds are machine endpoints whose exact shape varies by market.
pub fn parse_rss_items(xml: &str, limit: usize) -> Vec<SearchHit> {
    let mut out = Vec::new();
    for item in ITEM_RE.captures_iter(xml) {
        if out.len() >= limit {
            break;
        }
        let item = &item[1];
        let title = element(item, "title").map(|t| clean(&html_escape::decode_html_entities(t), 200)).unwrap_or_default();
        let Some(link) = element(item, "link").and_then(|l| keep_url(&html_escape::decode_html_entities(l))) else { continue };
        let snippet = element(item, "description").map(|d| clean(&html_escape::decode_html_entities(d), 400)).unwrap_or_default();
        let published_at = element(item, "pubdate").and_then(parse_pub_date).map(|d| radar_core::clock::fmt_sql(&d));
        if title.is_empty() {
            continue;
        }
        out.push(SearchHit { title, url: link, snippet, published_at });
    }
    out
}

impl BingRssProvider {
    pub fn new(client: reqwest::Client, base: &str) -> Self {
        Self { client, base: base.trim_end_matches('/').to_string() }
    }
}

#[async_trait::async_trait]
impl SearchProvider for BingRssProvider {
    fn name(&self) -> &str {
        "bing_rss"
    }

    fn paid(&self) -> bool {
        false
    }

    async fn search(&self, query: &str, limit: usize, cancel: &CancellationToken) -> Result<Vec<SearchHit>, ToolError> {
        let cjk = query.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c) || ('\u{3040}'..='\u{30ff}').contains(&c) || ('\u{ac00}'..='\u{d7af}').contains(&c));
        let mut url = url::Url::parse(&format!("{}/search", self.base)).map_err(|_| ToolError::new(categories::PROVIDER_ERROR, "bing_rss base URL is not a valid URL"))?;
        url.query_pairs_mut().append_pair("format", "rss").append_pair("q", query.trim()).append_pair("count", &limit.clamp(1, 50).to_string());
        if cjk {
            url.query_pairs_mut().append_pair("mkt", "zh-CN").append_pair("setlang", "zh-Hans");
        }
        let (status, body) = send(self.client.get(url).header(reqwest::header::ACCEPT, "application/rss+xml, application/xml;q=0.9, */*;q=0.5"), cancel).await?;
        if !(200..299).contains(&status) {
            return Err(status_error("bing_rss", status, &body, None));
        }
        Ok(parse_rss_items(&body, limit))
    }
}

// ---------------------------------------------------------------------------
// Paid APIs
// ---------------------------------------------------------------------------

fn str_field(v: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| v.get(*k).filter(|x| x.is_string()).and_then(|x| x.as_str()).map(str::to_string))
}

/// HTTP 401/403 mean "the key is wrong or has no quota"; the agent cannot fix
/// that, so the hint says so.
fn api_error(provider: &str, status: u16, body: &str, retry_after: Option<&str>) -> ToolError {
    let mut err = status_error(provider, status, body, retry_after);
    if matches!(status, 401 | 403) {
        err = err.with_hints(["check the provider API key and quota in the .env file next to the executable"]);
    }
    err
}

pub struct TavilyProvider {
    client: reqwest::Client,
    cfg: SearchConfig,
}

#[async_trait::async_trait]
impl SearchProvider for TavilyProvider {
    fn name(&self) -> &str {
        "tavily"
    }
    fn paid(&self) -> bool {
        true
    }
    async fn search(&self, query: &str, limit: usize, cancel: &CancellationToken) -> Result<Vec<SearchHit>, ToolError> {
        let key = self.cfg.api_key.as_ref().map(|k| k.expose().to_string()).unwrap_or_default();
        let body = serde_json::json!({ "api_key": key, "query": query.trim(), "max_results": limit.clamp(1, 20), "search_depth": "basic", "include_answer": false, "include_raw_content": false });
        let (status, text) = send(self.client.post(format!("{}/search", self.cfg.base_url)).json(&body), cancel).await?;
        if !(200..299).contains(&status) {
            return Err(api_error("tavily", status, &text, None));
        }
        let v: Value = serde_json::from_str(&text).map_err(|_| ToolError::new(categories::PARSE_ERROR, "tavily returned data that is not JSON"))?;
        let mut out = Vec::new();
        for r in v.get("results").and_then(|x| x.as_array()).into_iter().flatten() {
            let Some(url) = str_field(r, &["url"]).and_then(|u| keep_url(&u)) else { continue };
            out.push(SearchHit {
                title: str_field(r, &["title"]).map(|t| clean(&t, 200)).unwrap_or_default(),
                url,
                snippet: str_field(r, &["content", "snippet"]).map(|s| clean(&s, 400)).unwrap_or_default(),
                published_at: str_field(r, &["published_date", "published_at"]).and_then(|d| DateTime::parse_from_rfc3339(&d).ok().or_else(|| parse_pub_date(&d).map(|t| t.fixed_offset()))).map(|d| radar_core::clock::fmt_sql(&d.with_timezone(&Utc))),
            });
        }
        Ok(out.into_iter().take(limit).collect())
    }
}

pub struct SerperProvider {
    client: reqwest::Client,
    cfg: SearchConfig,
}

#[async_trait::async_trait]
impl SearchProvider for SerperProvider {
    fn name(&self) -> &str {
        "serper"
    }
    fn paid(&self) -> bool {
        true
    }
    async fn search(&self, query: &str, limit: usize, cancel: &CancellationToken) -> Result<Vec<SearchHit>, ToolError> {
        let key = self.cfg.api_key.as_ref().map(|k| k.expose().to_string()).unwrap_or_default();
        let body = serde_json::json!({ "q": query.trim(), "num": limit.clamp(1, 40) });
        let (status, text) = send(self.client.post(format!("{}/search", self.cfg.base_url)).header("X-API-KEY", key).json(&body), cancel).await?;
        if !(200..299).contains(&status) {
            return Err(api_error("serper", status, &text, None));
        }
        let v: Value = serde_json::from_str(&text).map_err(|_| ToolError::new(categories::PARSE_ERROR, "serper returned data that is not JSON"))?;
        let mut out = Vec::new();
        for r in v.get("organic").and_then(|x| x.as_array()).into_iter().flatten().take(limit) {
            let Some(url) = str_field(r, &["link", "url"]).and_then(|u| keep_url(&u)) else { continue };
            out.push(SearchHit {
                title: str_field(r, &["title"]).map(|t| clean(&t, 200)).unwrap_or_default(),
                url,
                snippet: str_field(r, &["snippet"]).map(|s| clean(&s, 400)).unwrap_or_default(),
                published_at: str_field(r, &["date"]).and_then(|d| parse_pub_date(&d)).map(|d| radar_core::clock::fmt_sql(&d)),
            });
        }
        Ok(out)
    }
}

pub struct BraveProvider {
    client: reqwest::Client,
    cfg: SearchConfig,
}

#[async_trait::async_trait]
impl SearchProvider for BraveProvider {
    fn name(&self) -> &str {
        "brave"
    }
    fn paid(&self) -> bool {
        true
    }
    async fn search(&self, query: &str, limit: usize, cancel: &CancellationToken) -> Result<Vec<SearchHit>, ToolError> {
        let key = self.cfg.api_key.as_ref().map(|k| k.expose().to_string()).unwrap_or_default();
        let mut url = url::Url::parse(&format!("{}/web/search", self.cfg.base_url)).map_err(|_| ToolError::new(categories::PROVIDER_ERROR, "brave base URL is not a valid URL"))?;
        url.query_pairs_mut().append_pair("q", query.trim()).append_pair("count", &limit.clamp(1, 20).to_string());
        let (status, text) = send(self.client.get(url).header("X-Subscription-Token", key).header(reqwest::header::ACCEPT, "application/json"), cancel).await?;
        if !(200..299).contains(&status) {
            return Err(api_error("brave", status, &text, None));
        }
        let v: Value = serde_json::from_str(&text).map_err(|_| ToolError::new(categories::PARSE_ERROR, "brave returned data that is not JSON"))?;
        let mut out = Vec::new();
        for r in v.get("web").and_then(|w| w.get("results")).and_then(|x| x.as_array()).into_iter().flatten().take(limit) {
            let Some(url) = str_field(r, &["url"]).and_then(|u| keep_url(&u)) else { continue };
            out.push(SearchHit {
                title: str_field(r, &["title"]).map(|t| clean(&html_escape::decode_html_entities(&t), 200)).unwrap_or_default(),
                url,
                snippet: str_field(r, &["description"]).map(|s| clean(&html_escape::decode_html_entities(&s), 400)).unwrap_or_default(),
                published_at: str_field(r, &["page_age", "page_fetched"]).and_then(|d| DateTime::parse_from_rfc3339(&d).ok()).map(|d| radar_core::clock::fmt_sql(&d.with_timezone(&Utc))),
            });
        }
        Ok(out)
    }
}

/// Builds the provider named in the configuration.
pub fn provider_for(cfg: &SearchConfig, client: reqwest::Client) -> Arc<dyn SearchProvider> {
    match cfg.provider.as_str() {
        "tavily" => Arc::new(TavilyProvider { client, cfg: cfg.clone() }),
        "serper" => Arc::new(SerperProvider { client, cfg: cfg.clone() }),
        "brave" => Arc::new(BraveProvider { client, cfg: cfg.clone() }),
        _ => Arc::new(BingRssProvider::new(client, &cfg.base_url)),
    }
}

// ---------------------------------------------------------------------------
// Service: primary → fallback, daily limit, shared breaker
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub struct SearchOutcome {
    pub provider: String,
    pub hits: Vec<SearchHit>,
    pub used_fallback: bool,
    /// Why the primary provider was skipped or failed, in plain words.
    pub primary_error: Option<String>,
}

pub struct SearchService {
    providers: Vec<Arc<dyn SearchProvider>>,
    db: Db,
    daily: DailyLimits,
    tz: chrono_tz::Tz,
    breakers: Arc<Breakers>,
}

impl SearchService {
    pub fn from_config(cfg: &Config, db: Db, breakers: Arc<Breakers>) -> Self {
        let client = radar_llm::http::client_builder(Duration::from_secs(cfg.limits.http_timeout_seconds.clamp(5, 60)))
            .build()
            .unwrap_or_default();
        let mut providers: Vec<Arc<dyn SearchProvider>> = Vec::new();
        for sc in [cfg.search.as_ref(), cfg.search_fallback.as_ref()].into_iter().flatten() {
            if !providers.iter().any(|p| p.name() == sc.provider) {
                providers.push(provider_for(sc, client.clone()));
            }
        }
        Self { providers, db, daily: cfg.daily.clone(), tz: cfg.timezone, breakers }
    }

    /// Names of the configured providers, primary first.
    pub fn providers(&self) -> Vec<&str> {
        self.providers.iter().map(|p| p.name()).collect()
    }

    /// Assembles a service from explicit providers (tests, test kits).
    pub fn with_providers(providers: Vec<Arc<dyn SearchProvider>>, db: Db, daily: DailyLimits, tz: chrono_tz::Tz) -> Self {
        let breakers = Arc::new(Breakers::new(db.clone()));
        Self { providers, db, daily, tz, breakers }
    }

    /// The shared breakers of this service.
    pub fn breakers(&self) -> Arc<Breakers> {
        self.breakers.clone()
    }

    /// Used so far today (requests).
    pub async fn used_today(&self) -> i64 {
        ops::usage_get(&self.db, &radar_core::clock::local_date_key(&radar_core::clock::now(), self.tz), ops::usage_kinds::SEARCH_REQUESTS).await.unwrap_or(0.0) as i64
    }

    /// Searches with the primary provider, falling back to the next
    /// configured one. Every real request is counted against the daily limit
    /// before it is sent.
    pub async fn search(&self, query: &str, limit: usize, cancel: &CancellationToken) -> Result<SearchOutcome, ToolError> {
        let query = query.trim();
        if query.chars().count() < 2 {
            return Err(ToolError::new("invalid_arguments", "the search query is too short"));
        }
        if self.providers.is_empty() {
            return Err(ToolError::new(categories::NOT_CONFIGURED, "no search provider is configured").with_hints([
                "set SEARCH_PROVIDER in the .env file next to the executable (tavily, serper, brave or bing_rss)",
                "without search, use fetch_url on known official pages, feeds and the GitHub API instead",
            ]));
        }
        let limit = limit.clamp(1, 20);
        let day = radar_core::clock::local_date_key(&radar_core::clock::now(), self.tz);
        let mut primary_error = None;
        // Why the last provider was not used; returned when none was.
        let mut last_skipped: Option<ToolError> = None;
        for (i, provider) in self.providers.iter().enumerate() {
            let name = names::search(provider.name());
            if let Err(e) = self.breakers.check(&name).await {
                if i == 0 {
                    primary_error = Some(e.to_string());
                }
                last_skipped = Some(e);
                continue;
            }
            if let Some(cap) = self.daily.search_request_limit {
                let used = ops::usage_get(&self.db, &day, ops::usage_kinds::SEARCH_REQUESTS).await.unwrap_or(f64::INFINITY);
                if used >= cap as f64 {
                    let e = ToolError::new(categories::BUDGET_DENIED, "the daily search request limit is reached");
                    if i == 0 {
                        primary_error = Some(e.to_string());
                    }
                    last_skipped = Some(e);
                    continue;
                }
            }
            let _ = ops::usage_add(&self.db, &day, ops::usage_kinds::SEARCH_REQUESTS, 1.0).await;
            match provider.search(query, limit, cancel).await {
                Ok(hits) => {
                    self.breakers.record(&name, true, None).await;
                    return Ok(SearchOutcome { provider: provider.name().to_string(), hits, used_fallback: i > 0, primary_error });
                }
                Err(e) => {
                    self.breakers.record(&name, false, Some(&e.category)).await;
                    tracing::warn!(provider = provider.name(), category = %e.category, "search provider failed");
                    if e.category == categories::CANCELLED {
                        return Err(e);
                    }
                    if i + 1 < self.providers.len() {
                        if i == 0 {
                            primary_error = Some(e.to_string());
                        }
                        continue;
                    }
                    let mut err = e;
                    if let Some(first) = primary_error {
                        err = err.with_hints([format!("primary provider failed first: {first}")]);
                    }
                    return Err(err);
                }
            }
        }
        // Every provider was skipped (cooling or over its limit): report the
        // reason with its own retry hint.
        let err = last_skipped.unwrap_or_else(|| ToolError::new(categories::NOT_CONFIGURED, "no search provider is available"));
        Err(match primary_error {
            Some(first) if !err.to_string().contains(&first) => err.with_hints([first]),
            _ => err,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::MockServer;

    fn cfg(provider: &str, base: String, key: Option<&str>) -> SearchConfig {
        SearchConfig { provider: provider.into(), base_url: base, api_key: key.map(|k| radar_core::config::Secret::new(k.to_string())), paid: provider != "bing_rss" }
    }

    #[test]
    fn parses_the_real_bing_feed_including_localised_dates() {
        let xml = include_str!("../tests/fixtures/bing_rss_zh.xml");
        let hits = parse_rss_items(xml, 10);
        assert_eq!(hits.len(), 3);
        assert_eq!(hits[0].url, "https://qoder.com/zh");
        assert!(hits[0].title.starts_with("Qoder - AI"));
        assert!(hits[0].snippet.contains("AI 编程平台"));
        assert_eq!(hits[0].published_at.as_deref(), Some("2026-12-04T06:45:00.000Z"));
        assert_eq!(parse_pub_date("Fri, 04 Dec 2026 06:45:00 GMT").map(|d| radar_core::clock::fmt_sql(&d)).as_deref(), Some("2026-12-04T06:45:00.000Z"));
        assert_eq!(parse_pub_date("Mi, 04 Dez 2026 23:05:00 GMT").map(|d| radar_core::clock::fmt_sql(&d)).as_deref(), Some("2026-12-04T23:05:00.000Z"));
        assert!(parse_pub_date("yesterday").is_none());
        // CDATA and entities are resolved; non-http links and empty titles are dropped.
        let odd = r#"<rss><channel><item><title><![CDATA[A &amp; B <b>bold</b>]]></title><link>https://x.example/a?i=1&amp;j=2</link><description>snip</description></item><item><title></title><link>https://x.example/b</link></item><item><title>ftp</title><link>ftp://x.example/c</link></item></channel></rss>"#;
        let hits = parse_rss_items(odd, 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].url, "https://x.example/a?i=1&j=2");
    }

    #[tokio::test]
    async fn providers_speak_their_protocols_and_map_errors() {
        let cancel = CancellationToken::new();
        let tavily = MockServer::start(json_ok(r#"{"results":[{"title":"T1","url":"https://a.example/1","content":"c1","published_date":"2026-12-03T00:00:00Z"},{"title":"bad","url":"javascript:alert(1)"}]}"#)).await;
        let hits = provider_for(&cfg("tavily", tavily.url(), Some("tvly-secret-123")), reqwest::Client::new()).search("qoder credits", 5, &cancel).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].published_at.as_deref(), Some("2026-12-03T00:00:00.000Z"));
        let req = tavily.requests()[0].clone();
        assert!(req.contains("\"api_key\":\"tvly-secret-123\"") && req.contains("post /search"), "{req}");

        let serper = MockServer::start(json_ok(r#"{"organic":[{"title":"S1","link":"https://b.example/","snippet":"s","date":"Fri, 04 Dec 2026 01:00:00 GMT"}]}"#)).await;
        let hits = provider_for(&cfg("serper", serper.url(), Some("key-serper")), reqwest::Client::new()).search("q", 5, &cancel).await.unwrap();
        assert_eq!((hits.len(), hits[0].url.as_str()), (1, "https://b.example/"));
        assert!(serper.requests()[0].contains("x-api-key: key-serper"), "{}", serper.requests()[0]);

        let brave = MockServer::start(json_ok(r#"{"web":{"results":[{"title":"B &amp; B","url":"https://c.example/x","description":"d","page_age":"2026-12-02T08:00:00Z"}]}}"#)).await;
        let hits = provider_for(&cfg("brave", brave.url(), Some("key-brave")), reqwest::Client::new()).search("q", 5, &cancel).await.unwrap();
        assert_eq!((hits.len(), hits[0].title.as_str()), (1, "B & B"));
        assert!(brave.requests()[0].contains("x-subscription-token: key-brave"), "{}", brave.requests()[0]);

        let bing = MockServer::start_with(|req| {
            assert!(req.contains("/search?format=rss&q="), "{req}");
            (200, include_str!("../tests/fixtures/bing_rss_zh.xml").to_string())
        }).await;
        let hits = BingRssProvider::new(reqwest::Client::new(), &bing.url()).search("Qoder 积分", 2, &cancel).await.unwrap();
        assert_eq!(hits.len(), 2);
        assert!(bing.requests()[0].contains("mkt=zh-cn"), "{}", bing.requests()[0]);

        let denied = MockServer::start((429, r#"{"message":"rate limited"}"#.to_string())).await;
        let err = provider_for(&cfg("tavily", denied.url(), Some("k")), reqwest::Client::new()).search("q", 5, &cancel).await.err().unwrap();
        assert_eq!(err.category, categories::RATE_LIMITED);
        assert_eq!(err.retry_after_seconds, Some(30));
        assert!(err.message.contains("rate limited") && !err.message.contains("\"k\""), "{}", err.message);
        let bad_key = MockServer::start((401, "{}".to_string())).await;
        let err = provider_for(&cfg("serper", bad_key.url(), Some("wrong")), reqwest::Client::new()).search("q", 5, &cancel).await.err().unwrap();
        assert_eq!(err.category, categories::BLOCKED_LOGIN);
        assert!(err.hints.iter().any(|h| h.contains("API key")));
    }

    async fn service_with(providers: Vec<Arc<dyn SearchProvider>>, limit: Option<u64>) -> (SearchService, Db) {
        radar_llm::http::install_crypto_provider();
        let db = Db::open_memory().await.unwrap();
        let svc = SearchService { providers, db: db.clone(), daily: DailyLimits { search_request_limit: limit, ..Default::default() }, tz: chrono_tz::Asia::Shanghai, breakers: Arc::new(Breakers::new(db.clone())) };
        (svc, db)
    }

    #[tokio::test]
    async fn service_falls_back_and_stops_at_the_daily_limit() {
        radar_llm::http::install_crypto_provider();
        let cancel = CancellationToken::new();
        let broken = MockServer::start((500, "oops".to_string())).await;
        let good = MockServer::start(json_ok(r#"{"organic":[{"title":"G","link":"https://ok.example/"}]}"#)).await;
        let (svc, _db) = service_with(vec![provider_for(&cfg("tavily", broken.url(), Some("k")), reqwest::Client::new()), provider_for(&cfg("serper", good.url(), Some("k2")), reqwest::Client::new())], Some(6)).await;

        // Calls 1-3: the primary fails (requests 1, 3, 5), the fallback answers (2, 4, 6).
        for _ in 0..3 {
            let out = svc.search("qoder 积分 活动", 5, &cancel).await.unwrap();
            assert!(out.used_fallback, "the broken provider is skipped");
            assert!(out.primary_error.as_deref().is_some_and(|e| e.contains("HTTP 500")), "{:?}", out.primary_error);
        }
        assert_eq!(svc.used_today().await, 6, "every real request is counted, failed ones too");

        // Call 4: the primary tripped its breaker after three failures and is not called; the fallback is over the limit.
        let err = svc.search("qoder 积分 活动", 5, &cancel).await.err().unwrap();
        assert_eq!(err.category, categories::BUDGET_DENIED, "no request beyond 6 per day");
        assert!(err.hints.iter().any(|h| h.contains("cooling")), "{err:?}");
        assert_eq!(svc.used_today().await, 6);
        assert_eq!((broken.requests().len(), good.requests().len()), (3, 3));

        assert!(svc.search("x", 5, &cancel).await.err().unwrap().message.contains("too short"));

        let (none, _db) = service_with(vec![], None).await;
        assert_eq!(none.search("qq", 5, &cancel).await.err().unwrap().category, categories::NOT_CONFIGURED);
    }

    #[tokio::test]
    async fn a_tripped_breaker_short_circuits_every_agent() {
        let cancel = CancellationToken::new();
        let down = MockServer::start((503, "down".to_string())).await;
        let (svc, _db) = service_with(vec![provider_for(&cfg("tavily", down.url(), Some("k")), reqwest::Client::new())], None).await;
        for _ in 0..3 {
            assert_eq!(svc.search("qoder", 5, &cancel).await.err().unwrap().category, categories::HTTP_5XX);
        }
        let err = svc.search("qoder", 5, &cancel).await.err().unwrap();
        assert_eq!(err.category, categories::PROVIDER_COOLING, "no fourth request to a service that failed three times");
        assert!(err.retry_after_seconds.unwrap_or(0) >= 590);
        assert_eq!(down.requests().len(), 3);
    }

    fn json_ok(body: &str) -> (u16, String) {
        (200, body.to_string())
    }
}
