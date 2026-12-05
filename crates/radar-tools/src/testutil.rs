//! Test-only helpers: a small real HTTP server on loopback that records the
//! requests it received and answers with canned responses.

use std::sync::Arc;

use parking_lot::Mutex;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

type Responder = Arc<dyn Fn(&str) -> (u16, String) + Send + Sync>;

#[derive(Clone)]
pub struct MockServer {
    url: String,
    requests: Arc<Mutex<Vec<String>>>,
}

impl MockServer {
    /// One fixed response for every request.
    pub async fn start(response: (u16, String)) -> Self {
        Self::start_with(move |_| response.clone()).await
    }

    /// `responder` receives the whole request (lower-cased: request line,
    /// headers, body) and returns the response.
    pub async fn start_with<F>(responder: F) -> Self
    where
        F: Fn(&str) -> (u16, String) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind loopback");
        let url = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let responder: Responder = Arc::new(responder);
        let log = requests.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else { break };
                let responder = responder.clone();
                let log = log.clone();
                tokio::spawn(async move {
                    if let Some(raw) = read_request(&mut stream).await {
                        // Requests are compared lower-cased: header names and
                        // methods arrive in whatever case the client used.
                        let raw = raw.to_ascii_lowercase();
                        log.lock().push(raw.clone());
                        let (status, body) = responder(&raw);
                        // The content type follows the body's shape, so HTML
                        // pages and feeds are extracted the way real ones are.
                        let trimmed = body.trim_start();
                        let content_type = if trimmed.starts_with("<?xml") || trimmed.starts_with("<rss") || trimmed.starts_with("<feed") {
                            "application/xml; charset=utf-8"
                        } else if trimmed.starts_with('<') {
                            "text/html; charset=utf-8"
                        } else {
                            "application/json"
                        };
                        let head = format!("HTTP/1.1 {status} X\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                        let _ = stream.write_all(head.as_bytes()).await;
                        let _ = stream.write_all(body.as_bytes()).await;
                        let _ = stream.shutdown().await;
                    }
                });
            }
        });
        Self { url, requests }
    }

    /// `http://127.0.0.1:<port>` without a trailing slash.
    pub fn url(&self) -> String {
        self.url.clone()
    }

    /// Whole requests received so far, lower-cased, in arrival order.
    pub fn requests(&self) -> Vec<String> {
        self.requests.lock().clone()
    }
}

async fn read_request(stream: &mut tokio::net::TcpStream) -> Option<String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    // Headers
    let head_end = loop {
        if let Some(i) = find_double_crlf(&buf) {
            break i;
        }
        let n = tokio::time::timeout(std::time::Duration::from_secs(5), stream.read(&mut chunk)).await.ok()?.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > 256 * 1024 {
            return None;
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let len = head.lines().find_map(|l| l.split_once(':').filter(|(k, _)| k.trim().eq_ignore_ascii_case("content-length")).and_then(|(_, v)| v.trim().parse::<usize>().ok())).unwrap_or(0);
    // Body (the first read may already contain part of it)
    while buf.len() < head_end + 4 + len {
        let n = tokio::time::timeout(std::time::Duration::from_secs(5), stream.read(&mut chunk)).await.ok()?.ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn find_double_crlf(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}
