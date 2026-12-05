//! Extraction of raw material: HTML pages / list pages, RSS·Atom·JSON feeds,
//! JSON APIs and plain text → one unified document model, plus content
//! fingerprints used for de-duplication and progress detection.

use std::io::Cursor;

use chrono::{DateTime, Datelike, Duration, NaiveDate, TimeZone, Utc};
use once_cell::sync::Lazy;
use regex::Regex;
use scraper::{ElementRef, Html, Node, Selector};
use serde::{Deserialize, Serialize};

use radar_core::ids::sha256_hex;
use radar_db::models::{ImageRef, LinkRef};

pub const MAX_TEXT: usize = 20_000;
const MAX_LINKS: usize = 300;
const MAX_ITEMS: usize = 80;
const MAX_IMAGES: usize = 30;

const SKIP_TAGS: &[&str] = &["script", "style", "noscript", "template", "svg", "iframe", "form", "nav", "header", "footer", "aside", "button", "select", "canvas", "video", "audio"];
const BLOCK_TAGS: &[&str] = &["p", "div", "li", "ul", "ol", "h1", "h2", "h3", "h4", "h5", "h6", "br", "tr", "table", "section", "article", "blockquote", "pre", "dd", "dt", "dl", "hr", "figure", "figcaption"];

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct ListItem {
    pub title: String,
    pub url: String,
    #[serde(default)]
    pub published_at: Option<String>,
    #[serde(default)]
    pub summary: String,
}

/// One extracted document.
#[derive(Debug, Clone, Default)]
pub struct ExtractedDoc {
    /// `page` | `list` | `feed` | `json` | `text`
    pub kind: &'static str,
    pub title: Option<String>,
    pub author: Option<String>,
    pub published_at: Option<DateTime<Utc>>,
    /// IANA zone that timestamps without an offset are read in (`""` = UTC).
    pub timezone: String,
    pub language: Option<String>,
    pub text: String,
    pub truncated: bool,
    pub content_hash: String,
    pub simhash: u64,
    pub links: Vec<LinkRef>,
    pub images: Vec<ImageRef>,
    pub items: Vec<ListItem>,
    pub readable_items: usize,
    pub restriction: Option<(&'static str, String)>,
}

impl ExtractedDoc {
    pub fn excerpt(&self) -> String {
        let flat: String = self.text.split_whitespace().collect::<Vec<_>>().join(" ");
        flat.chars().take(400).collect()
    }
}

fn sel(s: &'static str) -> Selector {
    Selector::parse(s).expect("static selector must be valid")
}

static A_HREF: Lazy<Selector> = Lazy::new(|| sel("a[href]"));
static TITLE_SEL: Lazy<Selector> = Lazy::new(|| sel("title"));
static META: Lazy<Selector> = Lazy::new(|| sel("meta"));
static IMG: Lazy<Selector> = Lazy::new(|| sel("img[src], img[data-src]"));
static BASE: Lazy<Selector> = Lazy::new(|| sel("base[href]"));
static ARTICLE: Lazy<Selector> = Lazy::new(|| sel("article"));
static MAIN: Lazy<Selector> = Lazy::new(|| sel("main, [role='main']"));
static H1: Lazy<Selector> = Lazy::new(|| sel("h1"));
static TIME_EL: Lazy<Selector> = Lazy::new(|| sel("time[datetime]"));
static LINK_ALT: Lazy<Selector> = Lazy::new(|| sel("link[rel~='alternate'][href], link[rel~='feed'][href]"));

static CAPTCHA_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new("(?i)(验证码|人机验证|安全验证|滑动验证|完成验证|验证您是|拖动滑块|Access denied|Just a moment|Checking your browser|Verify you are human|Attention Required|captcha|cf-chl|challenge-platform|security check|请完成安全验证|访问过于频繁)")
        .unwrap()
});
static LOGIN_TITLE_RE: Lazy<Regex> = Lazy::new(|| Regex::new("(?i)(^|\\s|【|\\[)(登录|登陆|sign in|log in|login)(\\s|$|】|\\]|_|-)|登录后").unwrap());
static JSONLD_DATE_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r#""datePublished"\s*:\s*"([^"]+)""#).unwrap());
// year, separator, month, separator, day, [hour, minute, second, zone]
static ISO_DATE_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(\d{4})([-/.年])(\d{1,2})([-/.月])(\d{1,2})日?(?:[ T](\d{1,2}):(\d{2})(?::(\d{2}))?\s*(Z|[+-]\d{2}:?\d{2})?)?").unwrap());
static CN_DATE_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(\d{1,2})月(\d{1,2})日(?:\s*(\d{1,2}):(\d{2}))?").unwrap());
static REL_DATE_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(\d+)\s*(秒|分钟|小时|天)前").unwrap());
static YESTERDAY_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"昨天\s*(\d{1,2}):(\d{2})").unwrap());
static TODAY_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"今天\s*(\d{1,2}):(\d{2})").unwrap());

/// Detects pages that did not yield real content: captcha walls, login
/// walls, empty shells. The first match wins.
pub fn detect_restriction(title: &str, text: &str, status: u16) -> Option<(&'static str, String)> {
    match status {
        401 => return Some(("login", "HTTP 401: authentication required".into())),
        403 => return Some(("forbidden", "HTTP 403: access forbidden".into())),
        429 => return Some(("rate_limited", "HTTP 429: rate limited".into())),
        _ => {}
    }
    let head: String = format!("{title}\n{}", text.chars().take(400).collect::<String>());
    if CAPTCHA_RE.is_match(&head) {
        return Some(("captcha", "page is an anti-bot verification page".into()));
    }
    if text.chars().count() < 400 && LOGIN_TITLE_RE.is_match(title) {
        return Some(("login", "page is a login wall".into()));
    }
    if text.trim().chars().count() < 20 {
        return Some(("empty", "page has no readable content".into()));
    }
    None
}

fn clean(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(300).collect()
}

fn text_of(el: ElementRef<'_>) -> String {
    clean(&el.text().collect::<String>())
}

/// Parses common date spellings found on Chinese and English pages.
pub fn parse_date_hint(s: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    parse_date_hint_in(s, now, None)
}

/// Like [`parse_date_hint`], but timestamps written without an offset are read
/// in `default_tz` when the caller knows where the page comes from.
pub fn parse_date_hint_in(s: &str, now: DateTime<Utc>, default_tz: Option<chrono_tz::Tz>) -> Option<DateTime<Utc>> {
    let cn = default_tz.unwrap_or(chrono_tz::Asia::Shanghai);
    if let Some(c) = ISO_DATE_RE.captures(s) {
        let y: i32 = c[1].parse().ok()?;
        let m: u32 = c[3].parse().ok()?;
        let d: u32 = c[5].parse().ok()?;
        let part = |i: usize, default: u32| c.get(i).and_then(|x| x.as_str().parse::<u32>().ok()).unwrap_or(default);
        let naive = NaiveDate::from_ymd_opt(y, m, d)?.and_hms_opt(part(6, 12).min(23), part(7, 0).min(59), part(8, 0).min(59))?;
        if let Some(z) = c.get(9).map(|x| x.as_str()) {
            let zone = match z.len() {
                1 => "+00:00".to_string(),
                4 => format!("{}:{}", &z[..3], &z[3..]),
                _ => z.to_string(),
            };
            let stamped = format!("{}{zone}", naive.format("%Y-%m-%dT%H:%M:%S"));
            let parsed = DateTime::parse_from_str(&stamped, "%Y-%m-%dT%H:%M:%S%:z").ok()?;
            return Some(parsed.with_timezone(&Utc));
        }
        return Some(in_zone(&naive, default_tz));
    }
    if let Some(c) = CN_DATE_RE.captures(s) {
        let m: u32 = c[1].parse().ok()?;
        let d: u32 = c[2].parse().ok()?;
        let hh = c.get(3).and_then(|x| x.as_str().parse::<u32>().ok()).unwrap_or(12);
        let mm = c.get(4).and_then(|x| x.as_str().parse::<u32>().ok()).unwrap_or(0);
        let this_year = now.with_timezone(&cn).year();
        let at = |year: i32| -> Option<chrono::NaiveDateTime> { NaiveDate::from_ymd_opt(year, m, d)?.and_hms_opt(hh.min(23), mm.min(59), 0) };
        // "12月30日" seen in January belongs to last year.
        let prev = at(this_year - 1);
        let cur = at(this_year)?;
        let local_now = now.with_timezone(&cn).naive_local();
        let naive = match prev {
            Some(prev) if cur > local_now + Duration::hours(24) => prev,
            _ => cur,
        };
        return cn.from_local_datetime(&naive).single().map(|d| d.with_timezone(&Utc));
    }
    if let Some(c) = REL_DATE_RE.captures(s) {
        let n: i64 = c[1].parse().ok()?;
        let delta = match &c[2] {
            "秒" => Duration::seconds(n),
            "分钟" => Duration::minutes(n),
            "小时" => Duration::hours(n),
            _ => Duration::days(n),
        };
        return Some(now - delta);
    }
    if let Some(c) = YESTERDAY_RE.captures(s) {
        let local = now.with_timezone(&cn).date_naive() - Duration::days(1);
        let hh = c[1].parse::<u32>().ok()?;
        let mm = c[2].parse::<u32>().ok()?;
        return cn.from_local_datetime(&local.and_hms_opt(hh.min(23), mm.min(59), 0)?).single().map(|d| d.with_timezone(&Utc));
    }
    if let Some(c) = TODAY_RE.captures(s) {
        let local = now.with_timezone(&cn).date_naive();
        let hh = c[1].parse::<u32>().ok()?;
        let mm = c[2].parse::<u32>().ok()?;
        return cn.from_local_datetime(&local.and_hms_opt(hh.min(23), mm.min(59), 0)?).single().map(|d| d.with_timezone(&Utc));
    }
    None
}

/// A timestamp without an offset: local time of the page when its zone is
/// known, UTC otherwise. Non-existent local times (DST gap) fall back to UTC.
fn in_zone(naive: &chrono::NaiveDateTime, tz: Option<chrono_tz::Tz>) -> DateTime<Utc> {
    match tz {
        Some(tz) => tz.from_local_datetime(naive).single().map(|d| d.with_timezone(&Utc)).unwrap_or_else(|| Utc.from_utc_datetime(naive)),
        None => Utc.from_utc_datetime(naive),
    }
}

/// Zone that offset-less page timestamps are most likely written in: Chinese
/// hosts, a `zh*` document language or mostly-Chinese text mean Beijing time.
fn likely_zone(url: &url::Url, language: Option<&str>, text: &str) -> chrono_tz::Tz {
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    let cn_host = [".cn", ".中国", ".公司", ".wang", ".xin"].iter().any(|t| host.ends_with(t));
    let zh_lang = language.is_some_and(|l| l.to_ascii_lowercase().starts_with("zh"));
    let total = text.chars().count().max(1);
    let cjk = text.chars().filter(|c| ('\u{4e00}'..='\u{9fff}').contains(c)).count();
    if cn_host || zh_lang || cjk * 4 > total {
        chrono_tz::Asia::Shanghai
    } else {
        chrono_tz::UTC
    }
}

/// Relevance hint for a link, used by the program to pre-fetch likely activity
/// pages. It is only a ranking aid — whether something is a benefit is still
/// decided by the agent.
pub fn link_hint(url: &url::Url, text: &str) -> &'static str {
    let u = url.as_str().to_ascii_lowercase();
    let t = text.to_lowercase();
    let has = |pats: &[&str]| pats.iter().any(|p| u.contains(p) || t.contains(p));
    if has(&["登录", "login", "sign in", "signin", "register", "注册"]) {
        "login"
    } else if has(&["活动", "优惠", "福利", "event", "campaign", "promo", "free", "trial", "credit", "gift", "赠送", "限免", "签到"]) {
        "activity"
    } else if has(&["价格", "定价", "计费", "pricing", "price", "billing", "quota", "额度"]) {
        "pricing"
    } else if has(&["更新日志", "changelog", "release", "whats-new", "what's new", "版本", "release-notes"]) {
        "changelog"
    } else if has(&["公告", "announce", "notice", "blog", "news", "博客", "资讯", "新闻", "文章", "article", "post"]) {
        "news"
    } else if has(&["docs", "文档", "help", "帮助", "support", "faq"]) {
        "docs"
    } else {
        ""
    }
}

/// Whether a plain link is very likely a feed (used for autodiscovery).
fn is_feed_link(u: &url::Url, text: &str) -> bool {
    let path = u.path().to_ascii_lowercase();
    let t = text.to_lowercase();
    let feed_word = t.contains("rss") || t.contains("订阅") || t.contains("feed");
    let feed_path = ["/feed", "/feed/", "/rss", "/rss/", "/rss.xml", "/feed.xml", "/atom.xml", "/feeds/posts/default"].contains(&path.as_str());
    feed_path || (feed_word && (path.contains("/feed") || path.contains("/rss") || path.ends_with(".xml")))
}

fn walk_text(node: ego_tree::NodeRef<'_, Node>, out: &mut String) {
    for child in node.children() {
        match child.value() {
            Node::Text(t) => out.push_str(&t.text),
            Node::Element(el) => {
                let name = el.name();
                if SKIP_TAGS.contains(&name) || el.attr("hidden").is_some() || el.attr("aria-hidden") == Some("true") || el.attr("style").is_some_and(|s| s.contains("display:none") || s.contains("display: none")) {
                    continue;
                }
                let block = BLOCK_TAGS.contains(&name);
                if block {
                    out.push('\n');
                }
                walk_text(child, out);
                if block {
                    out.push('\n');
                }
            }
            _ => {}
        }
    }
}

/// Normalises raw text: one block per line, whitespace collapsed, empty lines dropped.
pub fn normalize_text(raw: &str, limit: usize) -> (String, bool) {
    let mut lines: Vec<String> = Vec::new();
    for line in raw.split('\n') {
        let l = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if !l.is_empty() {
            lines.push(l);
        }
    }
    let mut text = lines.join("\n");
    let mut truncated = false;
    if text.chars().count() > limit {
        text = text.chars().take(limit).collect();
        truncated = true;
    }
    (text, truncated)
}

fn node_of<'a>(el: &ElementRef<'a>) -> ego_tree::NodeRef<'a, Node> {
    (**el).clone()
}

/// Extracts the main article text, preferring `<article>` / `<main>` over `<body>`.
pub fn main_text(doc: &Html) -> String {
    let candidates = [(&*ARTICLE, "article"), (&*MAIN, "main")];
    for (selector, _) in candidates {
        if let Some(best) = doc.select(selector).max_by_key(|e| e.text().count()) {
            let mut buf = String::new();
            walk_text(node_of(&best), &mut buf);
            if buf.chars().filter(|c| !c.is_whitespace()).count() >= 120 {
                return buf;
            }
        }
    }
    let mut buf = String::new();
    walk_text(doc.tree.root(), &mut buf);
    buf
}

fn meta_content(doc: &Html, keys: &[&str]) -> Option<String> {
    for m in doc.select(&META) {
        let name = m.value().attr("property").or_else(|| m.value().attr("name")).or_else(|| m.value().attr("itemprop")).unwrap_or("");
        if keys.iter().any(|k| k.eq_ignore_ascii_case(name)) {
            if let Some(c) = m.value().attr("content") {
                let c = clean(c);
                if !c.is_empty() {
                    return Some(c);
                }
            }
        }
    }
    None
}

fn looks_like_feed(body: &str, mime: Option<&str>) -> bool {
    let head: String = body.chars().take(600).collect::<String>();
    let head = head.trim_start_matches('\u{feff}');
    if mime.is_some_and(|m| m.contains("feed") || m.contains("rss") || m.contains("atom")) {
        return true;
    }
    let lower = head.to_ascii_lowercase();
    (lower.starts_with("<?xml") || lower.starts_with("<rss") || lower.starts_with("<feed")) && (lower.contains("<rss") || lower.contains("<feed"))
        || (lower.starts_with('{') && head.contains("jsonfeed.org"))
}

fn extract_feed(url: &url::Url, body: &str) -> Option<ExtractedDoc> {
    let feed = feed_rs::parser::parse(Cursor::new(body.as_bytes())).ok()?;
    let mut doc = ExtractedDoc { kind: "feed", ..Default::default() };
    doc.title = feed.title.map(|t| clean(&t.content)).filter(|t| !t.is_empty());
    for e in &feed.entries {
        if doc.items.len() >= MAX_ITEMS {
            break;
        }
        let raw = e.links.iter().find(|l| l.rel.as_deref() == Some("alternate")).or_else(|| e.links.first()).map(|l| l.href.clone());
        let Some(raw) = raw else { continue };
        // Resolve relative entry links against the feed URL.
        let link = url.join(&raw).map(|u| u.to_string()).unwrap_or(raw);
        let title = e.title.as_ref().map(|t| clean(&t.content)).unwrap_or_default();
        if title.is_empty() {
            continue;
        }
        let published = e.published.clone().or_else(|| e.updated.clone()).map(jiff_to_chrono);
        let summary = e
            .summary
            .as_ref()
            .map(|s| s.content.clone())
            .or_else(|| e.content.as_ref().and_then(|c| c.body.clone()))
            .map(|s| {
                let frag = Html::parse_fragment(&s);
                clean(&frag.root_element().text().collect::<String>())
            })
            .unwrap_or_default();
        doc.items.push(ListItem { title, url: link, published_at: published.map(|d| radar_core::clock::fmt_sql(&d)), summary: summary.chars().take(300).collect() });
    }
    doc.readable_items = doc.items.len();
    // Feed text = title + dated entries, so the agent can judge relevance
    // without a second fetch.
    let mut text = String::new();
    for (i, it) in doc.items.iter().enumerate() {
        text.push_str(&format!("{}. [{}] {}{}\n", i + 1, it.title, it.url, it.published_at.as_deref().map(|d| format!("  <{d}>")).unwrap_or_default()));
        if !it.summary.is_empty() {
            text.push_str(&format!("   {}\n", it.summary.chars().take(200).collect::<String>()));
        }
    }
    let (t, truncated) = normalize_text(&text, MAX_TEXT);
    doc.text = t;
    doc.truncated = truncated;
    Some(doc)
}

fn jiff_to_chrono(z: jiff::ZonedDateTime) -> DateTime<Utc> {
    let ts = z.timestamp();
    DateTime::<Utc>::from_timestamp(ts.as_second(), ts.subsec_nanosecond().unsigned_abs()).unwrap_or_default()
}

fn find_item_array(v: &serde_json::Value, depth: u32) -> Option<&Vec<serde_json::Value>> {
    if depth > 4 {
        return None;
    }
    match v {
        serde_json::Value::Array(a) if a.len() >= 2 && a.iter().all(|x| x.is_object()) => Some(a),
        serde_json::Value::Array(a) => a.iter().filter_map(|x| find_item_array(x, depth + 1)).next(),
        serde_json::Value::Object(m) => m.values().filter_map(|x| find_item_array(x, depth + 1)).max_by_key(|a| a.len()),
        _ => None,
    }
}

fn field<'a>(obj: &'a serde_json::Value, keys: &[&str]) -> Option<String> {
    for k in keys {
        if let Some(v) = obj.get(*k) {
            match v {
                serde_json::Value::String(s) if !s.trim().is_empty() => return Some(s.trim().to_string()),
                serde_json::Value::Number(n) => return Some(n.to_string()),
                _ => {}
            }
        }
    }
    None
}

fn extract_json(url: &url::Url, body: &str, now: DateTime<Utc>) -> ExtractedDoc {
    let mut doc = ExtractedDoc { kind: "json", ..Default::default() };
    let tz = likely_zone(url, None, body);
    doc.timezone = tz.name().to_string();
    let mut text = String::new();
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(body) {
        if looks_like_feed(body, None) {
            if let Some(items) = v.get("items").and_then(|x| x.as_array()) {
                for it in items.iter().take(MAX_ITEMS) {
                    let title = field(it, &["title", "name"]).unwrap_or_default();
                    let url = field(it, &["url", "external_url", "link"]).unwrap_or_default();
                    let summary = field(it, &["summary", "content_text", "content_html"]).unwrap_or_default();
                    let published = field(it, &["date_published", "date_modified", "published_at"]).and_then(|d| DateTime::parse_from_rfc3339(&d).ok()).map(|d| d.with_timezone(&Utc));
                    if !title.is_empty() && !url.is_empty() {
                        doc.items.push(ListItem { title, url, published_at: published.map(|p| radar_core::clock::fmt_sql(&p)), summary });
                    }
                }
                doc.kind = "feed";
            }
        }
        if doc.items.is_empty() {
            if let Some(arr) = find_item_array(&v, 0) {
                for it in arr.iter().take(MAX_ITEMS) {
                    let title = field(it, &["title", "name", "subject"]).unwrap_or_default();
                    let url = field(it, &["url", "link", "article_url", "href"]).unwrap_or_default();
                    let summary = field(it, &["content", "text", "digest", "desc", "description", "summary"]).unwrap_or_default();
                    let published = field(it, &["published_at", "publish_time", "create_time", "created_at", "time", "date"]).and_then(|d| DateTime::parse_from_rfc3339(&d).ok().map(|x| x.with_timezone(&Utc)).or_else(|| parse_date_hint_in(&d, now, Some(tz))));
                    if !title.is_empty() {
                        doc.items.push(ListItem { title: title.clone(), url, published_at: published.map(|p| radar_core::clock::fmt_sql(&p)), summary: summary.chars().take(300).collect() });
                        text.push_str(&format!("- {title}\n"));
                    }
                }
            }
        }
        if text.is_empty() {
            text = serde_json::to_string_pretty(&v).unwrap_or_default();
        }
    } else {
        text = body.to_string();
    }
    doc.readable_items = doc.items.len();
    let (t, truncated) = normalize_text(&text, MAX_TEXT);
    doc.text = t;
    doc.truncated = truncated;
    doc
}

fn extract_html(url: &url::Url, status: u16, body: &str, now: DateTime<Utc>) -> ExtractedDoc {
    let doc = Html::parse_document(body);
    let mut out = ExtractedDoc { kind: "page", ..Default::default() };
    let base = doc
        .select(&BASE)
        .next()
        .and_then(|e| e.value().attr("href"))
        .and_then(|h| url.join(h).ok())
        .unwrap_or_else(|| url.clone());

    out.title = meta_content(&doc, &["og:title", "twitter:title"])
        .or_else(|| doc.select(&TITLE_SEL).next().map(|e| text_of(e)))
        .or_else(|| doc.select(&H1).next().map(|e| text_of(e)))
        .filter(|t| !t.is_empty());
    out.author = meta_content(&doc, &["author", "article:author", "twitter:creator"]).filter(|a| !a.is_empty());
    out.language = doc.root_element().attr("lang").map(str::to_string);
    let raw = main_text(&doc);
    let tz = likely_zone(url, out.language.as_deref(), &raw);
    out.timezone = tz.name().to_string();
    out.published_at = meta_content(&doc, &["article:published_time", "datePublished", "date"]).and_then(|s| DateTime::parse_from_rfc3339(&s).ok().map(|d| d.with_timezone(&Utc)).or_else(|| parse_date_hint_in(&s, now, Some(tz))))
        .or_else(|| doc.select(&TIME_EL).next().and_then(|e| e.value().attr("datetime")).and_then(|s| DateTime::parse_from_rfc3339(s).ok().map(|d| d.with_timezone(&Utc))))
        .or_else(|| JSONLD_DATE_RE.captures(body).and_then(|c| DateTime::parse_from_rfc3339(&c[1]).ok().map(|d| d.with_timezone(&Utc))));

    // Links (before pruning navigation): absolute, http(s), de-duplicated.
    let mut seen = std::collections::HashSet::new();
    for a in doc.select(&A_HREF) {
        if out.links.len() >= MAX_LINKS {
            break;
        }
        let Some(href) = a.value().attr("href") else { continue };
        let Ok(abs) = base.join(href.trim()) else { continue };
        if !matches!(abs.scheme(), "http" | "https") || !abs.username().is_empty() {
            continue;
        }
        {
            let mut stripped = abs.clone();
            stripped.set_fragment(None);
            if !seen.insert(stripped.to_string()) {
                continue;
            }
        }
        let mut text = text_of(a);
        if text.is_empty() {
            text = a.select(&sel("img")).next().and_then(|i| i.value().attr("alt").map(str::to_string)).unwrap_or_default();
        }
        if text.is_empty() {
            text = a.value().attr("title").map(clean).unwrap_or_default();
        }
        let hint = link_hint(&abs, &text);
        out.links.push(LinkRef { url: abs.to_string(), text: clean(&text), hint: if hint.is_empty() && is_feed_link(&abs, &text) { "feed".to_string() } else { hint.to_string() } });
    }

    // Images: page images plus the social preview image.
    for m in doc.select(&META) {
        if out.images.len() >= MAX_IMAGES {
            break;
        }
        let key = m.value().attr("property").or_else(|| m.value().attr("name")).unwrap_or("");
        if (key == "og:image" || key == "og:image:secure_url" || key == "twitter:image") && !out.images.iter().any(|i| i.url.is_empty() || i.alt == "og:image") {
            if let Some(src) = m.value().attr("content").and_then(|c| base.join(c).ok()) {
                if matches!(src.scheme(), "http" | "https") {
                    out.images.push(ImageRef { url: src.to_string(), alt: "og:image".into() });
                }
            }
        }
    }
    for img in doc.select(&IMG) {
        if out.images.len() >= MAX_IMAGES {
            break;
        }
        let src = img.value().attr("src").or_else(|| img.value().attr("data-src")).unwrap_or("");
        if src.starts_with("data:") || src.is_empty() {
            continue;
        }
        let Ok(abs) = base.join(src) else { continue };
        if matches!(abs.scheme(), "http" | "https") {
            out.images.push(ImageRef { url: abs.to_string(), alt: clean(img.value().attr("alt").unwrap_or("")) });
        }
    }
    out.images.retain(|i| !i.url.is_empty());

    // Feed autodiscovery: `<link rel="alternate" type="…rss+xml|atom+xml|feed+json">`
    // and links that are obviously feeds, marked with the `feed` hint so the
    // agent (and `read_feed`) can find them without guessing.
    for l in doc.select(&LINK_ALT) {
        let ltype = l.value().attr("type").unwrap_or("").to_ascii_lowercase();
        if !(ltype.contains("rss") || ltype.contains("atom") || ltype.contains("feed") || l.value().attr("rel").is_some_and(|r| r.split_whitespace().any(|x| x == "feed"))) {
            continue;
        }
        let Some(href) = l.value().attr("href") else { continue };
        let Ok(abs) = base.join(href.trim()) else { continue };
        if matches!(abs.scheme(), "http" | "https") && !out.links.iter().any(|x| x.url == abs.as_str() && x.hint == "feed") {
            let text = l.value().attr("title").map(clean).filter(|t| !t.is_empty()).unwrap_or_else(|| "feed".into());
            out.links.push(LinkRef { url: abs.to_string(), text, hint: "feed".into() });
        }
    }

    // List items: title-like links, in document order, with nearby dates.
    for a in doc.select(&A_HREF) {
        if out.items.len() >= MAX_ITEMS {
            break;
        }
        let text = text_of(a);
        let chars = text.chars().count();
        let title_like = chars >= 8 && chars <= 160;
        if !title_like {
            continue;
        }
        let Some(href) = a.value().attr("href") else { continue };
        let Ok(abs) = base.join(href.trim()) else { continue };
        if !matches!(abs.scheme(), "http" | "https") || abs.path() == "/" || link_hint(&abs, &text) == "login" {
            continue;
        }
        let parent_text = node_of(&a).parent().map(|p| {
            let mut buf = String::new();
            walk_text(p, &mut buf);
            buf
        }).unwrap_or_default();
        let published = parse_date_hint_in(&parent_text.chars().take(300).collect::<String>(), now, Some(tz));
        out.items.push(ListItem { title: text.clone(), url: abs.to_string(), published_at: published.map(|d| radar_core::clock::fmt_sql(&d)), summary: String::new() });
    }

    let (text, truncated) = normalize_text(&raw, MAX_TEXT);
    out.text = text;
    out.truncated = truncated;
    out.readable_items = out.items.len().max(1);
    if out.items.len() >= 5 && out.text.lines().count() < out.items.len() * 3 {
        out.kind = "list";
    }
    out.restriction = detect_restriction(out.title.as_deref().unwrap_or(""), &out.text, status);
    out
}

/// Extracts a document from a response body.
pub fn extract(url: &url::Url, status: u16, content_type: Option<&str>, body: &str, now: DateTime<Utc>) -> ExtractedDoc {
    let mime = content_type.map(|c| c.split(';').next().unwrap_or("").trim().to_ascii_lowercase());
    let mut doc = if looks_like_feed(body, mime.as_deref()) {
        extract_feed(url, body).unwrap_or_else(|| extract_html(url, status, body, now))
    } else if mime.as_deref().is_some_and(|m| m.contains("json")) || body.trim_start().starts_with('{') || body.trim_start().starts_with('[') {
        extract_json(url, body, now)
    } else if mime.as_deref().is_none_or(|m| m.contains("html") || m.contains("xml") || m.is_empty()) && (body.contains('<') && body.contains('>')) {
        extract_html(url, status, body, now)
    } else {
        let mut d = ExtractedDoc { kind: "text", ..Default::default() };
        let (t, truncated) = normalize_text(body, MAX_TEXT);
        d.text = t;
        d.truncated = truncated;
        d.readable_items = 1;
        d
    };
    doc.content_hash = content_hash(&doc.text);
    doc.simhash = simhash64(&doc.text);
    if doc.language.is_none() {
        let cjk = doc.text.chars().filter(|c| ('\u{4e00}'..='\u{9fff}').contains(c)).count();
        doc.language = Some(if cjk * 3 > doc.text.chars().count() { "zh".into() } else { "en".into() });
    }
    if doc.timezone.is_empty() {
        doc.timezone = likely_zone(url, doc.language.as_deref(), &doc.text).name().to_string();
    }
    doc
}

// ---------------------------------------------------------------------------
// Fingerprints
// ---------------------------------------------------------------------------

fn normalize_for_hash(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .take(20_000)
        .collect()
}

/// Exact content hash of normalised text.
pub fn content_hash(text: &str) -> String {
    sha256_hex(normalize_for_hash(text).as_bytes())
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Character n-gram hashes of the normalised text (3-grams, 2-grams for very
/// short texts), the features SimHash and [`containment`] are computed on.
fn gram_hashes(text: &str) -> Vec<u64> {
    let chars: Vec<char> = normalize_for_hash(text).chars().collect();
    let n = if chars.len() < 40 { 2 } else { 3 };
    if chars.len() < n {
        return Vec::new();
    }
    chars
        .windows(n)
        .map(|w| {
            let mut bytes = Vec::with_capacity(n * 4);
            for c in w {
                bytes.extend_from_slice(&(*c as u32).to_le_bytes());
            }
            fnv1a64(&bytes)
        })
        .collect()
}

/// 64-bit SimHash over character n-grams. Near-duplicates (same article
/// republished) have a small Hamming distance; unrelated texts sit near 32.
pub fn simhash64(text: &str) -> u64 {
    let hashes = gram_hashes(text);
    if hashes.is_empty() {
        return fnv1a64(normalize_for_hash(text).as_bytes());
    }
    let mut weights = [0i64; 64];
    for h in hashes {
        for b in 0..64 {
            if h >> b & 1 == 1 {
                weights[b] += 1;
            } else {
                weights[b] -= 1;
            }
        }
    }
    let mut out = 0u64;
    for b in 0..64 {
        if weights[b] > 0 {
            out |= 1 << b;
        }
    }
    out
}

pub fn hamming(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

/// SimHash distance below which two texts of comparable length are *probably*
/// the same text (≈ cosine 0.67 between n-gram vectors). Unrelated texts have
/// a distance of 32 ± 4, so this is a cheap pre-filter; confirm with
/// [`same_text`].
pub const NEAR_DUP_MAX_DISTANCE: u32 = 18;

pub fn near_duplicate(a_hash: u64, a_len: usize, b_hash: u64, b_len: usize) -> bool {
    let (lo, hi) = (a_len.min(b_len), a_len.max(b_len));
    if hi > 0 && lo * 100 < hi * 50 {
        return false;
    }
    hamming(a_hash, b_hash) <= NEAR_DUP_MAX_DISTANCE
}

/// Set of character n-gram hashes for exact similarity checks.
pub fn ngram_set(text: &str) -> std::collections::HashSet<u64> {
    gram_hashes(text).into_iter().collect()
}

/// Share of the smaller n-gram set that is contained in the larger one.
/// Unlike Jaccard it stays at 1.0 when one copy carries extra framing.
pub fn containment(a: &std::collections::HashSet<u64>, b: &std::collections::HashSet<u64>) -> f32 {
    if a.is_empty() || b.is_empty() {
        return if a.is_empty() && b.is_empty() { 1.0 } else { 0.0 };
    }
    let (small, large) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    small.iter().filter(|g| large.contains(*g)).count() as f32 / small.len() as f32
}

pub const SAME_TEXT_CONTAINMENT: f32 = 0.8;

/// Whether two texts are the same content (syndication, minor edits). Short
/// texts must match exactly; they do not carry enough n-grams to compare.
pub fn same_text(a: &str, b: &str) -> bool {
    if content_hash(a) == content_hash(b) {
        return true;
    }
    let (sa, sb) = (ngram_set(a), ngram_set(b));
    sa.len() >= 20 && sb.len() >= 20 && containment(&sa, &sb) >= SAME_TEXT_CONTAINMENT
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 5, 2, 0, 0).unwrap()
    }

    #[test]
    fn extracts_article_metadata_links_and_text() {
        let html = r#"<html lang="zh-CN"><head><title>Qoder 12 月活动 - Test</title><meta property="article:published_time" content="2026-12-04T10:00:00+08:00"><meta name="author" content="官方"></head><body><nav><a href="/login">登录</a></nav><article><h1>Qoder 签到送积分</h1><p>12 月期间每日签到可领取 100 积分，连续 7 天额外送 1000 积分。</p><p>活动地址：<a href="/events/dec">活动中心</a></p><a href="/pricing">价格页</a></article><script>var x = "ignored script text";</script></body></html>"#;
        let url = url::Url::parse("https://qoder.example/news/dec").unwrap();
        let doc = extract(&url, 200, Some("text/html; charset=utf-8"), html, now());
        assert_eq!(doc.kind, "page");
        assert_eq!(doc.title.as_deref(), Some("Qoder 12 月活动 - Test"));
        assert_eq!(doc.author.as_deref(), Some("官方"));
        assert_eq!(doc.language.as_deref(), Some("zh-CN"));
        assert!(doc.published_at.is_some());
        assert!(doc.text.contains("每日签到可领取 100 积分"));
        assert!(!doc.text.contains("ignored script"), "script text must be dropped");
        assert!(doc.links.iter().any(|l| l.url == "https://qoder.example/events/dec" && l.hint == "activity"));
        assert!(doc.links.iter().any(|l| l.hint == "pricing"));
        assert!(doc.restriction.is_none());
        assert_eq!(doc.content_hash.len(), 64);
    }

    #[test]
    fn detects_list_pages_and_dates() {
        let mut html = String::from("<html><head><title>AI 工具集</title></head><body><ul>");
        for i in 0..8 {
            html.push_str(&format!("<li><a href='/post/{i}'>第 {i} 篇关于 AI 编程工具送积分活动的详细报道</a><span>2026-12-0{} 10:00</span></li>", i % 6 + 1));
        }
        html.push_str("</ul></body></html>");
        let url = url::Url::parse("https://ai.example/").unwrap();
        let doc = extract(&url, 200, Some("text/html"), &html, now());
        assert_eq!(doc.kind, "list");
        assert_eq!(doc.items.len(), 8);
        assert!(doc.items[0].published_at.as_deref().unwrap().starts_with("2026-12-01"));
    }

    #[test]
    fn parses_feeds() {
        let rss = r#"<rss version="2.0"><channel><title>FreeEgg</title><item><title>Qoder 送 1000 积分</title><link>https://freeegg.example/a</link><pubDate>Thu, 03 Dec 2026 01:00:00 GMT</pubDate><description>正文摘要</description></item><item><title>WorkBuddy 限免</title><link>https://freeegg.example/b</link></item></channel></rss>"#;
        let url = url::Url::parse("https://freeegg.example/feed").unwrap();
        let doc = extract(&url, 200, Some("application/rss+xml"), rss, now());
        assert_eq!(doc.kind, "feed");
        assert_eq!(doc.title.as_deref(), Some("FreeEgg"));
        assert_eq!(doc.items.len(), 2);
        assert_eq!(doc.items[0].published_at.as_deref(), Some("2026-12-03T01:00:00.000Z"));
        assert!(doc.text.contains("WorkBuddy 限免"));
    }

    #[test]
    fn detects_restricted_pages() {
        assert_eq!(detect_restriction("安全验证", "请完成安全验证后继续访问", 200).map(|(k, _)| k), Some("captcha"));
        assert_eq!(detect_restriction("Just a moment...", "", 403).map(|(k, _)| k), Some("forbidden"));
        assert_eq!(detect_restriction("登录 - 某站", "请输入账号密码", 200).map(|(k, _)| k), Some("login"));
        assert_eq!(detect_restriction("空", "", 200).map(|(k, _)| k), Some("empty"));
        assert!(detect_restriction("正常文章", &"内容".repeat(300), 200).is_none());
    }

    #[test]
    fn dates_and_hints() {
        let t = now();
        assert!(parse_date_hint("发布于 2026-12-03 08:30", t).is_some());
        assert!(parse_date_hint("3小时前", t).unwrap() < t);
        assert!(parse_date_hint("12月4日", t).is_some());
        assert!(parse_date_hint("昨天 09:10", t).is_some());
        let u = url::Url::parse("https://x.example/changelog/").unwrap();
        assert_eq!(link_hint(&u, ""), "changelog");
        assert_eq!(link_hint(&url::Url::parse("https://x.example/").unwrap(), "用户登录"), "login");
    }

    #[test]
    fn simhash_separates_different_and_matches_syndicated_text() {
        let a = "Qoder 在十二月推出签到活动，每日签到可以领取一百积分，连续签到七天额外赠送一千积分，活动截止到十二月三十一日，需要登录账号才能参与，积分可以用于调用模型。";
        let b = format!("{a} 转载自官网。");
        let c = "完全不同的另一篇文章，讲的是某个海外厂商发布了新版本的编程助手，并且调整了 API 的定价策略，免费额度有所变化，需要关注官方文档的更新说明才能了解具体情况。";
        let (ha, hb, hc) = (simhash64(a), simhash64(&b), simhash64(c));
        assert!(near_duplicate(ha, a.len(), hb, b.len()), "hamming={}", hamming(ha, hb));
        assert!(same_text(a, &b));
        assert!(!near_duplicate(ha, a.len(), hc, c.len()), "hamming={}", hamming(ha, hc));
        assert!(!same_text(a, c));
        // A copy that carries a lot of extra framing is still the same text.
        let framed = format!("编者按：以下内容整理自网络，仅供参考。\n{a}\n免责声明：本文内容均为公开信息。");
        assert!(same_text(a, &framed));
        assert!(!same_text("短文本甲", "短文本乙"));
        assert!(same_text("短文本甲", "短文本甲"));
        assert_eq!(content_hash(a), content_hash(a));
        assert_ne!(content_hash(a), content_hash(c));
    }

    #[test]
    fn offset_less_dates_follow_the_page_zone() {
        let t = now();
        // Beijing midnight is the previous day in UTC.
        let cn = parse_date_hint_in("2026-12-04 00:30", t, Some(chrono_tz::Asia::Shanghai)).unwrap();
        assert_eq!(radar_core::clock::fmt_sql(&cn), "2026-12-03T16:30:00.000Z");
        let utc = parse_date_hint_in("2026-12-04 00:30", t, None).unwrap();
        assert_eq!(radar_core::clock::fmt_sql(&utc), "2026-12-04T00:30:00.000Z");
        // An explicit offset always wins.
        let zoned = parse_date_hint("2026-12-04T00:30:00+08:00", t).unwrap();
        assert_eq!(radar_core::clock::fmt_sql(&zoned), "2026-12-03T16:30:00.000Z");
        assert_eq!(radar_core::clock::fmt_sql(&parse_date_hint("2026-12-04T08:00Z", t).unwrap()), "2026-12-04T08:00:00.000Z");
        let en = url::Url::parse("https://vendor.example/changelog").unwrap();
        let zh = url::Url::parse("https://vendor.example.cn/news").unwrap();
        assert_eq!(likely_zone(&en, Some("en"), "release notes").name(), "UTC");
        assert_eq!(likely_zone(&zh, None, "发布说明").name(), "Asia/Shanghai");
        assert_eq!(likely_zone(&en, None, "新版编程助手发布了").name(), "Asia/Shanghai");
    }

    #[test]
    fn json_items_are_recognised() {
        let body = r#"{"data":{"list":[{"title":"文章 A","url":"https://x.example/a","publish_time":"2026-12-04T01:00:00Z"},{"title":"文章 B","url":"https://x.example/b","publish_time":"2026-12-03"}]}}"#;
        let url = url::Url::parse("https://x.example/api/list").unwrap();
        let doc = extract(&url, 200, Some("application/json"), body, now());
        assert_eq!(doc.kind, "json");
        assert_eq!(doc.items.len(), 2);
        assert!(doc.items[1].published_at.as_deref().unwrap().starts_with("2026-12-03"));
    }
}
