//! Tool error type shared by all adapters and tools.
//!
//! Errors returned to a model carry a stable `category`, a short sanitised
//! message and optional hints about alternatives. The category drives the
//! runtime's recovery policy and the supervisor's repeat detection.

use serde::{Deserialize, Serialize};

pub mod categories {
    pub const INVALID_URL: &str = "invalid_url";
    pub const SSRF_REJECTED: &str = "ssrf_rejected";
    pub const DNS_FAILED: &str = "dns_failed";
    pub const NETWORK: &str = "network";
    pub const TIMEOUT: &str = "timeout";
    pub const TOO_LARGE: &str = "too_large";
    pub const TOO_MANY_REDIRECTS: &str = "too_many_redirects";
    pub const HTTP_4XX: &str = "http_4xx";
    pub const HTTP_5XX: &str = "http_5xx";
    pub const RATE_LIMITED: &str = "rate_limited";
    pub const BLOCKED_CAPTCHA: &str = "blocked_captcha";
    pub const BLOCKED_LOGIN: &str = "blocked_login";
    pub const BLOCKED_FORBIDDEN: &str = "blocked_forbidden";
    pub const ROBOTS_DISALLOWED: &str = "robots_disallowed";
    pub const PROVIDER_COOLING: &str = "provider_cooling";
    pub const BUDGET_DENIED: &str = "budget_denied";
    pub const CANCELLED: &str = "cancelled";
    pub const UNSUPPORTED_CONTENT: &str = "unsupported_content";
    pub const PARSE_ERROR: &str = "parse_error";
    pub const PROVIDER_ERROR: &str = "provider_error";
    pub const NOT_CONFIGURED: &str = "not_configured";
    pub const BROWSER_UNAVAILABLE: &str = "browser_unavailable";
    pub const EMPTY: &str = "empty";
    /// The model's arguments did not satisfy the tool's schema.
    pub const INVALID_ARGUMENTS: &str = "invalid_arguments";
    /// The calling worker no longer holds the task's lease.
    pub const LEASE_LOST: &str = "lease_lost";
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolError {
    pub category: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_seconds: Option<u64>,
    #[serde(default)]
    pub hints: Vec<String>,
}

impl ToolError {
    pub fn new(category: &str, message: impl Into<String>) -> Self {
        let message: String = message.into();
        Self { category: category.to_string(), message: message.chars().take(300).collect(), retry_after_seconds: None, hints: Vec::new() }
    }

    pub fn with_retry(mut self, seconds: u64) -> Self {
        self.retry_after_seconds = Some(seconds);
        self
    }

    pub fn with_hints<I, S>(mut self, hints: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.hints = hints.into_iter().map(Into::into).collect();
        self
    }

    pub fn cancelled() -> Self {
        Self::new(categories::CANCELLED, "the operation was cancelled")
    }

    /// Maps an HTTP status to the category used by recovery policies.
    pub fn from_status(status: u16) -> Self {
        match status {
            401 => Self::new(categories::BLOCKED_LOGIN, "HTTP 401: the page requires logging in"),
            403 => Self::new(categories::BLOCKED_FORBIDDEN, "HTTP 403: access forbidden"),
            429 => Self::new(categories::RATE_LIMITED, "HTTP 429: rate limited by the site"),
            400..=499 => Self::new(categories::HTTP_4XX, format!("HTTP {status}: the page is not available")),
            500..=599 => Self::new(categories::HTTP_5XX, format!("HTTP {status}: server error")),
            _ => Self::new(categories::PROVIDER_ERROR, format!("HTTP {status}")),
        }
    }

    /// A single retry of the identical request is only meaningful for these.
    pub fn is_transient(&self) -> bool {
        matches!(self.category.as_str(), categories::TIMEOUT | categories::NETWORK | categories::RATE_LIMITED | categories::HTTP_5XX)
    }
}

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.category, self.message)
    }
}

impl std::error::Error for ToolError {}

pub type ToolResult<T> = Result<T, ToolError>;
