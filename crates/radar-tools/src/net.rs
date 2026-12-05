//! URL policy and the SSRF-guarded HTTP client (spec 10.2).
//!
//! Every outbound request made on behalf of an agent goes through
//! [`HttpService::get`], which enforces:
//!
//! * `http`/`https` only, no credentials in the URL;
//! * the host is resolved and **every** address must be public (loopback,
//!   private, link-local, CGNAT, multicast, documentation and cloud metadata
//!   ranges are rejected, including non-canonical IPv4 spellings such as
//!   `2130706433` or `0x7f.0.0.1`);
//! * the connection is then pinned to the validated addresses, so a DNS
//!   rebinding between check and connect cannot redirect it;
//! * every redirect hop is validated again (≤ `HTTP_MAX_REDIRECTS`);
//! * `robots.txt` is respected (including `Crawl-delay`);
//! * global and per-host concurrency limits, a body-size cap and timeouts;
//! * cancellation stops the request immediately.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dashmap::DashMap;
use once_cell::sync::Lazy;
use radar_core::config::HttpPolicy;
use regex::Regex;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;

use crate::error::ToolError;

// ---------------------------------------------------------------------------
// Address classification
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpClass {
    Public,
    Loopback,
    Private,
    LinkLocal,
    Cgnat,
    Reserved,
    Multicast,
    Unspecified,
    /// 198.18.0.0/15: not routable on the Internet; seen as the fake-IP
    /// answers of a local TUN proxy.
    Benchmark,
}

impl IpClass {
    fn name(self) -> &'static str {
        match self {
            IpClass::Public => "public",
            IpClass::Loopback => "loopback",
            IpClass::Private => "private",
            IpClass::LinkLocal => "link-local",
            IpClass::Cgnat => "carrier-grade NAT",
            IpClass::Reserved => "reserved",
            IpClass::Multicast => "multicast",
            IpClass::Unspecified => "unspecified",
            IpClass::Benchmark => "benchmark range (198.18.0.0/15, fake-IP answers of a local TUN proxy)",
        }
    }
}

fn v4_in(ip: [u8; 4], net: [u8; 4], bits: u32) -> bool {
    let mask = if bits == 0 { 0 } else { u32::MAX << (32 - bits) };
    u32::from_be_bytes(ip) & mask == u32::from_be_bytes(net) & mask
}

pub fn classify_ipv4(ip: Ipv4Addr) -> IpClass {
    let o = ip.octets();
    if ip.is_loopback() {
        IpClass::Loopback
    } else if ip.is_private() {
        IpClass::Private
    } else if ip.is_link_local() {
        IpClass::LinkLocal
    } else if ip.is_unspecified() || ip.is_broadcast() {
        IpClass::Unspecified
    } else if (224..=255).contains(&o[0]) {
        if (224..=239).contains(&o[0]) { IpClass::Multicast } else { IpClass::Reserved }
    } else if o[0] == 0 {
        IpClass::Reserved // "this network"
    } else if v4_in(o, [100, 64, 0, 0], 10) {
        IpClass::Cgnat
    } else if v4_in(o, [198, 18, 0, 0], 15) {
        IpClass::Benchmark
    } else if v4_in(o, [192, 0, 0, 0], 24)
        || v4_in(o, [192, 0, 2, 0], 24)
        || v4_in(o, [192, 88, 99, 0], 24)
        || v4_in(o, [198, 51, 100, 0], 24)
        || v4_in(o, [203, 0, 113, 0], 24)
    {
        IpClass::Reserved // IETF protocol assignments and TEST-NET-1/2/3
    } else {
        IpClass::Public
    }
}

fn v6_in(ip: &[u16; 8], base: &[u16; 8], bits: u32) -> bool {
    let mut remaining = bits;
    for i in 0..8 {
        if remaining == 0 {
            return true;
        }
        let take = remaining.min(16);
        let mask = if take == 16 { u16::MAX } else { u16::MAX << (16 - take) };
        if ip[i] & mask != base[i] & mask {
            return false;
        }
        remaining -= take;
    }
    true
}

pub fn classify_ipv6(ip: Ipv6Addr) -> IpClass {
    let s = ip.segments();
    // IPv4-mapped and NAT64 embed an IPv4 address that decides the class.
    if let Some(v4) = ip.to_ipv4_mapped() {
        return classify_ipv4(v4);
    }
    if v6_in(&s, &[0x64, 0xff9b, 0, 0, 0, 0, 0, 0], 96) || s[0] == 0x2002 {
        return classify_ipv4(Ipv4Addr::new((s[6] >> 8) as u8, s[6] as u8, (s[7] >> 8) as u8, s[7] as u8));
    }
    if ip.is_loopback() || ip.is_unspecified() {
        IpClass::Loopback
    } else if v6_in(&s, &[0xfc00, 0, 0, 0, 0, 0, 0, 0], 7) {
        IpClass::Private
    } else if v6_in(&s, &[0xfe80, 0, 0, 0, 0, 0, 0, 0], 10) {
        IpClass::LinkLocal
    } else if v6_in(&s, &[0xff00, 0, 0, 0, 0, 0, 0, 0], 8) {
        IpClass::Multicast
    } else if v6_in(&s, &[0x2001, 0xdb8, 0, 0, 0, 0, 0, 0], 32) {
        IpClass::Reserved // documentation
    } else if v6_in(&s, &[0x100, 0, 0, 0, 0, 0, 0, 0], 64)
        || v6_in(&s, &[0x2001, 0, 0, 0, 0, 0, 0, 0], 32)
        || v6_in(&s, &[0x2001, 0x2, 0, 0, 0, 0, 0, 0], 48)
        || v6_in(&s, &[0x2001, 0x10, 0, 0, 0, 0, 0, 0], 28)
        || v6_in(&s, &[0x3fff, 0, 0, 0, 0, 0, 0, 0], 20)
        || v6_in(&s, &[0x5f00, 0, 0, 0, 0, 0, 0, 0], 16)
    {
        IpClass::Reserved
    } else {
        IpClass::Public
    }
}

pub fn classify_ip(ip: IpAddr) -> IpClass {
    match ip {
        IpAddr::V4(v4) => classify_ipv4(v4),
        IpAddr::V6(v6) => classify_ipv6(v6),
    }
}

pub fn is_public_ip(ip: IpAddr) -> bool {
    classify_ip(ip) == IpClass::Public
}

fn is_metadata(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4_in(v4.octets(), [169, 254, 169, 254], 32),
        IpAddr::V6(v6) => v6.segments()[..5] == [0xfd00, 0xec2, 0, 0, 0],
    }
}

/// `inet_aton`-style parsing of non-canonical IPv4 spellings:
/// `127.1`, `2130706433`, `0x7f.0.0.1`, `0177.0.0.1`.
pub fn parse_ipv4_loose(host: &str) -> Option<Ipv4Addr> {
    if host.contains(':') || host.is_empty() {
        return None;
    }
    let parts: Vec<&str> = host.split('.').collect();
    if !(1..=4).contains(&parts.len()) {
        return None;
    }
    let mut nums = Vec::with_capacity(4);
    for p in &parts {
        if p.is_empty() || p.len() > 10 || !p.chars().all(|c| c.is_ascii_alphanumeric()) {
            return None;
        }
        let (radix, digits) = if let Some(h) = p.strip_prefix("0x").or_else(|| p.strip_prefix("0X")) {
            (16, if h.is_empty() { "0" } else { h })
        } else if p.len() > 1 && p.starts_with('0') {
            (8, &p[1..])
        } else {
            (10, *p)
        };
        nums.push(u32::from_str_radix(digits, radix).ok()?);
    }
    let last_bits = 8 * (5 - nums.len());
    let limit: u64 = if last_bits == 32 { 1 << 32 } else { 1u64 << last_bits };
    let last = *nums.last()? as u64;
    let prefix = &nums[..nums.len() - 1];
    if last >= limit || prefix.iter().any(|&n| n > 255) {
        return None;
    }
    let mut octets = [0u8; 4];
    for (i, &n) in prefix.iter().enumerate() {
        octets[i] = n as u8;
    }
    let mut v = last as u32;
    for i in (prefix.len()..4).rev() {
        octets[i] = (v & 0xff) as u8;
        v >>= 8;
    }
    Some(Ipv4Addr::from(octets))
}

fn parse_host(host: &str) -> Option<IpAddr> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Some(ip);
    }
    parse_ipv4_loose(host).map(IpAddr::V4)
}

// ---------------------------------------------------------------------------
// Target validation
// ---------------------------------------------------------------------------

/// A validated request target with pinned addresses.
#[derive(Debug, Clone)]
pub struct Target {
    pub url: url::Url,
    pub host: String,
    pub port: u16,
    pub addrs: Vec<SocketAddr>,
    pub is_ip_literal: bool,
}

impl Target {
    /// `host` or `host:port` for non-default ports.
    pub fn authority(&self) -> String {
        let default = matches!(self.url.scheme(), "https") && self.port == 443 || matches!(self.url.scheme(), "http") && self.port == 80;
        if default {
            self.host.clone()
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

pub async fn resolve_public(host: &str, port: u16, allow_private: bool, allow_fake_ip: bool) -> Result<Vec<SocketAddr>, ToolError> {
    let lower = host.to_ascii_lowercase();
    if lower == "localhost" || lower.ends_with(".localhost") || lower.ends_with(".local") || lower.ends_with(".internal") || lower.ends_with(".home.arpa") {
        return Err(ToolError::new("ssrf_rejected", "local network names are not allowed"));
    }
    let addrs: Vec<IpAddr> = match parse_host(&lower) {
        Some(ip) => vec![ip],
        None => {
            let lookup = tokio::time::timeout(Duration::from_secs(8), tokio::net::lookup_host((lower.as_str(), port))).await;
            match lookup {
                Err(_) => return Err(ToolError::new("dns_failed", "name resolution timed out")),
                Ok(Err(e)) => return Err(ToolError::new("dns_failed", format!("name resolution failed: {}", e.to_string().chars().take(120).collect::<String>()))),
                Ok(Ok(iter)) => iter.map(|a| a.ip()).collect(),
            }
        }
    };
    if addrs.is_empty() {
        return Err(ToolError::new("dns_failed", "name resolved to no addresses"));
    }
    for ip in &addrs {
        // Cloud metadata endpoints are never allowed, not even in test mode.
        if is_metadata(*ip) {
            return Err(ToolError::new("ssrf_rejected", "cloud metadata address 169.254.169.254 is not allowed"));
        }
        if !allow_private {
            let class = classify_ip(*ip);
            // Only the fake-IP range can be tolerated by explicit setting;
            // loopback, private, link-local, CGNAT and reserved never can.
            if class != IpClass::Public && !(allow_fake_ip && class == IpClass::Benchmark) {
                return Err(ToolError::new("ssrf_rejected", format!("{} address is not allowed", class.name())));
            }
        }
    }
    Ok(addrs.into_iter().map(|ip| SocketAddr::new(ip, port)).collect())
}

/// Validates a URL string: scheme, credentials, host, and resolved addresses.
pub async fn validate_url(raw: &str, policy: &HttpPolicy) -> Result<Target, ToolError> {
    let trimmed = raw.trim();
    if trimmed.len() > 2048 {
        return Err(ToolError::new("invalid_url", "URL is too long"));
    }
    let url = url::Url::parse(trimmed).map_err(|_| ToolError::new("invalid_url", "URL cannot be parsed"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(ToolError::new("invalid_url", "only http and https URLs are allowed"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(ToolError::new("invalid_url", "URLs with credentials are not allowed"));
    }
    let host = url.host_str().ok_or_else(|| ToolError::new("invalid_url", "URL has no host"))?.trim_end_matches('.').to_ascii_lowercase();
    let is_ip_literal = parse_host(&host).is_some();
    let port = url.port_or_known_default().unwrap_or(80);
    let addrs = resolve_public(&host, port, policy.allow_private_network, policy.allow_fake_ip_range).await?;
    Ok(Target { url, host, port, addrs, is_ip_literal })
}

// ---------------------------------------------------------------------------
// robots.txt
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct RobotsRules {
    rules: Vec<(Regex, bool)>, // (matcher, allow)
    pub crawl_delay: Option<Duration>,
    /// robots.txt returned a server error: crawl nothing for a short while.
    pub unavailable: bool,
}

impl RobotsRules {
    /// Most specific (longest) match wins; ties go to `Allow`.
    pub fn allows(&self, path: &str) -> bool {
        if self.unavailable {
            return false;
        }
        let mut best: Option<(usize, bool)> = None;
        for (re, allow) in &self.rules {
            if let Some(m) = re.find(path) {
                let len = m.end() - m.start();
                match best {
                    Some((bl, _)) if bl > len => {}
                    Some((bl, ba)) if bl == len => best = Some((bl, ba || *allow)),
                    _ => best = Some((len, *allow)),
                }
            }
        }
        best.map(|(_, allow)| allow).unwrap_or(true)
    }
}

fn pattern_regex(pattern: &str) -> Option<Regex> {
    let anchored = pattern.ends_with('$');
    let body = pattern.trim_end_matches('$');
    let mut out = String::from("^");
    for ch in body.chars() {
        match ch {
            '*' => out.push_str(".*"),
            _ => out.push_str(&regex::escape(&ch.to_string())),
        }
    }
    if anchored {
        out.push('$');
    }
    Regex::new(&out).ok()
}

/// Parses robots.txt and merges every group that applies to `ua_tokens` or
/// `*` (the union of disallows — the conservative reading).
pub fn parse_robots(body: &str, ua_tokens: &[String]) -> RobotsRules {
    #[derive(Default)]
    struct Group {
        agents: Vec<String>,
        rules: Vec<(String, bool)>,
        delay: Option<f64>,
    }
    let mut groups: Vec<Group> = Vec::new();
    let mut last_was_agent = false;
    for raw_line in body.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        let Some((field, value)) = line.split_once(':') else { continue };
        let field = field.trim().to_ascii_lowercase();
        let value = value.trim().to_string();
        match field.as_str() {
            "user-agent" => {
                if !last_was_agent || groups.is_empty() {
                    groups.push(Group::default());
                }
                groups.last_mut().unwrap().agents.push(value.to_ascii_lowercase());
                last_was_agent = true;
            }
            "disallow" | "allow" => {
                if value.is_empty() {
                    last_was_agent = false;
                    continue;
                }
                if groups.is_empty() {
                    groups.push(Group { agents: vec!["*".into()], ..Default::default() });
                }
                groups.last_mut().unwrap().rules.push((value, field == "allow"));
                last_was_agent = false;
            }
            "crawl-delay" => {
                if let Ok(d) = value.parse::<f64>() {
                    if d.is_finite() && d >= 0.0 {
                        if groups.is_empty() {
                            groups.push(Group { agents: vec!["*".into()], ..Default::default() });
                        }
                        groups.last_mut().unwrap().delay = Some(d);
                    }
                }
                last_was_agent = false;
            }
            _ => last_was_agent = false,
        }
    }
    let mut rules = Vec::new();
    let mut crawl_delay = None;
    for g in groups {
        let applies = g.agents.is_empty() || g.agents.iter().any(|a| a == "*" || ua_tokens.iter().any(|t| a.contains(t.as_str())));
        if !applies {
            continue;
        }
        for (p, allow) in g.rules {
            if let Some(re) = pattern_regex(&p) {
                rules.push((re, allow));
            }
        }
        if let Some(d) = g.delay {
            let dur = Duration::from_secs_f64(d.min(120.0));
            crawl_delay = Some(crawl_delay.map_or(dur, |c: Duration| c.max(dur)));
        }
    }
    RobotsRules { rules, crawl_delay, unavailable: false }
}

// ---------------------------------------------------------------------------
// HTTP service
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct FetchResponse {
    pub url: url::Url,
    /// Redirect chain (sanitised URLs), excluding the final one.
    pub hops: Vec<String>,
    pub status: u16,
    pub content_type: Option<String>,
    pub charset: Option<String>,
    pub body: Vec<u8>,
    pub truncated: bool,
    pub elapsed_ms: i64,
    pub from_cache: bool,
}

impl FetchResponse {
    pub fn is_html(&self) -> bool {
        self.content_type.as_deref().is_some_and(|c| c.contains("html"))
    }

    /// Decodes the body: declared charset → BOM → UTF-8 → GB18030.
    pub fn text(&self) -> String {
        decode_text(&self.body, self.charset.as_deref())
    }

    pub fn content_type_mime(&self) -> Option<&str> {
        self.content_type.as_deref().map(|c| c.split(';').next().unwrap_or("").trim())
    }
}

pub fn decode_text(body: &[u8], charset: Option<&str>) -> String {
    if let Some(cs) = charset {
        if let Some(enc) = encoding_rs::Encoding::for_label(cs.as_bytes()) {
            return enc.decode(body).0.into_owned();
        }
    }
    let (bom, skip) = encoding_rs::Encoding::for_bom(body).map(|(e, n)| (Some(e), n)).unwrap_or((None, 0));
    if let Some(enc) = bom {
        return enc.decode(&body[skip..]).0.into_owned();
    }
    match std::str::from_utf8(body) {
        Ok(s) => s.to_string(),
        // Chinese sites frequently omit the charset; GB18030 is a superset of
        // GBK/GB2312 and round-trips ASCII.
        Err(_) => encoding_rs::GB18030.decode(body).0.into_owned(),
    }
}

/// Options for one request.
#[derive(Debug, Clone)]
pub struct RequestOptions {
    pub accept: String,
    pub max_bytes: usize,
    pub respect_robots: bool,
    pub follow_redirects: bool,
    pub use_cache: bool,
    pub extra_headers: Vec<(String, String)>,
}

impl Default for RequestOptions {
    fn default() -> Self {
        Self {
            accept: "text/html,application/xhtml+xml,application/xml;q=0.9,application/json;q=0.8,*/*;q=0.7".into(),
            max_bytes: 0,
            respect_robots: true,
            follow_redirects: true,
            use_cache: true,
            extra_headers: Vec::new(),
        }
    }
}

impl RequestOptions {
    /// Options for machine endpoints (search/API): no robots lookup, no cache.
    pub fn api() -> Self {
        Self { respect_robots: false, use_cache: false, accept: "application/json, */*;q=0.1".into(), ..Default::default() }
    }
}

struct HostGate {
    sem: Arc<Semaphore>,
    last: Mutex<Option<Instant>>,
}

struct CachedRules {
    rules: RobotsRules,
    fetched: Instant,
}

const DNS_TTL: Duration = Duration::from_secs(600);
const ROBOTS_TTL: Duration = Duration::from_secs(24 * 3600);
const ROBOTS_UNAVAILABLE_TTL: Duration = Duration::from_secs(300);
const CACHE_TTL: Duration = Duration::from_secs(600);
const CACHE_MAX_BODY: usize = 256 * 1024;
const CACHE_MAX_ENTRIES: usize = 100;
const PER_HOST_PAUSE: Duration = Duration::from_millis(750);

pub struct HttpService {
    policy: HttpPolicy,
    global: Arc<Semaphore>,
    clients: DashMap<String, (reqwest::Client, Instant)>,
    robots: DashMap<String, CachedRules>,
    gates: DashMap<String, Arc<HostGate>>,
    cache: DashMap<String, (Instant, FetchResponse)>,
    ua_tokens: Vec<String>,
    timeout: Duration,
}

impl HttpService {
    /// `timeout` is `Limits.http_timeout_seconds`; the HTTP policy itself
    /// only carries the rules, not the runtime limits.
    pub fn new(policy: HttpPolicy, max_concurrency: usize, timeout: Duration) -> Self {
        let ua_tokens: Vec<String> = policy
            .user_agent
            .split(|c: char| !c.is_alphanumeric())
            .filter(|s| s.len() >= 3 && !s.chars().all(|c| c.is_ascii_digit()) && !s.contains('.'))
            .map(|s| s.to_ascii_lowercase())
            .collect();
        Self {
            policy,
            global: Arc::new(Semaphore::new(max_concurrency.max(1))),
            clients: DashMap::new(),
            robots: DashMap::new(),
            gates: DashMap::new(),
            cache: DashMap::new(),
            ua_tokens,
            timeout,
        }
    }

    pub fn policy(&self) -> &HttpPolicy {
        &self.policy
    }

    pub fn ua_tokens(&self) -> &[String] {
        &self.ua_tokens
    }

    /// Validates with a short DNS cache (addresses stay pinned per request).
    async fn validate_cached(&self, raw: &str) -> Result<Target, ToolError> {
        validate_url(raw, &self.policy).await
    }

    fn client_for(&self, t: &Target) -> reqwest::Client {
        let key = format!("{}:{}", t.host, t.port);
        let cached: Option<reqwest::Client> =
            self.clients.get(&key).and_then(|e| (e.value().1.elapsed() < DNS_TTL).then(|| e.value().0.clone()));
        if let Some(c) = cached {
            return c;
        }
        let builder = radar_llm::http::client_builder(self.timeout).user_agent(&self.policy.user_agent);
        let builder = if t.is_ip_literal || t.addrs.is_empty() { builder } else { builder.resolve_to_addrs(&t.host, &t.addrs) };
        let client = builder.build().unwrap_or_default();
        if self.clients.len() > 256 {
            self.clients.clear();
        }
        self.clients.insert(key, (client.clone(), Instant::now()));
        client
    }

    /// Takes the per-host slot and honours robots `Crawl-delay` / a default
    /// polite pause. The permit is held until the request finishes.
    async fn enter_host(&self, t: &Target) -> OwnedSemaphorePermit {
        let gate = match self.gates.get(&t.host) {
            Some(g) => g.clone(),
            None => {
                let g = Arc::new(HostGate { sem: Arc::new(Semaphore::new(1)), last: Mutex::new(None) });
                self.gates.insert(t.host.clone(), g.clone());
                g
            }
        };
        let permit = gate.sem.clone().acquire_owned().await.expect("host semaphore is never closed");
        let wait = {
            let last = gate.last.lock().unwrap_or_else(|e| e.into_inner());
            last.map(|at| PER_HOST_PAUSE.saturating_sub(at.elapsed())).unwrap_or_default()
        };
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
        *gate.last.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
        permit
    }

    async fn robots_allows(&self, t: &Target, cancel: &CancellationToken) -> Result<bool, ToolError> {
        let key = format!("{}://{}", t.url.scheme(), t.authority());
        if let Some(c) = self.robots.get(&key) {
            let ttl = if c.rules.unavailable { ROBOTS_UNAVAILABLE_TTL } else { ROBOTS_TTL };
            if c.fetched.elapsed() < ttl {
                return Ok(c.rules.allows(t.url.path()));
            }
        }
        let robots_url = format!("{}/robots.txt", key);
        let opts = RequestOptions { respect_robots: false, use_cache: false, max_bytes: 256 * 1024, accept: "text/plain, */*;q=0.1".into(), ..Default::default() };
        // Depth is bounded at one: the robots request itself never checks
        // robots. Boxing only satisfies the type checker.
        let rules = match Box::pin(self.get(&robots_url, &opts, cancel)).await {
            Ok(r) if r.status >= 500 => RobotsRules { unavailable: true, ..Default::default() },
            Ok(r) if r.status >= 400 => RobotsRules::default(),
            Ok(r) => parse_robots(&r.text(), &self.ua_tokens),
            // A robots.txt that cannot be fetched for policy reasons is
            // treated like "not found"; the page request itself is still
            // validated.
            Err(e) if matches!(e.category.as_str(), "invalid_url" | "ssrf_rejected" | "dns_failed" | "too_many_redirects") => RobotsRules::default(),
            Err(e) => return Err(e),
        };
        self.robots.insert(key, CachedRules { rules: rules.clone(), fetched: Instant::now() });
        Ok(rules.allows(t.url.path()))
    }

    /// Performs a GET request under the full policy.
    pub async fn get(&self, raw_url: &str, opts: &RequestOptions, cancel: &CancellationToken) -> Result<FetchResponse, ToolError> {
        let mut target = self.validate_cached(raw_url).await?;
        let max_bytes = if opts.max_bytes > 0 { opts.max_bytes } else { self.policy.max_body_bytes };
        let mut hops: Vec<String> = Vec::new();
        let started = Instant::now();

        for _ in 0..=self.policy.max_redirects {
            if cancel.is_cancelled() {
                return Err(ToolError::cancelled());
            }
            let cache_key = target.url.to_string();
            if opts.use_cache {
                let hit: Option<FetchResponse> = self.cache.get(&cache_key).and_then(|e| {
                    (e.value().0.elapsed() < CACHE_TTL).then(|| e.value().1.clone())
                });
                if let Some(mut r) = hit {
                    r.hops = hops.clone();
                    r.from_cache = true;
                    r.elapsed_ms = started.elapsed().as_millis() as i64;
                    return Ok(r);
                }
            }
            if opts.respect_robots && !self.robots_allows(&target, cancel).await? {
                return Err(ToolError::new("robots_disallowed", format!("robots.txt disallows {}{}", target.host, target.url.path())));
            }
            let host_permit = self.enter_host(&target).await;
            let client = self.client_for(&target);
            let response = {
                let _global = self.global.clone().acquire_owned().await.expect("http semaphore is never closed");
                let mut request = client.get(target.url.clone()).header(reqwest::header::ACCEPT, &opts.accept).header(reqwest::header::ACCEPT_LANGUAGE, "zh-CN,zh;q=0.9,en;q=0.8");
                for (k, v) in &opts.extra_headers {
                    request = request.header(k.as_str(), v.as_str());
                }
                let send = request.send();
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(ToolError::cancelled()),
                    r = send => match r {
                        Ok(r) => r,
                        Err(e) => return Err(reqwest_error(e)),
                    },
                }
            };
            let status = response.status().as_u16();
            let location = response.headers().get(reqwest::header::LOCATION).and_then(|v| v.to_str().ok()).map(str::to_string);
            if opts.follow_redirects && (300..=399).contains(&status) && status != 304 && location.is_some() {
                let loc = location.unwrap_or_default();
                drop(response);
                drop(host_permit);
                if hops.len() >= self.policy.max_redirects as usize {
                    return Err(ToolError::new("too_many_redirects", format!("more than {} redirects", self.policy.max_redirects)));
                }
                let next_url = target.url.join(&loc).map_err(|_| ToolError::new("invalid_url", "redirect target is not a valid URL"))?;
                hops.push(cache_key);
                // Every hop is validated again: a public page may not bounce
                // us to an internal address.
                target = self.validate_cached(next_url.as_str()).await?;
                continue;
            }
            let (content_type, charset) = parse_content_type(response.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()));
            let (body, truncated) = {
                let _global = self.global.clone().acquire_owned().await.expect("http semaphore is never closed");
                read_limited(response, max_bytes, cancel).await?
            };
            drop(host_permit);
            let result = FetchResponse {
                url: target.url.clone(),
                hops,
                status,
                content_type,
                charset,
                body,
                truncated,
                elapsed_ms: started.elapsed().as_millis() as i64,
                from_cache: false,
            };
            if opts.use_cache && result.body.len() <= CACHE_MAX_BODY && (200..299).contains(&status) {
                if self.cache.len() >= CACHE_MAX_ENTRIES {
                    self.cache.clear();
                }
                self.cache.insert(cache_key, (Instant::now(), result.clone()));
            }
            return Ok(result);
        }
        Err(ToolError::new("too_many_redirects", "redirect limit reached"))
    }
}

async fn read_limited(response: reqwest::Response, max_bytes: usize, cancel: &CancellationToken) -> Result<(Vec<u8>, bool), ToolError> {
    use futures::StreamExt;
    let headers = response.headers().clone();
    if let Some(len) = headers.get(reqwest::header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<usize>().ok()) {
        if len > max_bytes * 4 {
            return Err(ToolError::new("too_large", format!("response of {len} bytes exceeds the limit")));
        }
    }
    let mut stream = response.bytes_stream();
    let mut out: Vec<u8> = Vec::with_capacity(16 * 1024);
    let mut truncated = false;
    loop {
        let chunk = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(ToolError::cancelled()),
            c = stream.next() => c,
        };
        match chunk {
            Some(Ok(bytes)) => {
                if out.len() + bytes.len() > max_bytes {
                    let room = max_bytes.saturating_sub(out.len());
                    out.extend_from_slice(&bytes[..room]);
                    truncated = true;
                    break;
                }
                out.extend_from_slice(&bytes);
            }
            Some(Err(e)) => return Err(reqwest_error(e)),
            None => break,
        }
    }
    Ok((out, truncated))
}

fn reqwest_error(e: reqwest::Error) -> ToolError {
    if e.is_timeout() {
        ToolError::new("timeout", "request timed out")
    } else {
        let msg = e.to_string().chars().take(200).collect::<String>();
        ToolError::new("network", msg)
    }
}

/// Parses `Content-Type` into (mime, charset).
pub fn parse_content_type(value: Option<&str>) -> (Option<String>, Option<String>) {
    let Some(v) = value else { return (None, None) };
    let mut parts = v.split(';');
    let mime = parts.next().map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty());
    let mut charset = None;
    for p in parts {
        let p = p.trim();
        if let Some(eq) = p.find('=') {
            let (k, v) = p.split_at(eq);
            if k.trim().eq_ignore_ascii_case("charset") {
                charset = Some(v[1..].trim().trim_matches('"').to_ascii_lowercase());
            }
        }
    }
    (mime, charset)
}

static SANITIZE_URL_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"([?&](?:token|key|secret|sign|signature|auth|password|code|api_key|apikey|access_token)=)[^&\s]+").unwrap());

/// Parameters that identify a campaign or a click, not a resource.
const TRACKING_PARAMS: &[&str] = &["fbclid", "gclid", "msclkid", "mc_cid", "mc_eid", "_ga", "_gl", "igshid", "yclid"];

/// Normalised form of a URL for fingerprints and de-duplication: scheme and
/// host in lower case, no fragment, no tracking parameters, remaining query
/// parameters sorted, no trailing slash on the path.
pub fn canonical_url(u: &url::Url) -> String {
    let mut out = u.clone();
    out.set_fragment(None);
    let is_tracking = |k: &str| k.starts_with("utm_") || TRACKING_PARAMS.contains(&k);
    let original: Vec<(String, String)> = out.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
    let mut pairs: Vec<(String, String)> = original.iter().filter(|(k, _)| !is_tracking(k)).cloned().collect();
    if pairs.is_empty() {
        out.set_query(None);
    } else {
        let sorted = pairs.is_sorted_by(|a, b| a <= b);
        pairs.sort();
        // Only re-encode when something actually changed, so ordinary URLs
        // keep their exact spelling.
        if pairs.len() != original.len() || !sorted {
            let mut q = out.query_pairs_mut();
            q.clear().extend_pairs(pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        }
    }
    let mut path = out.path().to_string();
    while path.len() > 1 && path.ends_with('/') {
        path.pop();
    }
    let _ = out.set_path(&path);
    out.to_string()
}

/// Display form of a URL without credentials or secret-looking parameters.
pub fn display_url(url: &url::Url) -> String {
    let mut u = url.clone();
    let _ = u.set_username("");
    let _ = u.set_password(None);
    u.set_fragment(None);
    let s = u.to_string();
    SANITIZE_URL_RE.replace_all(&s, "$1[REDACTED]").into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_addresses() {
        for ip in ["127.0.0.1", "10.0.0.1", "192.168.1.1", "172.16.0.1", "169.254.169.254", "100.100.100.200", "0.0.0.0", "224.0.0.1", "255.255.255.255", "192.0.2.1", "198.18.0.7"] {
            assert!(!is_public_ip(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["8.8.8.8", "1.1.1.1", "104.18.1.1", "2606:4700::6810:101"] {
            assert!(is_public_ip(ip.parse().unwrap()), "{ip}");
        }
        assert!(!is_public_ip("::1".parse().unwrap()));
        assert!(!is_public_ip("::ffff:127.0.0.1".parse().unwrap()));
        assert!(is_public_ip("::ffff:8.8.8.8".parse().unwrap()));
        assert!(!is_public_ip("fd00:ec2::254".parse().unwrap()));
        assert!(!is_public_ip("fe80::1".parse().unwrap()));
        assert!(!is_public_ip("64:ff9b::7f00:1".parse().unwrap()));
    }

    #[test]
    fn parses_non_canonical_ipv4() {
        assert_eq!(parse_ipv4_loose("127.1"), Some(Ipv4Addr::new(127, 0, 0, 1)));
        assert_eq!(parse_ipv4_loose("2130706433"), Some(Ipv4Addr::LOCALHOST));
        assert_eq!(parse_ipv4_loose("0x7f.0.0.1"), Some(Ipv4Addr::LOCALHOST));
        assert_eq!(parse_ipv4_loose("0177.0.0.1"), Some(Ipv4Addr::LOCALHOST));
        assert_eq!(parse_ipv4_loose("10.1"), Some(Ipv4Addr::new(10, 0, 0, 1)));
        assert_eq!(parse_ipv4_loose("example"), None);
        assert_eq!(parse_ipv4_loose("web1"), None);
        assert_eq!(parse_ipv4_loose("1e3"), None);
        assert_eq!(parse_ipv4_loose("1.2.3.4.5"), None);
    }

    #[test]
    fn robots_longest_match_wins() {
        let r = parse_robots("User-agent: *\nDisallow: /private\nDisallow: /*?q=\nAllow: /private/public\nCrawl-delay: 2\n", &[]);
        assert!(!r.allows("/private/x"));
        assert!(r.allows("/private/public/a"));
        assert!(!r.allows("/search?q=a"));
        assert!(r.allows("/search"));
        assert_eq!(r.crawl_delay, Some(Duration::from_secs(2)));
        let specific = parse_robots("User-agent: GoogleBot\nDisallow: /g\n\nUser-agent: *\nDisallow: /\n", &[]);
        assert!(!specific.allows("/anything"));
        let ours = parse_robots("User-agent: other\nDisallow: /o\n\nUser-agent: AIEggRadar\nDisallow: /mine\n", &["aieggradar".to_string()]);
        assert!(!ours.allows("/mine"));
        assert!(ours.allows("/o"));
    }

    #[test]
    fn content_type_and_url_display() {
        let (m, c) = parse_content_type(Some("text/html; charset=GBK"));
        assert_eq!(m.as_deref(), Some("text/html"));
        assert_eq!(c.as_deref(), Some("gbk"));
        let u = url::Url::parse("https://user:pw@example.com/p?token=abc&x=1#f").unwrap();
        let d = display_url(&u);
        assert!(d.contains("token=%5BREDACTED%5D") || d.contains("token=[REDACTED]"), "{d}");
        assert!(!d.contains("pw@"));
    }

    #[tokio::test]
    async fn rejects_internal_targets_without_network() {
        let policy = HttpPolicy { allow_private_network: false, allow_fake_ip_range: false, user_agent: "AIEggRadar/0.1 test".into(), max_body_bytes: 1024, max_redirects: 3, respect_robots: true, robots_cache_hours: 24 };
        let cases = [
            ("http://127.0.0.1/", "ssrf_rejected"),
            ("http://localhost/", "ssrf_rejected"),
            ("http://2130706433/", "ssrf_rejected"),
            ("http://0x7f.0.0.1/", "ssrf_rejected"),
            ("http://169.254.169.254/latest/meta-data", "ssrf_rejected"),
            ("http://[::1]/", "ssrf_rejected"),
            ("http://[::ffff:127.0.0.1]/", "ssrf_rejected"),
            ("http://192.0.2.1/", "ssrf_rejected"),
            ("http://198.18.0.7/", "ssrf_rejected"),
            ("http://a.local/", "ssrf_rejected"),
            ("http://user:pw@example.com/", "invalid_url"),
            ("file:///etc/passwd", "invalid_url"),
            ("ftp://x.example/", "invalid_url"),
            ("not a url", "invalid_url"),
        ];
        for (u, category) in cases {
            let err = validate_url(u, &policy).await.err().unwrap_or_else(|| panic!("{u} should be rejected"));
            assert_eq!(err.category, category, "{u}");
        }
    }

    /// Machines behind a TUN proxy in fake-IP mode resolve every name into
    /// 198.18.0.0/15. The operator can tolerate exactly that range; nothing
    /// else about the policy changes.
    #[tokio::test]
    async fn fake_ip_range_is_opt_in_and_changes_nothing_else() {
        let mut policy = HttpPolicy { allow_private_network: false, allow_fake_ip_range: true, user_agent: "AIEggRadar/0.1 test".into(), max_body_bytes: 1024, max_redirects: 3, respect_robots: true, robots_cache_hours: 24 };
        let target = validate_url("http://198.18.0.7:8080/", &policy).await.unwrap();
        assert_eq!(target.addrs[0].to_string(), "198.18.0.7:8080");
        for (u, _) in [("http://127.0.0.1/", "ssrf_rejected"), ("http://10.0.0.1/", "ssrf_rejected"), ("http://169.254.169.254/", "ssrf_rejected"), ("http://192.0.2.1/", "ssrf_rejected"), ("http://[::1]/", "ssrf_rejected")] {
            assert_eq!(validate_url(u, &policy).await.err().unwrap_or_else(|| panic!("{u} should be rejected")).category, "ssrf_rejected", "{u} stays blocked");
        }
        policy.allow_fake_ip_range = false;
        assert_eq!(validate_url("http://198.18.0.7/", &policy).await.err().unwrap().category, "ssrf_rejected");
    }

    #[test]
    fn decodes_charsets() {
        assert_eq!(decode_text("中文".as_bytes(), None), "中文");
        let gbk: Vec<u8> = encoding_rs::GBK.encode("简体中文").0.into_owned();
        assert_eq!(decode_text(&gbk, Some("gbk")), "简体中文");
        assert_eq!(decode_text(&gbk, None), "简体中文");
    }
}
