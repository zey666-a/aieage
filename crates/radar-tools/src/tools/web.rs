//! The collection tools: fetching pages and feeds, web search, GitHub,
//! browser rendering and image analysis. Each one turns raw material into a
//! saved `evidence` row and hands the model a bounded text view of it.
//!
//! Two rules run through all of them:
//!
//! * nothing reaches the model that was not saved first — every result names
//!   the evidence id it came from;
//! * a page that did not yield readable content (captcha wall, login wall,
//!   HTTP error, empty shell) is saved as `restricted` and returned as a
//!   structured error, so the task goes into recovery instead of counting
//!   the page as checked.

use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use radar_core::clock;
use radar_db::models::LinkRef;
use radar_db::repo::evidence::{self, fetch_method, kind};
use radar_llm::{LlmContext, ToolSpec};
use serde_json::{json, Value};
use url::Url;

use super::{Resource, Tool, ToolContext, ToolOutput, ToolServices, truncate};
use crate::error::{ToolError, categories};
use crate::extract::{self, ExtractedDoc};
use crate::github::validate_repo;
use crate::health::names;
use crate::net::{self, canonical_url, RequestOptions};

/// Characters of page text handed to the model by default.
const DEFAULT_MAX_CHARS: usize = 12_000;
const MAX_LINKS_SHOWN: usize = 60;
const MAX_ITEMS_SHOWN: usize = 40;
const PAGE_ACCEPT: &str = "text/html,application/xhtml+xml,application/xml;q=0.9,application/json;q=0.8,*/*;q=0.7";
const FEED_ACCEPT: &str = "application/rss+xml,application/atom+xml,application/feed+json,application/json;q=0.9,application/xml;q=0.8,*/*;q=0.5";
const IMAGE_PROMPT: &str = "这是一张来自 AI 编程工具官网或活动页的图片（海报、截图或公告配图）。请逐字抄写图中所有与产品福利有关的文字：产品名、赠送的积分/额度/代币数量及单位、适用模型、活动时间、领取条件与领取方式、兑换码、适用地区与新老用户限制。看不清或图中没有的内容请明确写“未提及”，不要推测或补充图中没有的信息。最后单列一行“推断：”给出你对活动性质的判断，并注明这只是推断。";

pub fn all() -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(FetchUrl),
        Arc::new(ReadFeed),
        Arc::new(WebSearch),
        Arc::new(GitHubQuery),
        Arc::new(RenderPage),
        Arc::new(AnalyzeImage),
    ]
}

fn internal(e: anyhow::Error) -> ToolError {
    ToolError::new("internal", format!("could not save the evidence: {e}"))
}

// ---------------------------------------------------------------------------
// Shared plumbing
// ---------------------------------------------------------------------------

/// Address a fetch call targets (canonical form) — identical targets give
/// identical fingerprints.
fn fetch_target(args: &Value) -> String {
    let raw = args.get("url").and_then(Value::as_str).or_else(|| args.get("link_ref").and_then(|l| l.get("url")).and_then(Value::as_str)).unwrap_or("");
    Url::parse(raw.trim()).map(|u| canonical_url(&u)).unwrap_or_else(|_| raw.trim().to_string())
}

/// Where the call goes and, for `link_ref`, which saved page it came from.
struct Target {
    url: String,
    discovered_from: Option<String>,
}

async fn resolve_target(svc: &ToolServices, args: &Value) -> Result<Target, ToolError> {
    if let Some(link_ref) = args.get("link_ref") {
        let evidence_id = link_ref["evidence_id"].as_str().unwrap_or("");
        let url = link_ref["url"].as_str().unwrap_or("");
        let (parent, link) = evidence::link_lookup(&svc.db, evidence_id, url).await.map_err(internal)?.ok_or_else(|| {
            ToolError::new(categories::INVALID_ARGUMENTS, "that link is not part of the saved page")
                .with_hints(["every fetch result lists its links together with the evidence id; fetch the page first, or pass `url` directly"])
        })?;
        let canonical = Url::parse(&link.url).map(|u| canonical_url(&u)).unwrap_or_else(|_| link.url.clone());
        return Ok(Target { url: canonical, discovered_from: Some(parent.id) });
    }
    let raw = args["url"].as_str().unwrap_or("").trim();
    let url = Url::parse(raw).map_err(|_| ToolError::new(categories::INVALID_URL, "the URL cannot be parsed"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(ToolError::new(categories::INVALID_URL, "only http and https URLs can be fetched"));
    }
    Ok(Target { url: canonical_url(&url), discovered_from: None })
}

/// What is known about a document when it is saved.
struct Saved<'a> {
    url: &'a str,
    final_url: Option<&'a str>,
    discovered_from: Option<&'a str>,
    link_grounded: bool,
    method: &'a str,
    kind: &'a str,
    status: Option<i64>,
    search_snippet: bool,
    ai_inferred: bool,
}

/// How much of it the model is shown.
struct View {
    prefix: &'static str,
    max_chars: usize,
    elapsed_ms: i64,
}

fn evidence_kind(doc: &ExtractedDoc) -> &'static str {
    match doc.kind {
        "feed" => kind::FEED,
        "list" => kind::LIST,
        "json" => kind::API_JSON,
        _ => kind::PAGE,
    }
}

fn kind_label(doc: &ExtractedDoc) -> &'static str {
    match doc.kind {
        "feed" => "订阅源",
        "list" => "列表页",
        "json" => "接口 JSON",
        "text" => "纯文本",
        "image_analysis" => "图片识别（AI 推断）",
        _ => "文章页",
    }
}

async fn save(svc: &ToolServices, ctx: &ToolContext<'_>, doc: &ExtractedDoc, s: &Saved<'_>) -> Result<String, ToolError> {
    let id = radar_core::ids::new_id("ev");
    let is_fulltext = matches!(s.method, fetch_method::HTTP | fetch_method::RENDER | fetch_method::GITHUB)
        && matches!(s.kind, kind::PAGE | kind::FEED | kind::BROWSER_RENDER | kind::GITHUB_README)
        && doc.restriction.is_none()
        && doc.text.chars().count() >= 150;
    let mut conn = svc.db.pool().acquire().await.map_err(|e| internal(e.into()))?;
    evidence::insert(
        &mut conn,
        &evidence::NewEvidence {
            id: &id,
            run_id: Some(ctx.run_id),
            task_id: Some(ctx.task_id),
            source_id: ctx.source_id,
            url: s.url,
            final_url: s.final_url,
            discovered_from: s.discovered_from,
            link_grounded: s.link_grounded,
            fetch_method: s.method,
            http_status: s.status,
            title: doc.title.as_deref(),
            author: doc.author.as_deref(),
            published_at: doc.published_at.as_ref().map(clock::fmt_sql).as_deref(),
            language: doc.language.as_deref(),
            kind: s.kind,
            is_fulltext,
            restricted: doc.restriction.is_some(),
            // The kind is stored (captcha / login / forbidden / http / empty); the wording is in the tool call record.
            restriction: doc.restriction.as_ref().map(|r| r.0),
            readable_items: doc.readable_items as i64,
            content_hash: &doc.content_hash,
            excerpt: None,
            text: Some(&doc.text),
            images: &doc.images,
            links: &doc.links,
            search_snippet: s.search_snippet,
            ai_inferred: s.ai_inferred,
        },
    )
    .await
    .map_err(internal)?;
    Ok(id)
}

/// Bounded text view of a document for the model.
fn render(doc: &ExtractedDoc, ev_id: &str, view: &View, status: Option<u16>, final_url: Option<&str>, same_as: Option<&str>) -> String {
    let mut out = String::new();
    out.push_str(&format!("{}证据 {ev_id}", view.prefix));
    if let Some(status) = status {
        out.push_str(&format!(" ｜ HTTP {status}"));
    }
    out.push_str(&format!(" ｜ 类型: {} ｜ 用时 {}ms\n", kind_label(doc), view.elapsed_ms));
    if let Some(final_url) = final_url.filter(|u| !u.is_empty()) {
        if let Ok(u) = Url::parse(final_url) {
            out.push_str(&format!("最终地址: {}\n", net::display_url(&u)));
        }
    }
    if let Some(title) = &doc.title {
        out.push_str(&format!("标题: {title}\n"));
    }
    if let Some(author) = &doc.author {
        out.push_str(&format!("作者: {author}\n"));
    }
    if let Some(published) = &doc.published_at {
        out.push_str(&format!("发布时间: {}\n", clock::fmt_sql(published)));
    }
    if let Some(other) = same_as {
        out.push_str(&format!("注意: 内容与证据 {other} 相同（转载或重复读取），不是新信息。\n"));
    }
    let chars = doc.text.chars().count();
    if chars > 0 {
        let shown: String = doc.text.chars().take(view.max_chars).collect();
        let cut = if chars > view.max_chars { format!("，已截断，共 {chars} 字；需要更多时用更大的 max_chars 再读一次") } else { String::new() };
        out.push_str(&format!("正文（{chars} 字{cut}）:\n{shown}\n"));
    }
    if !doc.items.is_empty() {
        out.push_str(&format!("条目（{}）:\n", doc.items.len()));
        for (i, it) in doc.items.iter().take(MAX_ITEMS_SHOWN).enumerate() {
            out.push_str(&format!(" {}. {}  <{}>{}\n", i + 1, it.title, radar_core::redact::sanitize_url(&it.url), it.published_at.as_deref().map(|d| format!("  [{d}]")).unwrap_or_default()));
            if !it.summary.is_empty() {
                out.push_str(&format!("    {}\n", it.summary.chars().take(160).collect::<String>()));
            }
        }
        if doc.items.len() > MAX_ITEMS_SHOWN {
            out.push_str(&format!("（另有 {} 条未列出）\n", doc.items.len() - MAX_ITEMS_SHOWN));
        }
    }
    if !doc.links.is_empty() {
        let mut links: Vec<&LinkRef> = doc.links.iter().collect();
        links.sort_by_key(|l| hint_rank(&l.hint));
        out.push_str(&format!("链接（{}，[类型] 文字 <地址>；可用 link_ref 跟随）:\n", doc.links.len()));
        for l in links.iter().take(MAX_LINKS_SHOWN) {
            let label = if l.text.is_empty() { if l.hint.is_empty() { "链接".to_string() } else { l.hint.clone() } } else { l.text.clone() };
            out.push_str(&format!("  [{}] {} <{}>\n", if l.hint.is_empty() { "-" } else { l.hint.as_str() }, label, radar_core::redact::sanitize_url(&l.url)));
        }
        if doc.links.len() > MAX_LINKS_SHOWN {
            out.push_str(&format!("（另有 {} 个链接未列出）\n", doc.links.len() - MAX_LINKS_SHOWN));
        }
    }
    if !doc.images.is_empty() {
        out.push_str(&format!("图片（{}；序号用于 analyze_image）:\n", doc.images.len()));
        for (i, img) in doc.images.iter().take(10).enumerate() {
            out.push_str(&format!(" {}. {}{}\n", i + 1, radar_core::redact::sanitize_url(&img.url), if img.alt.is_empty() { String::new() } else { format!("（{}）", img.alt) }));
        }
    }
    out
}

fn hint_rank(hint: &str) -> u8 {
    match hint {
        "activity" => 0,
        "pricing" => 1,
        "changelog" => 2,
        "news" => 3,
        "feed" => 4,
        "docs" => 5,
        _ => 9,
    }
}

fn arg_max_chars(args: &Value) -> usize {
    args.get("max_chars").and_then(Value::as_u64).map(|n| (n as usize).clamp(1_000, 20_000)).unwrap_or(DEFAULT_MAX_CHARS)
}

fn arg_usize(args: &Value, key: &str, default: usize) -> usize {
    args.get(key).and_then(Value::as_u64).map(|n| n as usize).unwrap_or(default)
}

fn registrable(url: &Url) -> String {
    url.host_str().map(radar_db::repo::sources::registrable_domain).unwrap_or_default()
}

fn restriction_category(restriction: &str) -> &'static str {
    match restriction {
        "captcha" => categories::BLOCKED_CAPTCHA,
        "login" => categories::BLOCKED_LOGIN,
        "forbidden" => categories::BLOCKED_FORBIDDEN,
        "rate_limited" => categories::RATE_LIMITED,
        "http" => categories::HTTP_4XX,
        "not_a_feed" => categories::UNSUPPORTED_CONTENT,
        _ => categories::EMPTY,
    }
}

/// Saves a document, points at an earlier copy when the content is already
/// known, and returns the model's view — or the structured error of a page
/// that produced nothing readable.
async fn finish(svc: &ToolServices, ctx: &ToolContext<'_>, mut doc: ExtractedDoc, s: Saved<'_>, view: View) -> Result<ToolOutput, ToolError> {
    if let Some(status) = s.status.filter(|st| *st >= 400) {
        doc.restriction = Some(("http", format!("HTTP {status}: the page was not returned")));
    }
    if doc.restriction.is_none() && doc.text.trim().is_empty() && doc.items.is_empty() {
        doc.restriction = Some(("empty", "the page has no readable text".to_string()));
    }
    let same_as = if doc.restriction.is_none() { evidence::find_by_hash(&svc.db, ctx.run_id, &doc.content_hash).await.map_err(internal)? } else { None };
    let id = save(svc, ctx, &doc, &s).await?;
    if let Some((restriction, message)) = &doc.restriction {
        return Err(ToolError::new(restriction_category(restriction), format!("{message} (evidence {id})"))
            .with_hints(["the page was saved as restricted evidence; it does not count as checked", "do not try to get around the restriction — use another authorised route such as the official site, a feed, a public index or web search"]));
    }
    let new_content = same_as.is_none();
    let text = render(&doc, &id, &view, s.status.map(|x| x as u16), s.final_url, same_as.as_deref());
    let meta = json!({
        "evidence_id": id,
        "url": s.url,
        "final_url": s.final_url,
        "kind": doc.kind,
        "restricted": false,
        "content_hash": doc.content_hash,
        "new_content": new_content,
        "same_as": same_as,
        "items": doc.items.len(),
        "links": doc.links.len(),
        "images": doc.images,
    });
    let progress_note = (!new_content).then(|| format!("same content as evidence {}", same_as.unwrap_or_default()));
    Ok(ToolOutput { text, meta, progress: new_content, progress_note, content_hash: Some(doc.content_hash.clone()) })
}

// ---------------------------------------------------------------------------
// fetch_url / read_feed
// ---------------------------------------------------------------------------

fn link_ref_schema() -> Value {
    json!({
    "type": "object",
    "additionalProperties": false,
    "required": ["evidence_id", "url"],
    "properties": {
        "evidence_id": { "type": "string", "minLength": 3, "maxLength": 40 },
        "url": { "type": "string", "maxLength": 2048 }
    }
    })
}

fn fetch_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "url": { "type": "string", "maxLength": 2048, "description": "Absolute http(s) address to fetch." },
            "link_ref": { "description": "A link listed in evidence you already have.", "allOf": [link_ref_schema()] },
            "max_chars": { "type": "integer", "minimum": 1000, "maximum": 20000, "description": "How much page text to return (default 12000)." }
        }
    })
}

async fn fetch(svc: &ToolServices, ctx: &ToolContext<'_>, args: Value, feed_only: bool) -> Result<ToolOutput, ToolError> {
    let mut target = resolve_target(svc, &args).await?;
    let link_grounded = target.discovered_from.is_some();
    let max_chars = arg_max_chars(&args);
    let opts = RequestOptions { accept: if feed_only { FEED_ACCEPT } else { PAGE_ACCEPT }.to_string(), ..Default::default() };
    let started = Instant::now();

    // The second pass only happens when `read_feed` follows a page's
    // advertised feed link.
    for attempt in 0..2 {
        let parsed = Url::parse(&target.url).map_err(|_| ToolError::new(categories::INVALID_URL, "the URL cannot be parsed"))?;
        let breaker = names::host(&registrable(&parsed));
        svc.breakers.check(&breaker).await?;
        let result = svc.http.get(&target.url, &opts, ctx.cancel).await;
        svc.breakers.record(&breaker, result.is_ok(), result.as_ref().err().map(|e| e.category.as_str())).await;
        let resp = result?;
        let mut doc = extract::extract(&resp.url, resp.status, resp.content_type.as_deref(), &resp.text(), clock::now());
        let view = View { prefix: if resp.from_cache { "[来自本地缓存] " } else { "" }, max_chars, elapsed_ms: started.elapsed().as_millis() as i64 };

        if feed_only && doc.kind != "feed" && attempt == 0 {
            if let Some(feed) = doc.links.iter().find(|l| l.hint == "feed").cloned() {
                target.url = feed.url;
                continue;
            }
            doc.restriction = Some(("not_a_feed", "the address does not serve a feed and the page advertises none".to_string()));
        }
        let saved = Saved {
            url: &target.url,
            final_url: Some(resp.url.as_str()),
            discovered_from: target.discovered_from.as_deref(),
            link_grounded,
            method: fetch_method::HTTP,
            kind: if feed_only && doc.kind == "feed" { kind::FEED } else { evidence_kind(&doc) },
            status: Some(resp.status as i64),
            search_snippet: false,
            ai_inferred: false,
        };
        return finish(svc, ctx, doc, saved, view).await;
    }
    Err(ToolError::new(categories::UNSUPPORTED_CONTENT, "no feed could be read at this address"))
}

struct FetchUrl;

#[async_trait]
impl Tool for FetchUrl {
    fn name(&self) -> &'static str {
        "fetch_url"
    }
    fn spec(&self) -> ToolSpec {
        ToolSpec::function(
            "fetch_url",
            "Fetch a public web page and get its text, entries, links and images as saved evidence. Use `url` for an address you know, or `link_ref` to follow a link listed in evidence you already have — following links from an official page is what later counts as an official link chain.",
            fetch_schema(),
        )
    }
    fn fingerprint(&self, args: &Value) -> String {
        format!("fetch_url|{}", fetch_target(args))
    }
    async fn call(&self, ctx: &ToolContext<'_>, svc: &ToolServices, args: Value) -> Result<ToolOutput, ToolError> {
        fetch(svc, ctx, args, false).await
    }
}

struct ReadFeed;

#[async_trait]
impl Tool for ReadFeed {
    fn name(&self) -> &'static str {
        "read_feed"
    }
    fn spec(&self) -> ToolSpec {
        ToolSpec::function("read_feed", "Read an RSS / Atom / JSON feed and get its entries as saved evidence. If the address is a web page, its advertised feed is used instead.", fetch_schema())
    }
    fn fingerprint(&self, args: &Value) -> String {
        format!("read_feed|{}", fetch_target(args))
    }
    async fn call(&self, ctx: &ToolContext<'_>, svc: &ToolServices, args: Value) -> Result<ToolOutput, ToolError> {
        fetch(svc, ctx, args, true).await
    }
}

// ---------------------------------------------------------------------------
// web_search
// ---------------------------------------------------------------------------

struct WebSearch;

fn normalize_query(q: &str) -> String {
    q.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

#[async_trait]
impl Tool for WebSearch {
    fn name(&self) -> &'static str {
        "web_search"
    }
    fn spec(&self) -> ToolSpec {
        ToolSpec::function(
            "web_search",
            "Search the web. Results are snippets, never full text: open a result with fetch_url before relying on it. Every search counts against the daily search budget.",
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["query"],
                "properties": {
                    "query": { "type": "string", "minLength": 2, "maxLength": 300 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 20 }
                }
            }),
        )
    }
    fn fingerprint(&self, args: &Value) -> String {
        format!("web_search|{}", normalize_query(args["query"].as_str().unwrap_or("")))
    }
    fn resource(&self) -> Resource {
        Resource::Search
    }
    async fn call(&self, ctx: &ToolContext<'_>, svc: &ToolServices, args: Value) -> Result<ToolOutput, ToolError> {
        let query = args["query"].as_str().unwrap_or("").trim().to_string();
        let limit = arg_usize(&args, "limit", 8).clamp(1, 20);
        let started = Instant::now();
        let out = svc.search.search(&query, limit, ctx.cancel).await?;
        let mut text = format!(
            "搜索「{}」 ｜ 提供方: {}{} ｜ 用时 {}ms\n结果只是搜索摘要，不是全文；引用前先用 fetch_url 打开。\n",
            query,
            out.provider,
            if out.used_fallback { "（备用渠道）" } else { "" },
            started.elapsed().as_millis() as i64
        );
        if let Some(e) = &out.primary_error {
            text.push_str(&format!("主搜索渠道未使用: {e}\n"));
        }
        let mut ids = Vec::new();
        for (i, hit) in out.hits.iter().enumerate() {
            let mut snippet_doc = ExtractedDoc {
                kind: "search_snippet",
                title: Some(hit.title.clone()),
                published_at: hit.published_at.as_deref().and_then(clock::parse_sql),
                text: format!("{}\n{}", hit.title, hit.snippet),
                readable_items: 1,
                ..Default::default()
            };
            snippet_doc_hash(&mut snippet_doc);
            let id = save(
                svc,
                ctx,
                &snippet_doc,
                &Saved {
                    url: &hit.url,
                    final_url: None,
                    discovered_from: None,
                    link_grounded: false,
                    method: fetch_method::SEARCH,
                    kind: kind::SEARCH_SNIPPET,
                    status: None,
                    search_snippet: true,
                    ai_inferred: false,
                },
            )
            .await?;
            ids.push(id.clone());
            text.push_str(&format!(
                "{}. {}  <{}>{}\n   证据 {id}{}\n",
                i + 1,
                hit.title,
                radar_core::redact::sanitize_url(&hit.url),
                hit.published_at.as_deref().map(|d| format!("  [{d}]")).unwrap_or_default(),
                if hit.snippet.is_empty() { String::new() } else { format!(" — {}", truncate(&hit.snippet, 200)) }
            ));
        }
        if out.hits.is_empty() {
            text.push_str("没有结果。可以更换关键词、用 site: 限定官方域名，或直接访问已知的官方页面。\n");
        }
        let new = out.hits.len();
        Ok(ToolOutput {
            text,
            meta: json!({ "provider": out.provider, "used_fallback": out.used_fallback, "evidence_ids": ids, "hits": new, "new_content": new > 0 }),
            progress: new > 0,
            progress_note: (new > 0).then(|| format!("搜索得到 {new} 条摘要")),
            content_hash: None,
        })
    }
}

fn snippet_doc_hash(doc: &mut ExtractedDoc) {
    doc.content_hash = extract::content_hash(&doc.text);
    doc.simhash = extract::simhash64(&doc.text);
}

// ---------------------------------------------------------------------------
// github_query
// ---------------------------------------------------------------------------

struct GitHubQuery;

#[async_trait]
impl Tool for GitHubQuery {
    fn name(&self) -> &'static str {
        "github_query"
    }
    fn spec(&self) -> ToolSpec {
        ToolSpec::function(
            "github_query",
            "Query the official GitHub API about a repository: metadata (`repo`), README, releases, issues, commits, or search repositories (`search`). Results are saved as evidence.",
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["kind"],
                "properties": {
                    "kind": { "type": "string", "enum": ["repo", "readme", "releases", "issues", "commits", "search"] },
                    "repo": { "type": "string", "maxLength": 120, "description": "`owner/name`. Not needed for kind=search." },
                    "query": { "type": "string", "maxLength": 300, "description": "Repository search query (kind=search only)." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 30 }
                }
            }),
        )
    }
    fn fingerprint(&self, args: &Value) -> String {
        let kind = args["kind"].as_str().unwrap_or("");
        let target = if kind == "search" { normalize_query(args["query"].as_str().unwrap_or("")) } else { args["repo"].as_str().unwrap_or("").trim().to_lowercase() };
        let limit = if matches!(kind, "releases" | "issues" | "commits" | "search") { args["limit"].as_u64().map(|n| format!("|{n}")).unwrap_or_default() } else { String::new() };
        format!("github_query|{kind}|{target}{limit}")
    }
    async fn call(&self, ctx: &ToolContext<'_>, svc: &ToolServices, args: Value) -> Result<ToolOutput, ToolError> {
        let gh_kind = args["kind"].as_str().unwrap_or("");
        let repo = args["repo"].as_str().unwrap_or("").trim().to_string();
        let limit = arg_usize(&args, "limit", 10).clamp(1, 30);
        let started = Instant::now();
        let gh = &svc.github;
        let cancel = ctx.cancel;

        let (title, url, text, links, published, ev_kind): (String, String, String, Vec<LinkRef>, Option<chrono::DateTime<chrono::Utc>>, &'static str) = match gh_kind {
            "repo" => {
                let r = gh.repo(&repo, cancel).await?;
                let text = format!(
                    "仓库: {}\n描述: {}\n星标: {}\n主页: {}\n许可证: {}\n最近推送: {}\n已归档: {}\n",
                    r.full_name,
                    r.description.as_deref().unwrap_or("（无）"),
                    r.stars,
                    r.homepage.as_deref().unwrap_or("（无）"),
                    r.license.as_deref().unwrap_or("（无）"),
                    r.pushed_at.as_deref().unwrap_or("（未知）"),
                    if r.archived { "是" } else { "否" }
                );
                let links = r.homepage.as_ref().map(|h| LinkRef { url: h.clone(), text: "homepage".into(), hint: String::new() }).into_iter().collect();
                (r.full_name.clone(), r.html_url.clone(), text, links, r.pushed_at.as_deref().and_then(clock::parse_sql), kind::GITHUB_README)
            }
            "readme" => {
                let (owner, name) = validate_repo(&repo)?;
                let text = gh.readme(&repo, cancel).await?;
                (format!("{owner}/{name} — README"), format!("https://github.com/{owner}/{name}#readme"), text, Vec::new(), None, kind::GITHUB_README)
            }
            "releases" => {
                let (owner, name) = validate_repo(&repo)?;
                let list = gh.releases(&repo, limit, cancel).await?;
                let mut text = String::new();
                let mut links = Vec::new();
                for r in &list {
                    text.push_str(&format!("## {}{} — {}\n{}\n\n", r.tag_name, if r.prerelease { "（预发布）" } else { "" }, r.name, r.published_at.as_deref().unwrap_or("（未标注日期）")));
                    links.push(LinkRef { url: r.html_url.clone(), text: r.name.clone(), hint: "changelog".into() });
                }
                if text.is_empty() {
                    text.push_str("（没有发布记录）\n");
                }
                (format!("{owner}/{name} — Releases"), format!("https://github.com/{owner}/{name}/releases"), text, links, list.first().and_then(|r| r.published_at.as_deref()).and_then(clock::parse_sql), kind::GITHUB_RELEASE)
            }
            "issues" => {
                let (owner, name) = validate_repo(&repo)?;
                let list = gh.issues(&repo, "open", limit, cancel).await?;
                let mut text = String::new();
                let mut links = Vec::new();
                for i in &list {
                    text.push_str(&format!("#{} {}（{}，{}，@{}）\n{}\n\n", i.number, i.title, i.state, i.created_at.as_deref().unwrap_or("（未知日期）"), i.user.as_deref().unwrap_or("-"), truncate(&i.body, 400)));
                    links.push(LinkRef { url: i.html_url.clone(), text: format!("#{} {}", i.number, i.title), hint: "news".into() });
                }
                if text.is_empty() {
                    text.push_str("（没有未关闭的 issue）\n");
                }
                (format!("{owner}/{name} — Issues"), format!("https://github.com/{owner}/{name}/issues"), text, links, list.first().and_then(|i| i.created_at.as_deref()).and_then(clock::parse_sql), kind::GITHUB_ISSUE)
            }
            "commits" => {
                let (owner, name) = validate_repo(&repo)?;
                let list = gh.commits(&repo, limit, cancel).await?;
                let mut text = String::new();
                let mut links = Vec::new();
                for c in &list {
                    text.push_str(&format!("{}  {}  {} — {}\n", c.sha, c.date.as_deref().unwrap_or("                    "), c.author.as_deref().unwrap_or("-"), c.message.lines().next().unwrap_or("")));
                    links.push(LinkRef { url: c.html_url.clone(), text: c.message.lines().next().unwrap_or("").to_string(), hint: "changelog".into() });
                }
                if text.is_empty() {
                    text.push_str("（没有提交记录）\n");
                }
                (format!("{owner}/{name} — Commits"), format!("https://github.com/{owner}/{name}/commits"), text, links, list.first().and_then(|c| c.date.as_deref()).and_then(clock::parse_sql), kind::GITHUB_COMMIT)
            }
            "search" => {
                let query = args["query"].as_str().unwrap_or("").trim().to_string();
                if query.is_empty() {
                    return Err(ToolError::new(categories::INVALID_ARGUMENTS, "kind=search needs a `query`"));
                }
                let list = gh.search_repos(&query, limit, cancel).await?;
                let mut text = String::new();
                let mut links = Vec::new();
                for r in &list {
                    text.push_str(&format!("{}  ★{}  {}{}\n", r.full_name, r.stars, r.description.as_deref().unwrap_or(""), if r.archived { "  [已归档]" } else { "" }));
                    links.push(LinkRef { url: r.html_url.clone(), text: r.full_name.clone(), hint: String::new() });
                }
                if text.is_empty() {
                    text.push_str("（没有匹配的仓库）\n");
                }
                (format!("仓库搜索: {query}"), format!("https://github.com/search?q={}", url::form_urlencoded::byte_serialize(query.as_bytes()).collect::<String>()), text, links, None, kind::API_JSON)
            }
            _ => return Err(ToolError::new(categories::INVALID_ARGUMENTS, "unknown kind")),
        };

        let mut doc = ExtractedDoc {
            title: Some(title),
            text,
            links,
            published_at: published,
            language: Some("en".into()),
            readable_items: 1,
            ..Default::default()
        };
        doc.content_hash = extract::content_hash(&doc.text);
        doc.simhash = extract::simhash64(&doc.text);
        finish(
            svc,
            ctx,
            doc,
            Saved { url: &url, final_url: None, discovered_from: None, link_grounded: false, method: fetch_method::GITHUB, kind: ev_kind, status: None, search_snippet: false, ai_inferred: false },
            View { prefix: "[GitHub API] ", max_chars: DEFAULT_MAX_CHARS, elapsed_ms: started.elapsed().as_millis() as i64 },
        )
        .await
    }
}

// ---------------------------------------------------------------------------
// render_page
// ---------------------------------------------------------------------------

struct RenderPage;

#[async_trait]
impl Tool for RenderPage {
    fn name(&self) -> &'static str {
        "render_page"
    }
    fn spec(&self) -> ToolSpec {
        ToolSpec::function(
            "render_page",
            "Render a page in a headless browser (content produced by scripts) and get the resulting document as saved evidence. Much slower than fetch_url and limited to one page at a time; use it only when a plain fetch did not show the content.",
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["url"],
                "properties": { "url": { "type": "string", "maxLength": 2048 } }
            }),
        )
    }
    fn fingerprint(&self, args: &Value) -> String {
        format!("render_page|{}", fetch_target(args))
    }
    fn resource(&self) -> Resource {
        Resource::Browser
    }
    async fn call(&self, ctx: &ToolContext<'_>, svc: &ToolServices, args: Value) -> Result<ToolOutput, ToolError> {
        let raw = args["url"].as_str().unwrap_or("").trim();
        let url = Url::parse(raw).map_err(|_| ToolError::new(categories::INVALID_URL, "the URL cannot be parsed"))?;
        if svc.http.policy().respect_robots {
            // The browser cannot check robots.txt itself, so the page is not
            // rendered when its path is disallowed for us.
            let host = url.host_str().unwrap_or("");
            let port = url.port().map(|p| format!(":{p}")).unwrap_or_default();
            let robots_url = format!("{}://{host}{port}/robots.txt", url.scheme());
            let opts = RequestOptions { respect_robots: false, use_cache: true, max_bytes: 256 * 1024, accept: "text/plain, */*;q=0.1".into(), ..Default::default() };
            if let Ok(rules_doc) = svc.http.get(&robots_url, &opts, ctx.cancel).await {
                if rules_doc.status < 400 && !net::parse_robots(&rules_doc.text(), svc.http.ua_tokens()).allows(url.path()) {
                    return Err(ToolError::new(categories::ROBOTS_DISALLOWED, "robots.txt does not allow loading this page"));
                }
            }
        }
        let rendered = svc.browser.render(&url, ctx.cancel).await?;
        let final_url = Url::parse(&rendered.url).unwrap_or_else(|_| url.clone());
        let doc = extract::extract(&final_url, 200, Some("text/html"), &rendered.html, clock::now());
        finish(
            svc,
            ctx,
            doc,
            Saved {
                url: url.as_str(),
                final_url: Some(rendered.url.as_str()),
                discovered_from: None,
                link_grounded: false,
                method: fetch_method::RENDER,
                kind: kind::BROWSER_RENDER,
                status: Some(200),
                search_snippet: false,
                ai_inferred: false,
            },
            View { prefix: "[无头浏览器渲染] ", max_chars: DEFAULT_MAX_CHARS, elapsed_ms: rendered.elapsed_ms },
        )
        .await
    }
}

// ---------------------------------------------------------------------------
// analyze_image
// ---------------------------------------------------------------------------

struct AnalyzeImage;

fn image_schema() -> ToolSpec {
    ToolSpec::function(
        "analyze_image",
        "Read the text of an image (poster, screenshot, announcement graphic) with the vision model. Pass the evidence id of the page and the image number from its fetch result, or an image `url`. The answer is an AI inference: use it as a hint and confirm the benefit from a page you actually fetched.",
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "evidence_id": { "type": "string", "minLength": 3, "maxLength": 40 },
                "index": { "type": "integer", "minimum": 0, "maximum": 29, "description": "Image number from the fetch result, starting at 0." },
                "url": { "type": "string", "maxLength": 2048 }
            }
        }),
    )
}

#[async_trait]
impl Tool for AnalyzeImage {
    fn name(&self) -> &'static str {
        "analyze_image"
    }
    fn spec(&self) -> ToolSpec {
        image_schema()
    }
    fn fingerprint(&self, args: &Value) -> String {
        format!("analyze_image|{}|{}", args["evidence_id"].as_str().or(args["url"].as_str()).unwrap_or(""), args["index"].as_u64().unwrap_or(0))
    }
    fn resource(&self) -> Resource {
        Resource::Llm
    }
    async fn call(&self, ctx: &ToolContext<'_>, svc: &ToolServices, args: Value) -> Result<ToolOutput, ToolError> {
        let index = args["index"].as_u64().unwrap_or(0) as usize;
        let (image_url, origin): (String, Option<String>) = match args.get("evidence_id").and_then(Value::as_str) {
            Some(evidence_id) => {
                let row = evidence::get(&svc.db, evidence_id).await.map_err(internal)?.ok_or_else(|| ToolError::new(categories::INVALID_ARGUMENTS, "that evidence does not exist"))?;
                let image = row.images.get(index).ok_or_else(|| ToolError::new(categories::INVALID_ARGUMENTS, format!("that evidence has {} image(s); number {index} does not exist", row.images.len())))?;
                (image.url.clone(), Some(row.id))
            }
            None => {
                let raw = args["url"].as_str().unwrap_or("").trim();
                let parsed = Url::parse(raw).map_err(|_| ToolError::new(categories::INVALID_ARGUMENTS, "pass `evidence_id` + `index`, or an image `url`"))?;
                if !matches!(parsed.scheme(), "http" | "https") {
                    return Err(ToolError::new(categories::INVALID_URL, "only http and https image URLs are allowed"));
                }
                (parsed.to_string(), None)
            }
        };
        let Some(vision) = &svc.vision else {
            return Err(ToolError::new(categories::NOT_CONFIGURED, "no vision model is configured (LLM_VISION_MODEL)").with_hints(["record what the page text says and list the image as an unread gap"]));
        };
        let started = Instant::now();
        let llm_ctx = LlmContext { run_id: Some(ctx.run_id.to_string()), task_id: Some(ctx.task_id.to_string()), purpose: "analyze_image".into() };
        let answer = vision.describe(&image_url, IMAGE_PROMPT, &llm_ctx, ctx.cancel).await?;
        let mut doc = ExtractedDoc {
            title: Some(format!("图片文字识别：{}", truncate(&image_url, 120))),
            text: format!("（以下是视觉模型对图片内容的转写，属于 AI 推断，未经页面原文核实）\n{answer}"),
            readable_items: 1,
            ..Default::default()
        };
        doc.content_hash = extract::content_hash(&doc.text);
        finish(
            svc,
            ctx,
            doc,
            Saved {
                url: &image_url,
                final_url: None,
                discovered_from: origin.as_deref(),
                link_grounded: false,
                method: fetch_method::VISION,
                kind: kind::IMAGE_ANALYSIS,
                status: None,
                search_snippet: false,
                ai_inferred: true,
            },
            View { prefix: "[视觉模型 · AI 推断] ", max_chars: DEFAULT_MAX_CHARS, elapsed_ms: started.elapsed().as_millis() as i64 },
        )
        .await
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::{BrowserPool, BrowserSettings};
    use crate::health::Breakers;
    use crate::testutil::MockServer;
    use super::super::execute;
    use radar_core::config::{DailyLimits, HttpPolicy};
    use radar_db::repo::runs::{self, Lease};
    use tokio_util::sync::CancellationToken;

    async fn setup() -> (ToolServices, String, String, Lease) {
        radar_llm::http::install_crypto_provider();
        let db = radar_db::Db::open_memory().await.unwrap();
        let t0 = "2026-12-05T01:00:00.000Z";
        runs::run_create(&db, &runs::NewRun { id: "run-1", run_type: runs::run_type::SMOKE, report_date: "2026-12-05", started_at: t0, collect_deadline: None, send_mail: false, budget: &json!({}), config_snapshot: &json!({}) }).await.unwrap();
        assert!(runs::task_insert(&db, &task("t1", "s1")).await.unwrap());
        let claimed = runs::task_claim(&db, "t1", "w", t0, 60).await.unwrap().unwrap();
        let lease = Lease { task_id: "t1".into(), generation: claimed.lease_generation, owner: "w".into() };
        let breakers = Arc::new(Breakers::new(db.clone()));
        let policy = HttpPolicy { allow_private_network: true, allow_fake_ip_range: false, user_agent: "AIEggRadar/0.1 test".into(), max_body_bytes: 1024 * 1024, max_redirects: 5, respect_robots: false, robots_cache_hours: 24 };
        let http = Arc::new(net::HttpService::new(policy.clone(), 8, std::time::Duration::from_secs(10)));
        let browser = BrowserPool::start(BrowserSettings { executable: None, headless: true, no_sandbox: false, idle: std::time::Duration::from_secs(60), timeout: std::time::Duration::from_secs(20), concurrency: 1, allow_private: true, allow_fake_ip: false, user_agent: "AIEggRadar/0.1 test".into() }, breakers.clone());
        let svc = ToolServices {
            db: db.clone(),
            http,
            breakers: breakers.clone(),
            browser,
            search: crate::search::SearchService::with_providers(vec![], db.clone(), DailyLimits::default(), chrono_tz::Asia::Shanghai),
            github: crate::github::GitHubService::with_base("http://127.0.0.1:9", None, reqwest::Client::new(), breakers_for(&db).await),
            media: crate::media::MediaService::empty(db.clone(), breakers.clone()),
            vision: None,
            redactor: radar_core::redact::Redactor::new(Vec::<String>::new()),
        };
        (svc, "run-1".into(), t0.into(), lease)
    }

    async fn breakers_for(db: &radar_db::Db) -> Arc<Breakers> {
        Arc::new(Breakers::new(db.clone()))
    }

    fn task<'a>(id: &'a str, source: &'a str) -> runs::NewTask<'a> {
        runs::NewTask {
            id,
            run_id: "run-1",
            kind: runs::task_kind::SOURCE_BASE,
            root_task_id: id,
            parent_task_id: None,
            depth: 0,
            source_id: Some(source),
            source_config_version: Some(1),
            clue_key: None,
            offer_key: None,
            target_key: source,
            label: "test",
            priority: 0,
            pool: runs::pool::BASE,
            not_before: None,
            deadline_at: None,
        }
    }

    #[tokio::test]
    async fn fetch_saves_evidence_link_ref_following_is_recorded_and_repeats_are_flagged() {
        let (svc, run_id, _t0, lease) = setup().await;
        let page = MockServer::start_with(|req| {
            let path = req.split_whitespace().nth(1).unwrap_or("");
            match path {
                "/news" => (200, r#"<html lang="zh-CN"><head><title>Qoder 12 月活动</title><link rel="alternate" type="application/rss+xml" title="RSS" href="/feed.xml"></head><body><article><h1>签到送积分</h1><p>12 月期间每日签到可领取 100 积分，连续 7 天额外送 1000 积分。</p><p>活动面向全体注册用户，积分可用于抵扣模型调用费用，活动最终解释权归官方所有。每日额度数量有限，先到先得；如遇问题可在客户端内联系客服反馈。</p><p>本文由官方团队发布，转载请注明出处。更多十一月活动回顾与常见问题请访问帮助中心。</p><a href="/events/dec">活动中心</a><a href="/pricing">价格</a><a href="/login">登录</a></article></body></html>"#.to_string()),
                "/events/dec" => (200, r#"<html><head><title>活动中心</title></head><body><p>活动地址：客户端内「我的 → 签到」。</p></body></html>"#.to_string()),
                "/gone" => (404, "<html><body>Not found</body></html>".to_string()),
                "/wall" => (200, r#"<html><head><title>安全验证</title></head><body>请完成安全验证后继续访问</body></html>"#.to_string()),
                _ => (200, "<html><body><p>other</p></body></html>".to_string()),
            }
        })
        .await;
        let base = page.url();
        let registry = super::super::ToolRegistry::new();
        let cancel = CancellationToken::new();
        let ctx = |seq| ToolContext { run_id: &run_id, task_id: "t1", generation: lease.generation, source_id: Some("s1"), seq, cancel: &cancel };

        // Plain fetch.
        let out = execute(&registry, "fetch_url", json!({"url": format!("{base}/news")}), &ctx(1), &svc, &lease).await.unwrap();
        assert!(out.progress);
        assert!(out.text.contains("签到送积分") && out.text.contains("[activity] 活动中心") && out.text.contains("每日签到可领取 100 积分"), "{}", out.text);
        assert!(out.text.contains("[feed] RSS"), "advertised feeds are listed: {}", out.text);
        let ev_id = out.meta["evidence_id"].as_str().unwrap().to_string();
        let row = evidence::get(&svc.db, &ev_id).await.unwrap().unwrap();
        assert_eq!((row.kind.as_str(), row.is_fulltext, row.link_grounded, row.fetch_method.as_str()), (kind::PAGE, true, false, fetch_method::HTTP));
        assert_eq!(row.links.len(), 4, "two page links, login link and the advertised feed");

        // Following a recorded link: the chain is stored.
        let out = execute(&registry, "fetch_url", json!({"link_ref": {"evidence_id": ev_id, "url": format!("{base}/events/dec")}}), &ctx(2), &svc, &lease).await.unwrap();
        let followed = evidence::get(&svc.db, out.meta["evidence_id"].as_str().unwrap()).await.unwrap().unwrap();
        assert!(followed.link_grounded && followed.discovered_from.as_deref() == Some(ev_id.as_str()));
        assert!(out.text.contains("客户端内"));

        // A link that is not on the page is refused before any request.
        let err = execute(&registry, "fetch_url", json!({"link_ref": {"evidence_id": ev_id, "url": format!("{base}/not-there")}}), &ctx(3), &svc, &lease).await.err().unwrap();
        assert_eq!(err.category, categories::INVALID_ARGUMENTS);

        // Reading the same page again is not progress.
        let out = execute(&registry, "fetch_url", json!({"url": format!("{base}/news/?utm_source=x#top")}), &ctx(4), &svc, &lease).await.unwrap();
        assert!(!out.progress);
        assert!(out.text.contains("内容与证据") && out.meta["same_as"] == ev_id.as_str(), "{}", out.text);

        // HTTP errors and walls are saved as restricted evidence and returned as structured errors.
        let err = execute(&registry, "fetch_url", json!({"url": format!("{base}/gone")}), &ctx(5), &svc, &lease).await.err().unwrap();
        assert_eq!(err.category, categories::HTTP_4XX);
        let err = execute(&registry, "fetch_url", json!({"url": format!("{base}/wall")}), &ctx(6), &svc, &lease).await.err().unwrap();
        assert_eq!(err.category, categories::BLOCKED_CAPTCHA);
        let restricted = evidence::list_task(&svc.db, "t1").await.unwrap();
        let mut kinds: Vec<&str> = restricted.iter().filter(|e| e.restricted).filter_map(|e| e.restriction.as_deref()).collect();
        kinds.sort();
        assert_eq!(kinds, vec!["captcha", "http"]);

        // read_feed follows the advertised feed.
        let feed = MockServer::start((200, r#"<rss version="2.0"><channel><title>Qoder News</title><item><title>签到活动开始</title><link>https://qoder.example/a</link><pubDate>Fri, 04 Dec 2026 01:00:00 GMT</pubDate></item></channel></rss>"#.to_string())).await;
        let out = execute(&registry, "read_feed", json!({"url": feed.url()}), &ctx(7), &svc, &lease).await.unwrap();
        assert!(out.text.contains("订阅源") && out.text.contains("签到活动开始"));

        // Every call is in the ledger, errors included.
        let rows = runs::tool_calls_task(&svc.db, "t1", None).await.unwrap();
        assert_eq!(rows.len(), 7, "every call is in the ledger, rejected ones included");
        assert_eq!(rows.iter().filter(|r| r.status == "error").count(), 3);
        assert!(rows[0].fingerprint.starts_with("fetch_url|") && rows[0].resource_class == "http");

        // A stale lease cannot act.
        let stale = Lease { task_id: "t1".into(), generation: lease.generation + 5, owner: "ghost".into() };
        let err = execute(&registry, "fetch_url", json!({"url": format!("{base}/news")}), &ctx(9), &svc, &stale).await.err().unwrap();
        assert_eq!(err.category, categories::LEASE_LOST);
        assert_eq!(runs::tool_calls_task(&svc.db, "t1", None).await.unwrap().len(), 7, "nothing was written for the stale lease");
    }

    #[tokio::test]
    async fn search_github_and_image_tools_report_missing_capabilities_honestly() {
        let (svc, run_id, _t0, lease) = setup().await;
        let registry = super::super::ToolRegistry::new();
        let cancel = CancellationToken::new();
        let ctx = |seq| ToolContext { run_id: &run_id, task_id: "t1", generation: lease.generation, source_id: Some("s1"), seq, cancel: &cancel };
        let err = execute(&registry, "web_search", json!({"query": "qoder 积分"}), &ctx(1), &svc, &lease).await.err().unwrap();
        assert_eq!(err.category, categories::NOT_CONFIGURED);
        let err = execute(&registry, "analyze_image", json!({"url": "https://x.example/a.png"}), &ctx(2), &svc, &lease).await.err().unwrap();
        assert_eq!(err.category, categories::NOT_CONFIGURED);
        let err = execute(&registry, "github_query", json!({"kind": "readme", "repo": "acme/widget"}), &ctx(3), &svc, &lease).await.err().unwrap();
        assert!(matches!(err.category.as_str(), categories::NETWORK | categories::TIMEOUT), "{}", err.category);
        assert_eq!(execute(&registry, "github_query", json!({"kind": "readme", "repo": "../etc"}), &ctx(4), &svc, &lease).await.err().unwrap().category, categories::INVALID_ARGUMENTS);
    }
}
