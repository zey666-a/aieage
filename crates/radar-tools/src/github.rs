//! GitHub REST API adapter: repository metadata, releases, issues, commits
//! and repository search through the official API (token optional).
//!
//! Calls go to the fixed API host, honour the rate-limit headers and share
//! the `github` breaker, so one exhausted quota is not rediscovered by every
//! agent in turn.

use std::sync::Arc;
use std::time::Duration;

use once_cell::sync::Lazy;
use radar_core::config::Config;
use regex::Regex;
use serde::Serialize;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::error::{ToolError, categories};
use crate::health::{Breakers, names};

pub const DEFAULT_BASE: &str = "https://api.github.com";

static NAME_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9_.-]{0,99}$").unwrap());

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct GitHubRepo {
    pub full_name: String,
    pub description: Option<String>,
    pub html_url: String,
    pub homepage: Option<String>,
    pub stars: i64,
    pub pushed_at: Option<String>,
    pub license: Option<String>,
    pub archived: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct GitHubRelease {
    pub tag_name: String,
    pub name: String,
    pub html_url: String,
    pub published_at: Option<String>,
    pub prerelease: bool,
    pub body: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct GitHubIssue {
    pub number: i64,
    pub title: String,
    pub html_url: String,
    pub state: String,
    pub created_at: Option<String>,
    pub user: Option<String>,
    pub body: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct GitHubCommit {
    pub sha: String,
    pub html_url: String,
    pub date: Option<String>,
    pub author: Option<String>,
    pub message: String,
}

/// `owner/name` → `(owner, name)`; anything that could change the API path
/// (slashes, `..`, query marks) is rejected.
pub fn validate_repo(s: &str) -> Result<(String, String), ToolError> {
    let s = s.trim();
    let (owner, name) = s.split_once('/').ok_or_else(|| ToolError::new("invalid_arguments", "repo must be written as `owner/name`"))?;
    let name = name.trim_end_matches('/');
    if !NAME_RE.is_match(owner) || !NAME_RE.is_match(name) {
        return Err(ToolError::new("invalid_arguments", "repo must be written as `owner/name` using only letters, digits, `-`, `_` and `.`"));
    }
    Ok((owner.to_string(), name.to_string()))
}

pub struct GitHubService {
    client: reqwest::Client,
    token: Option<String>,
    base: String,
    breakers: Arc<Breakers>,
}

fn str_field(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(|x| x.as_str()).filter(|s| !s.is_empty()).map(str::to_string)
}

fn clip(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

impl GitHubService {
    pub fn new(cfg: &Config, breakers: Arc<Breakers>) -> Self {
        let client = radar_llm::http::client_builder(Duration::from_secs(cfg.limits.http_timeout_seconds.clamp(5, 60))).build().unwrap_or_default();
        Self { client, token: cfg.github_token.as_ref().filter(|t| !t.is_empty()).map(|t| t.expose().to_string()), base: DEFAULT_BASE.to_string(), breakers }
    }

    /// Test hook: another API base (a mock server) and an explicit token.
    pub fn with_base(base: &str, token: Option<String>, client: reqwest::Client, breakers: Arc<Breakers>) -> Self {
        Self { client, token, base: base.trim_end_matches('/').to_string(), breakers }
    }

    pub fn has_token(&self) -> bool {
        self.token.is_some()
    }

    fn request(&self, path: &str, query: &[(&str, &str)], accept: &str) -> reqwest::RequestBuilder {
        let mut url = url::Url::parse(&format!("{}{path}", self.base)).expect("static base URL");
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query.iter().copied());
        }
        let mut req = self.client.get(url).header(reqwest::header::USER_AGENT, "aiegg-radar").header(reqwest::header::ACCEPT, accept);
        if let Some(token) = &self.token {
            req = req.header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"));
        }
        req
    }

    /// One API call with rate-limit handling. Returns the raw body and the
    /// requests left in the current quota window.
    async fn call_raw(&self, path: &str, query: &[(&str, &str)], accept: &str, cancel: &CancellationToken) -> Result<(Vec<u8>, Option<i64>), ToolError> {
        self.breakers.check(names::GITHUB).await?;
        let fut = async {
            let resp = self.request(path, query, accept).send().await.map_err(|e| if e.is_timeout() { ToolError::new(categories::TIMEOUT, "GitHub did not answer in time") } else { ToolError::new(categories::NETWORK, "cannot reach the GitHub API") })?;
            let status = resp.status().as_u16();
            let remaining = resp.headers().get("x-ratelimit-remaining").and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<i64>().ok());
            let reset = resp.headers().get("x-ratelimit-reset").and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<i64>().ok());
            let retry_after = resp.headers().get("retry-after").and_then(|v| v.to_str().ok()).map(str::to_string);
            let mut body = Vec::new();
            let mut resp = resp;
            while let Some(chunk) = resp.chunk().await.map_err(|_| ToolError::new(categories::NETWORK, "connection to the GitHub API broke"))? {
                if body.len() + chunk.len() > 4 * 1024 * 1024 {
                    break;
                }
                body.extend_from_slice(&chunk);
            }
            Ok::<_, ToolError>((status, remaining, reset, retry_after, body))
        };
        let (status, remaining, reset, retry_after, body) = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(ToolError::cancelled()),
            r = fut => r?,
        };
        let outcome = if (200..299).contains(&status) {
            Ok(body)
        } else {
            let text = String::from_utf8_lossy(&body).into_owned();
            let mut err = ToolError::from_status(status);
            if let Ok(v) = serde_json::from_str::<Value>(&text) {
                if let Some(m) = str_field(&v, "message") {
                    err.message = format!("{} ({})", err.message, clip(&m, 120));
                }
            }
            err.message = format!("GitHub API {path}: {}", err.message);
            if status == 404 {
                err = err.with_hints(["the repository may not exist, may have been renamed, or may be private"]);
            } else if status == 401 {
                err = err.with_hints(["the configured GITHUB_TOKEN was rejected; unset it to use the anonymous quota"]);
            }
            if status == 403 || status == 429 {
                let wait = retry_after.as_deref().and_then(|s| s.trim().parse::<i64>().ok()).or_else(|| reset.map(|r| r - chrono::Utc::now().timestamp())).unwrap_or(60).max(1);
                err = ToolError::new(categories::RATE_LIMITED, format!("GitHub API quota exhausted; about {wait} seconds until it resets")).with_retry(wait.min(3600) as u64);
            }
            Err(err)
        };
        // An exhausted quota is an outage for every agent, not just this call.
        let exhausted = remaining == Some(0) && (status == 403 || status == 429);
        self.breakers.record(names::GITHUB, outcome.is_ok() && !exhausted, outcome.as_ref().err().map(|e| e.category.as_str())).await;
        outcome.map(|b| (b, remaining))
    }

    /// One JSON API call.
    async fn call(&self, path: &str, query: &[(&str, &str)], cancel: &CancellationToken) -> Result<(Value, Option<i64>), ToolError> {
        let (body, remaining) = self.call_raw(path, query, "application/vnd.github+json", cancel).await?;
        let value = serde_json::from_slice::<Value>(&body).map_err(|_| ToolError::new(categories::PARSE_ERROR, "GitHub returned data that is not JSON"))?;
        Ok((value, remaining))
    }

    async fn array(&self, path: &str, query: &[(&str, &str)], cancel: &CancellationToken) -> Result<Vec<Value>, ToolError> {
        let (v, _) = self.call(path, query, cancel).await?;
        Ok(match v {
            Value::Array(a) => a,
            Value::Object(ref m) => m.get("items").and_then(|x| x.as_array()).cloned().unwrap_or_default(),
            _ => Vec::new(),
        })
    }

    pub async fn search_repos(&self, query: &str, limit: usize, cancel: &CancellationToken) -> Result<Vec<GitHubRepo>, ToolError> {
        let query = query.trim();
        if query.is_empty() {
            return Err(ToolError::new("invalid_arguments", "the repository search query is empty"));
        }
        let items = self.array("/search/repositories", &[("q", query), ("sort", "updated"), ("order", "desc"), ("per_page", &limit.clamp(1, 30).to_string())], cancel).await?;
        Ok(items.iter().filter_map(repo_from_json).collect())
    }

    pub async fn repo(&self, repo: &str, cancel: &CancellationToken) -> Result<GitHubRepo, ToolError> {
        let (owner, name) = validate_repo(repo)?;
        let (v, _) = self.call(&format!("/repos/{owner}/{name}"), &[], cancel).await?;
        repo_from_json(&v).ok_or_else(|| ToolError::new(categories::PARSE_ERROR, "GitHub returned no repository data"))
    }

    pub async fn releases(&self, repo: &str, limit: usize, cancel: &CancellationToken) -> Result<Vec<GitHubRelease>, ToolError> {
        let (owner, name) = validate_repo(repo)?;
        let items = self.array(&format!("/repos/{owner}/{name}/releases"), &[("per_page", &limit.clamp(1, 30).to_string())], cancel).await?;        Ok(items
            .iter()
            .map(|r| GitHubRelease {
                tag_name: str_field(r, "tag_name").unwrap_or_default(),
                name: str_field(r, "name").unwrap_or_default(),
                html_url: str_field(r, "html_url").unwrap_or_default(),
                published_at: str_field(r, "published_at"),
                prerelease: r.get("prerelease").and_then(|p| p.as_bool()).unwrap_or(false),
                body: clip(str_field(r, "body").as_deref().unwrap_or(""), 4000),
            })
            .collect())
    }

    pub async fn issues(&self, repo: &str, state: &str, limit: usize, cancel: &CancellationToken) -> Result<Vec<GitHubIssue>, ToolError> {
        let (owner, name) = validate_repo(repo)?;
        let state = if state == "all" { "all" } else { "open" };
        let items = self.array(&format!("/repos/{owner}/{name}/issues"), &[("state", state), ("sort", "updated"), ("direction", "desc"), ("per_page", &limit.clamp(1, 30).to_string())], cancel).await?;
        Ok(items
            .iter()
            // The issues endpoint also lists pull requests.
            .filter(|i| i.get("pull_request").is_none())
            .map(|i| GitHubIssue {
                number: i.get("number").and_then(|n| n.as_i64()).unwrap_or(0),
                title: str_field(i, "title").unwrap_or_default(),
                html_url: str_field(i, "html_url").unwrap_or_default(),
                state: str_field(i, "state").unwrap_or_default(),
                created_at: str_field(i, "created_at"),
                user: i.get("user").and_then(|u| str_field(u, "login")),
                body: clip(str_field(i, "body").as_deref().unwrap_or(""), 1500),
            })
            .collect())
    }

    pub async fn commits(&self, repo: &str, limit: usize, cancel: &CancellationToken) -> Result<Vec<GitHubCommit>, ToolError> {
        let (owner, name) = validate_repo(repo)?;
        let items = self.array(&format!("/repos/{owner}/{name}/commits"), &[("per_page", &limit.clamp(1, 30).to_string())], cancel).await?;
        Ok(items
            .iter()
            .map(|c| {
                GitHubCommit {
                    sha: str_field(c, "sha").map(|s| s.chars().take(12).collect()).unwrap_or_default(),
                    html_url: str_field(c, "html_url").unwrap_or_default(),
                    date: c.get("commit").and_then(|c| c.get("committer")).and_then(|c| str_field(c, "date")),
                    author: c.get("author").and_then(|a| str_field(a, "login")).or_else(|| c.get("commit").and_then(|c| c.get("author")).and_then(|a| str_field(a, "name"))),
                    message: clip(c.get("commit").and_then(|c| str_field(c, "message")).as_deref().unwrap_or(""), 500),
                }
            })
            .collect())
    }

    /// The README as plain text/markdown.
    pub async fn readme(&self, repo: &str, cancel: &CancellationToken) -> Result<String, ToolError> {
        let (owner, name) = validate_repo(repo)?;
        let (body, _) = self.call_raw(&format!("/repos/{owner}/{name}/readme"), &[], "application/vnd.github.raw+json", cancel).await?;
        let text = String::from_utf8_lossy(&body).into_owned();
        // Asked for raw: the body is the file itself. A provider that ignored
        // the media type answers JSON with the content base64-encoded.
        if text.trim_start().starts_with('{') {
            use base64::Engine;
            if let Ok(v) = serde_json::from_str::<Value>(&text) {
                let decoded = v.get("content").and_then(|c| c.as_str()).and_then(|c| base64::engine::general_purpose::STANDARD.decode(c.replace(['\n', '\r'].as_slice(), "")).ok()).and_then(|b| String::from_utf8(b).ok()).unwrap_or_default();
                return Ok(clip(&decoded, 20_000));
            }
        }
        Ok(clip(&text, 20_000))
    }
}

fn repo_from_json(v: &Value) -> Option<GitHubRepo> {
    Some(GitHubRepo {
        full_name: str_field(v, "full_name")?,
        description: str_field(v, "description"),
        html_url: str_field(v, "html_url").unwrap_or_default(),
        homepage: str_field(v, "homepage"),
        stars: v.get("stargazers_count").and_then(|n| n.as_i64()).unwrap_or(0),
        pushed_at: str_field(v, "pushed_at"),
        license: v.get("license").and_then(|l| str_field(l, "spdx_id")),
        archived: v.get("archived").and_then(|a| a.as_bool()).unwrap_or(false),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::MockServer;

    async fn service(base: String, token: Option<&str>) -> GitHubService {
        radar_llm::http::install_crypto_provider();
        let db = radar_db::Db::open_memory().await.unwrap();
        GitHubService::with_base(&base, token.map(str::to_string), reqwest::Client::new(), Arc::new(Breakers::new(db)))
    }

    #[test]
    fn repo_names_cannot_change_the_api_path() {
        assert_eq!(validate_repo(" qoderpointer/qoder-cli ").unwrap(), ("qoderpointer".to_string(), "qoder-cli".to_string()));
        assert_eq!(validate_repo("a/b/").unwrap().1, "b");
        for bad in ["nodivider", "a/b/c", "../etc/passwd", "a/../b", "a/b?x=1", "", "a/"] {
            assert!(validate_repo(bad).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn reads_releases_issues_and_readme_with_the_token_header() {
        let cancel = CancellationToken::new();
        let server = MockServer::start_with(|req| {
            let first = req.split_whitespace().nth(1).and_then(|t| t.split('?').next()).unwrap_or("").to_string();
            match first.as_str() {
                "/repos/acme/widget/releases" => (200, r###"[{"tag_name":"v2.1.0","name":"Widget 2.1","html_url":"https://github.com/acme/widget/releases/tag/v2.1.0","published_at":"2026-12-03T01:00:00Z","prerelease":false,"body":"## What's new\n- free tier"}]"###.to_string()),
                "/repos/acme/widget/issues" => {
                    assert!(req.contains("state=open") && req.contains("per_page=5"), "{req}");
                    (200, r#"[{"number":7,"title":"Free tier credits","html_url":"https://github.com/acme/widget/issues/7","state":"open","created_at":"2026-12-02T00:00:00Z","user":{"login":"someone"},"body":"body text"},{"number":8,"title":"PR","html_url":"x","pull_request":{"url":"y"}}]"#.to_string())
                }
                "/repos/acme/widget/readme" => {
                    assert!(req.contains("accept: application/vnd.github.raw+json"), "{req}");
                    (200, "# Widget\n\nFree tier: 100 credits".to_string())
                }
                "/repos/acme/jsonlib/readme" => (200, r#"{"content":"IyBKU09OTGliCg==","encoding":"base64"}"#.to_string()),
                _ => (404, "{}".to_string()),
            }
        })
        .await;
        let gh = service(server.url(), Some("ghp_test_token")).await;
        let releases = gh.releases("acme/widget", 5, &cancel).await.unwrap();
        assert_eq!(releases[0].tag_name, "v2.1.0");
        assert_eq!(releases[0].published_at.as_deref(), Some("2026-12-03T01:00:00Z"));
        let issues = gh.issues("acme/widget", "open", 5, &cancel).await.unwrap();
        assert_eq!(issues.len(), 1, "pull requests are filtered out");
        assert_eq!(issues[0].user.as_deref(), Some("someone"));
        assert_eq!(gh.readme("acme/widget", &cancel).await.unwrap(), "# Widget\n\nFree tier: 100 credits");
        assert_eq!(gh.readme("acme/jsonlib", &cancel).await.unwrap().trim_end(), "# JSONLib", "JSON fallback with base64 content");
        assert!(server.requests().iter().all(|r| r.contains("authorization: bearer ghp_test_token")));
        assert_eq!(server.requests()[0].split_whitespace().nth(1).and_then(|t| t.split('?').next()), Some("/repos/acme/widget/releases"), "{}", server.requests()[0]);
        assert!(gh.has_token());
    }

    #[tokio::test]
    async fn rate_limit_becomes_a_shared_cooldown_and_404_is_explained() {
        let cancel = CancellationToken::new();
        let server = MockServer::start_with(|req| {
            if req.contains("/search/repositories") {
                (200, r#"{"items":[{"full_name":"acme/widget","html_url":"https://github.com/acme/widget","stargazers_count":12,"license":{"spdx_id":"MIT"}}]}"#.to_string())
            } else if req.contains("/acme/gone") {
                (404, r#"{"message":"Not Found"}"#.to_string())
            } else {
                (403, r#"{"message":"API rate limit exceeded"}"#.to_string())
            }
        })
        .await;
        let gh = service(server.url(), None).await;
        let found = gh.search_repos("qoder in:name", 5, &cancel).await.unwrap();
        assert_eq!((found.len(), found[0].stars, found[0].license.as_deref()), (1, 12, Some("MIT")));
        assert!(!gh.has_token());
        assert!(server.requests()[0].contains("q=qoder+in%3aname"), "{}", server.requests()[0]);

        let err = gh.repo("acme/gone", &cancel).await.err().unwrap();
        assert_eq!(err.category, categories::HTTP_4XX);
        assert!(err.hints.iter().any(|h| h.contains("renamed")) && err.message.contains("Not Found"), "{err}");
        assert!(gh.search_repos("still fine", 5, &cancel).await.is_ok(), "a 404 is not an outage");

        for _ in 0..3 {
            let err = gh.repo("acme/widget", &cancel).await.err().unwrap();
            assert_eq!(err.category, categories::RATE_LIMITED);
            assert!(err.retry_after_seconds.is_some());
        }
        let err = gh.search_repos("again", 5, &cancel).await.err().unwrap();
        assert_eq!(err.category, categories::PROVIDER_COOLING, "the quota outage is shared by every agent");
    }
}
