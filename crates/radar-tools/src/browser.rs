//! Headless Chromium rendering behind an **egress proxy** that enforces the
//! same address policy as the HTTP client.
//!
//! The browser is launched with `--proxy-server` pointing at a loopback proxy
//! owned by this process, and with Chrome's implicit "bypass the proxy for
//! loopback" rule removed. Every connection the page triggers — documents,
//! scripts, `fetch`, websockets — therefore passes the proxy, which resolves
//! the target once, checks that every address is public (never loopback,
//! private, link-local or cloud metadata) and connects to the address it
//! checked. DNS rebinding between check and connect is impossible, and a
//! rendered page can neither probe the private network nor reach this
//! application's own admin API.
//!
//! Rendering is bounded by a semaphore, a per-page timeout and cancellation;
//! the browser shuts itself down after `BROWSER_IDLE_SECONDS` without work.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chromiumoxide::browser::BrowserConfig;
use chromiumoxide::error::CdpError;
use chromiumoxide::{Browser, Page};
use futures::StreamExt;
use parking_lot::Mutex;
use radar_core::config::Config;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

use crate::error::{ToolError, categories};
use crate::health::{Breakers, names};
use crate::net;

#[derive(Debug, Clone)]
pub struct RenderedPage {
    /// URL after redirects, as reported by the browser.
    pub url: String,
    pub title: Option<String>,
    /// Serialised DOM after scripts ran.
    pub html: String,
    pub elapsed_ms: i64,
}

#[derive(Debug, Clone)]
pub struct BrowserSettings {
    pub executable: Option<PathBuf>,
    pub headless: bool,
    pub no_sandbox: bool,
    pub idle: Duration,
    pub timeout: Duration,
    pub concurrency: usize,
    /// Test/development only (`HTTP_ALLOW_PRIVATE_NETWORK`).
    pub allow_private: bool,
    /// `HTTP_ALLOW_FAKE_IP_RANGE`: tolerate 198.18.0.0/15 answers.
    pub allow_fake_ip: bool,
    pub user_agent: String,
}

impl BrowserSettings {
    pub fn from_config(cfg: &Config) -> Self {
        Self {
            executable: cfg.limits.browser_executable_path.clone(),
            headless: cfg.limits.browser_headless,
            no_sandbox: cfg.limits.browser_no_sandbox,
            idle: Duration::from_secs(cfg.limits.browser_idle_seconds.clamp(10, 3600)),
            timeout: Duration::from_secs(cfg.limits.browser_timeout_seconds.clamp(5, 180)),
            concurrency: cfg.limits.max_browser_concurrency.max(1) as usize,
            allow_private: cfg.http.allow_private_network,
            allow_fake_ip: cfg.http.allow_fake_ip_range,
            user_agent: cfg.http.user_agent.clone(),
        }
    }
}

// ---------------------------------------------------------------------------
// Egress proxy
// ---------------------------------------------------------------------------

const MAX_HEAD: usize = 64 * 1024;
const PROXY_STREAM_LIMIT: Duration = Duration::from_secs(600);

/// Loopback HTTP proxy that only forwards to validated public addresses.
pub struct EgressProxy {
    addr: SocketAddr,
    shutdown: CancellationToken,
}

impl EgressProxy {
    pub async fn start(allow_private: bool, allow_fake_ip: bool) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let addr = listener.local_addr()?;
        let shutdown = CancellationToken::new();
        let token = shutdown.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = token.cancelled() => break,
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else { break };
                        tokio::spawn(serve_proxy_client(stream, allow_private, allow_fake_ip));
                    }
                }
            }
        });
        Ok(Self { addr, shutdown })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn shutdown(&self) {
        self.shutdown.cancel();
    }
}

impl Drop for EgressProxy {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

/// `host:port` of the request's target: the authority of a `CONNECT`, the
/// absolute URL of a proxied request, or the `Host` header.
fn target_of(head: &str) -> Option<(String, u16)> {
    let first = head.lines().next()?;
    let mut parts = first.split_whitespace();
    let method = parts.next()?;
    let target = parts.next()?;
    if method.eq_ignore_ascii_case("CONNECT") {
        return split_authority(target);
    }
    if let Ok(url) = url::Url::parse(target) {
        if matches!(url.scheme(), "http" | "https") {
            let host = url.host_str()?;
            if url.username().is_empty() && url.password().is_none() {
                return Some((host.to_ascii_lowercase(), url.port_or_known_default().unwrap_or(80)));
            }
        }
    }
    let host_line = head.lines().skip(1).find(|l| l.split_once(':').is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case("host")))?;
    split_authority(host_line.split_once(':').map(|(_, v)| v).unwrap_or("").trim())
}

fn split_authority(authority: &str) -> Option<(String, u16)> {
    let authority = authority.trim().trim_end_matches('/');
    if let Some(rest) = authority.strip_prefix('[') {
        let (host, port) = rest.split_once(']')?;
        return Some((host.to_ascii_lowercase(), port.strip_prefix(':').and_then(|p| p.parse().ok()).unwrap_or(443)));
    }
    match authority.rsplit_once(':') {
        Some((host, port)) => Some((host.to_ascii_lowercase(), port.parse().ok()?)),
        None => Some((authority.to_ascii_lowercase(), 80)),
    }
}

/// Rewrites a proxied plain-HTTP request head: origin-form target and
/// `Connection: close`, so one upstream connection carries exactly one
/// request and the splice can never send a request to the wrong server.
fn rewrite_head(head: &str) -> String {
    let mut lines = head.split("\r\n");
    let first = lines.next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let target = parts.next().unwrap_or("/");
    let version = parts.next().unwrap_or("HTTP/1.1");
    let path = url::Url::parse(target).map(|u| match u.query() { Some(q) => format!("{}?{q}", u.path()), None => u.path().to_string() }).unwrap_or_else(|_| target.to_string());
    let mut out = format!("{method} {path} {version}\r\n");
    for line in lines {
        let name = line.split_once(':').map(|(k, _)| k.trim().to_ascii_lowercase());
        if matches!(name.as_deref(), Some("connection") | Some("proxy-connection") | Some("keep-alive")) {
            continue;
        }
        if line.is_empty() {
            break;
        }
        out.push_str(line);
        out.push_str("\r\n");
    }
    out.push_str("Connection: close\r\n\r\n");
    out
}

async fn read_head(stream: &mut TcpStream) -> Option<String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            buf.truncate(i + 4);
            return Some(String::from_utf8_lossy(&buf).into_owned());
        }
        if buf.len() > MAX_HEAD {
            return None;
        }
        let n = tokio::time::timeout(Duration::from_secs(30), stream.read(&mut chunk)).await.ok()?.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

async fn connect_first(addrs: &[SocketAddr]) -> Option<TcpStream> {
    for addr in addrs {
        if let Ok(stream) = tokio::time::timeout(Duration::from_secs(20), TcpStream::connect(addr)).await.ok()? {
            let _ = stream.set_nodelay(true);
            return Some(stream);
        }
    }
    None
}

async fn serve_proxy_client(mut client: TcpStream, allow_private: bool, allow_fake_ip: bool) {
    let Some(head) = read_head(&mut client).await else {
        let _ = client.write_all(b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").await;
        return;
    };
    // The policy decision of the whole browser sandbox happens here.
    let upstream = match target_of(&head).map(|(h, p)| (h, p)).ok_or_else(|| ToolError::new(categories::SSRF_REJECTED, "request without a target")) {
        Ok((host, port)) => match net::resolve_public(&host, port, allow_private, allow_fake_ip).await {
            Ok(addrs) => connect_first(&addrs).await,
            Err(_) => None,
        },
        Err(_) => None,
    };
    let Some(mut upstream) = upstream else {
        tracing::info!(target = head.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("?").chars().take(120).collect::<String>(), "browser egress refused");
        let _ = client.write_all(b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").await;
        let _ = client.shutdown().await;
        return;
    };
    let connect = head.starts_with("CONNECT ");
    let opened = if connect {
        client.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").await.is_ok()
    } else {
        upstream.write_all(rewrite_head(&head).as_bytes()).await.is_ok()
    };
    if opened {
        let _ = tokio::time::timeout(PROXY_STREAM_LIMIT, tokio::io::copy_bidirectional(&mut client, &mut upstream)).await;
    }
    let _ = client.shutdown().await;
    let _ = upstream.shutdown().await;
}

// ---------------------------------------------------------------------------
// Browser pool
// ---------------------------------------------------------------------------

pub struct BrowserPool {
    settings: BrowserSettings,
    browser: tokio::sync::Mutex<Option<Browser>>,
    proxy: Mutex<Option<Arc<EgressProxy>>>,
    /// False once the CDP handler ends (browser crashed or was closed).
    alive: Arc<AtomicBool>,
    permits: Arc<Semaphore>,
    last_used: Mutex<Instant>,
    breakers: Arc<Breakers>,
    reaper_running: AtomicBool,
    lifetime: CancellationToken,
}

impl BrowserPool {
    pub fn start(settings: BrowserSettings, breakers: Arc<Breakers>) -> Arc<Self> {
        let permits = Arc::new(Semaphore::new(settings.concurrency.max(1)));
        let pool = Arc::new(Self {
            settings,
            browser: tokio::sync::Mutex::new(None),
            proxy: Mutex::new(None),
            alive: Arc::new(AtomicBool::new(false)),
            permits,
            last_used: Mutex::new(Instant::now()),
            breakers,
            reaper_running: AtomicBool::new(false),
            lifetime: CancellationToken::new(),
        });
        pool.spawn_reaper();
        pool
    }

    /// Whether a browser process is currently up.
    pub fn is_running(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    pub fn settings(&self) -> &BrowserSettings {
        &self.settings
    }

    fn spawn_reaper(self: &Arc<Self>) {
        if self.reaper_running.swap(true, Ordering::SeqCst) {
            return;
        }
        let pool = Arc::clone(self);
        let token = self.lifetime.clone();
        tokio::spawn(async move {
            let tick = (pool.settings.idle / 2).max(Duration::from_secs(2));
            loop {
                tokio::select! {
                    _ = token.cancelled() => break,
                    _ = tokio::time::sleep(tick) => {}
                }
                let idle = pool.last_used.lock().elapsed() >= pool.settings.idle;
                let idle_render = pool.permits.available_permits() == pool.settings.concurrency.max(1);
                if idle && idle_render && pool.browser.lock().await.is_some() {
                    tracing::info!(idle_seconds = pool.settings.idle.as_secs(), "shutting down the idle browser");
                    pool.close_browser().await;
                }
            }
        });
    }

    async fn close_browser(&self) {
        if let Some(mut browser) = self.browser.lock().await.take() {
            let _ = browser.close().await;
            let _ = browser.wait().await;
        }
        if let Some(proxy) = self.proxy.lock().take() {
            proxy.shutdown();
        }
        self.alive.store(false, Ordering::SeqCst);
    }

    async fn launch(&self) -> Result<(), ToolError> {
        let proxy = EgressProxy::start(self.settings.allow_private, self.settings.allow_fake_ip).await.map_err(|e| ToolError::new(categories::BROWSER_UNAVAILABLE, format!("cannot start the browser egress proxy: {e}")))?;
        let profile = std::env::temp_dir().join(format!("aiegg-browser-{}-{}", std::process::id(), chrono::Utc::now().timestamp_millis()));
        let mut builder = BrowserConfig::builder()
            .arg(format!("--proxy-server={}", proxy.addr()))
            // Without this, Chrome bypasses the proxy for localhost/loopback.
            .arg("--proxy-bypass-list=<-loopback>")
            .arg(format!("--user-agent={}", self.settings.user_agent))
            .arg("--disable-gpu")
            .arg("--disable-dev-shm-usage")
            .arg("--disable-background-networking")
            .arg("--disable-component-update")
            .arg("--disable-sync")
            .arg("--no-first-run")
            .arg("--disable-extensions")
            .arg("--mute-audio")
            .user_data_dir(&profile)
            .request_timeout(self.settings.timeout + Duration::from_secs(5));
        if self.settings.headless {
            builder = builder.new_headless_mode();
        }
        if self.settings.no_sandbox {
            builder = builder.no_sandbox();
        }
        if let Some(exe) = &self.settings.executable {
            builder = builder.chrome_executable(exe);
        }
        let config = builder.build().map_err(|e| ToolError::new(categories::BROWSER_UNAVAILABLE, format!("invalid browser configuration: {e}")))?;
        let (browser, mut handler) = match Browser::launch(config).await {
            Ok(pair) => pair,
            Err(e) => {
                proxy.shutdown();
                return Err(ToolError::new(categories::BROWSER_UNAVAILABLE, "cannot start Chromium (is Chrome/Chromium installed and BROWSER_EXECUTABLE_PATH set?)").with_hints([format!("launcher: {}", short_error(&e))]));
            }
        };
        let alive = Arc::clone(&self.alive);
        alive.store(true, Ordering::SeqCst);
        tokio::spawn(async move {
            while let Some(h) = handler.next().await {
                if h.is_err() {
                    break;
                }
            }
            alive.store(false, Ordering::SeqCst);
        });
        *self.browser.lock().await = Some(browser);
        *self.proxy.lock() = Some(Arc::new(proxy));
        let _ = std::fs::remove_dir_all(&profile);
        tracing::info!(proxy = %self.proxy.lock().as_ref().map(|p| p.addr().to_string()).unwrap_or_default(), "browser started");
        Ok(())
    }

    async fn ensure_started(&self) -> Result<(), ToolError> {
        if self.alive.load(Ordering::SeqCst) && self.browser.lock().await.is_some() {
            return Ok(());
        }
        self.close_browser().await;
        self.launch().await
    }

    /// Renders `url` in a fresh tab and returns the DOM after scripts ran.
    pub async fn render(&self, url: &url::Url, cancel: &CancellationToken) -> Result<RenderedPage, ToolError> {
        // The same URL policy as fetch_url, before anything is launched.
        let policy = radar_core::config::HttpPolicy { allow_private_network: self.settings.allow_private, allow_fake_ip_range: self.settings.allow_fake_ip, user_agent: self.settings.user_agent.clone(), max_body_bytes: 0, max_redirects: 0, respect_robots: false, robots_cache_hours: 0 };
        net::validate_url(url.as_str(), &policy).await?;
        let permit = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(ToolError::cancelled()),
            p = Arc::clone(&self.permits).acquire_owned() => p.map_err(|_| ToolError::new(categories::BROWSER_UNAVAILABLE, "browser pool is closed"))?,
        };
        let started = Instant::now();
        if let Err(e) = self.ensure_started().await {
            self.breakers.record(names::BROWSER, false, Some(&e.category)).await;
            *self.last_used.lock() = Instant::now();
            return Err(e);
        }
        let outcome = self.navigate(url, cancel).await;
        *self.last_used.lock() = Instant::now();
        match &outcome {
            Ok(_) => self.breakers.record(names::BROWSER, true, None).await,
            Err(e) if is_browser_level(e) => {
                // A crashed browser is replaced rather than reused.
                self.close_browser().await;
                self.breakers.record(names::BROWSER, false, Some(&e.category)).await;
            }
            Err(_) => {}
        }
        drop(permit);
        outcome.map(|mut page| {
            page.elapsed_ms = started.elapsed().as_millis() as i64;
            page
        })
    }

    async fn navigate(&self, url: &url::Url, cancel: &CancellationToken) -> Result<RenderedPage, ToolError> {
        let page: Page = {
            let guard = self.browser.lock().await;
            let browser = guard.as_ref().ok_or_else(|| ToolError::new(categories::BROWSER_UNAVAILABLE, "the browser is not running"))?;
            browser.new_page("about:blank").await.map_err(|e| browser_error(&e))?
        };
        // The rendering future borrows the page; it is dropped at the end of
        // this block so the tab can be closed afterwards in every case.
        let outcome = {
            let work = async {
                page.goto(url.as_str()).await.map_err(|e| browser_error(&e))?;
                // Give scripts a moment after the load event (single-page
                // apps fill the page asynchronously).
                tokio::time::sleep(Duration::from_millis(1500)).await;
                let html = page.content().await.map_err(|e| browser_error(&e))?;
                let title = page.get_title().await.ok().flatten().filter(|t| !t.trim().is_empty());
                let final_url = page.url().await.ok().flatten().filter(|u| !u.is_empty() && u != "about:blank").unwrap_or_else(|| url.to_string());
                Ok(RenderedPage { url: final_url, title, html, elapsed_ms: 0 })
            };
            tokio::pin!(work);
            tokio::select! {
                biased;
                _ = cancel.cancelled() => Err(ToolError::cancelled()),
                r = tokio::time::timeout(self.settings.timeout, &mut work) => r.unwrap_or_else(|_| Err(ToolError::new(categories::TIMEOUT, format!("the page did not finish rendering within {} seconds", self.settings.timeout.as_secs())))),
            }
        };
        // The tab is always closed, also after a cancellation or timeout.
        let _ = tokio::time::timeout(Duration::from_secs(5), page.close()).await;
        outcome
    }

    /// Closes the browser process (application shutdown).
    pub async fn shutdown(&self) {
        self.lifetime.cancel();
        self.close_browser().await;
    }
}

fn short_error(e: &CdpError) -> String {
    match e {
        CdpError::ChromeMessage(m) => m.chars().take(160).collect(),
        other => other.to_string().chars().take(160).collect(),
    }
}

/// Whether an error means the browser itself is unusable.
fn is_browser_level(e: &ToolError) -> bool {
    e.category == categories::BROWSER_UNAVAILABLE
}

fn browser_error(e: &CdpError) -> ToolError {
    let text = short_error(e);
    let category = match &e {
        CdpError::Timeout => categories::TIMEOUT,
        CdpError::ChromeMessage(m) => {
            let m = m.to_ascii_uppercase();
            if m.contains("ERR_NAME_NOT_RESOLVED") || m.contains("ERR_NAME_") {
                categories::DNS_FAILED
            } else if m.contains("ERR_TIMED_OUT") || m.contains("TIMEOUT") || m.contains("ERR_ADDRESS_UNREACHABLE") {
                categories::TIMEOUT
            } else if m.contains("ERR_CERT") || m.contains("ERR_SSL") {
                categories::BLOCKED_FORBIDDEN
            } else if m.contains("PROXY") || m.contains("ERR_CONNECTION") || m.contains("ERR_ABORTED") || m.contains("ERR_FAILED") || m.contains("ERR_EMPTY_RESPONSE") || m.contains("ERR_HTTP2") || m.contains("ERR_SOCKET") {
                categories::NETWORK
            } else {
                categories::PROVIDER_ERROR
            }
        }
        _ => categories::BROWSER_UNAVAILABLE,
    };
    ToolError::new(category, format!("browser: {text}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client_via(addr: SocketAddr) -> reqwest::Client {
        radar_llm::http::install_crypto_provider();
        reqwest::Client::builder().proxy(reqwest::Proxy::all(format!("http://{addr}")).unwrap()).build().unwrap()
    }

    #[test]
    fn reads_targets_and_rewrites_request_heads() {
        assert_eq!(target_of("CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\n"), Some(("example.com".into(), 443)));
        assert_eq!(target_of("CONNECT [::1]:8443 HTTP/1.1\r\n\r\n"), Some(("::1".into(), 8443)));
        assert_eq!(target_of("GET http://Example.COM/a/b?x=1 HTTP/1.1\r\nHost: other\r\n\r\n"), Some(("example.com".into(), 80)));
        assert_eq!(target_of("GET /p?q=1 HTTP/1.1\r\nHost: 127.0.0.1:7020\r\n\r\n"), Some(("127.0.0.1".into(), 7020)));
        assert_eq!(target_of("GET / HTTP/1.1\r\nHost: localhost\r\n\r\n"), Some(("localhost".into(), 80)));
        assert!(target_of("PRI * HTTP/2\r\n\r\n").is_none());
        let rewritten = rewrite_head("GET http://a.example/p?q=%20 HTTP/1.1\r\nHost: a.example\r\nProxy-Connection: keep-alive\r\nConnection: keep-alive\r\nAccept: text/html\r\n\r\nbody");
        assert_eq!(rewritten, "GET /p?q=%20 HTTP/1.1\r\nHost: a.example\r\nAccept: text/html\r\nConnection: close\r\n\r\n");
    }

    #[tokio::test]
    async fn proxy_refuses_loopback_and_private_targets() {
        radar_llm::http::install_crypto_provider();
        let origin = crate::testutil::MockServer::start((200, "secret internal".to_string())).await;
        let proxy = EgressProxy::start(false, false).await.unwrap();
        let client = client_via(proxy.addr());

        // Plain HTTP to a loopback service (this application's own API, for instance).
        let resp = client.get(origin.url()).send().await.unwrap();
        assert_eq!(resp.status().as_u16(), 403, "the proxy answers 403 itself");
        assert!(origin.requests().is_empty(), "the request never reaches the service");

        // CONNECT to loopback (what the browser uses for HTTPS).
        assert!(client.get("https://127.0.0.1:1/").send().await.is_err(), "CONNECT to a loopback port is refused");

        // Link-local / private / metadata by name.
        for url in ["http://localhost:7020/admin", "http://10.0.0.1/", "http://169.254.169.254/latest/meta-data/", "http://[::1]:7020/"] {
            assert!(client.get(url).send().await.is_err() || client.get(url).send().await.unwrap().status() == 403, "{url}");
        }
        proxy.shutdown();
    }

    #[tokio::test]
    async fn proxy_forwards_when_private_networks_are_allowed() {
        radar_llm::http::install_crypto_provider();
        let origin = crate::testutil::MockServer::start((200, "hello through proxy".to_string())).await;
        let proxy = EgressProxy::start(true, false).await.unwrap();
        let client = client_via(proxy.addr());
        let body = client.get(origin.url()).send().await.unwrap().text().await.unwrap();
        assert_eq!(body, "hello through proxy");
        let req = &origin.requests()[0];
        assert!(req.starts_with("get / ") && req.contains("connection: close") && !req.contains("proxy-connection"), "{req}");
        // A target without a host is rejected before anything is dialled.
        let raw = "GET /x HTTP/1.1\r\nNo-Host: 1\r\n\r\n";
        let mut stream = TcpStream::connect(proxy.addr()).await.unwrap();
        stream.write_all(raw.as_bytes()).await.unwrap();
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).await.unwrap();
        assert!(buf.starts_with(b"HTTP/1.1 403"), "{}", String::from_utf8_lossy(&buf));
        proxy.shutdown();
    }

    /// `AIEGG_FAKE_IP=1`: the machine resolves every name into 198.18.0.0/15
    /// (local TUN proxy in fake-IP mode), so the range must be tolerated.
    fn fake_ip_env() -> bool {
        std::env::var("AIEGG_FAKE_IP").is_ok()
    }

    /// Real HTTPS (CONNECT) to a public host through the egress proxy.
    #[tokio::test]
    #[ignore = "needs internet"]
    async fn proxy_carries_real_https_to_public_hosts() {
        let proxy = EgressProxy::start(false, fake_ip_env()).await.unwrap();
        let client = client_via(proxy.addr());
        let resp = client.get("https://example.com/").send().await.expect("HTTPS through the egress proxy");
        assert_eq!(resp.status().as_u16(), 200);
        let body = resp.text().await.unwrap();
        assert!(body.contains("Example Domain"), "{}", &body[..body.len().min(200)]);
        proxy.shutdown();
    }

    /// Real Chromium on a real public HTTPS site, and a loopback target that
    /// is refused before the browser is even asked.
    #[tokio::test]
    #[ignore = "needs Chrome and internet"]
    async fn browser_renders_a_public_https_page() {
        if std::env::var("AIEGG_BROWSER_TEST").is_err() {
            eprintln!("set AIEGG_BROWSER_TEST=1 to run this test");
            return;
        }
        let db = radar_db::Db::open_memory().await.unwrap();
        let settings = BrowserSettings { executable: None, headless: true, no_sandbox: false, idle: Duration::from_secs(60), timeout: Duration::from_secs(40), concurrency: 1, allow_private: false, allow_fake_ip: fake_ip_env(), user_agent: "AIEggRadar/0.1 test".into() };
        let pool = BrowserPool::start(settings, Arc::new(Breakers::new(db)));
        let page = pool.render(&url::Url::parse("https://example.com/").unwrap(), &CancellationToken::new()).await.expect("real Chrome must render example.com");
        assert!(page.html.contains("Example Domain"), "{}", &page.html[..page.html.len().min(400)]);
        assert_eq!(page.url, "https://example.com/");
        let err = pool.render(&url::Url::parse("http://127.0.0.1:7020/").unwrap(), &CancellationToken::new()).await.err().expect("loopback must be refused");
        assert_eq!(err.category, categories::SSRF_REJECTED);
        pool.shutdown().await;
    }

    /// Real Chromium render of a page whose content is produced by script.
    /// Needs Chrome: `AIEGG_BROWSER_TEST=1 cargo test -p radar-tools browser_ -- --ignored`
    #[tokio::test]
    #[ignore = "needs Chrome installed"]
    async fn browser_renders_scripted_pages_and_refuses_private_subresources() {
        if std::env::var("AIEGG_BROWSER_TEST").is_err() {
            eprintln!("set AIEGG_BROWSER_TEST=1 to run this test");
            return;
        }
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = stream.read(&mut buf).await;
                    let body = "<!doctype html><html><head><title>static</title></head><body><h1>Shell</h1><div id='out'></div><script>setTimeout(function(){document.getElementById('out').textContent='RENDERED-BY-SCRIPT';document.title='dynamic title';},300);</script><img src='http://127.0.0.1:9/pixel.png' onerror=\"document.body.dataset.private='blocked'\"></body></html>";
                    let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    let _ = stream.write_all(resp.as_bytes()).await;
                });
            }
        });
        let settings = BrowserSettings { executable: None, headless: true, no_sandbox: false, idle: Duration::from_secs(10), timeout: Duration::from_secs(40), concurrency: 1, allow_private: true, allow_fake_ip: false, user_agent: "AIEggRadar-test".into() };
        let db = radar_db::Db::open_memory().await.unwrap();
        let pool = BrowserPool::start(settings, Arc::new(Breakers::new(db)));
        let url = url::Url::parse(&format!("http://{addr}/page")).unwrap();
        let page = pool.render(&url, &CancellationToken::new()).await.expect("real Chrome must render the page");
        assert!(pool.is_running());
        assert!(page.html.contains("RENDERED-BY-SCRIPT"), "script output must be in the DOM");
        assert!(page.html.contains("data-private=\"blocked\"") || page.html.contains("data-private='blocked'") || page.html.contains("private=\"blocked\"") || page.html.contains("private='blocked'"), "the loopback image must have been refused by the egress proxy: {}", &page.html[page.html.find("<body").unwrap_or(0)..]);
        assert_eq!(page.title.as_deref(), Some("dynamic title"));
        assert!(page.elapsed_ms > 0);
        pool.shutdown().await;
        assert!(!pool.is_running());
    }
}
