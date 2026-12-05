//! Shared error type. Messages must never contain secrets; callers pass
//! already-sanitised text (see [`crate::redact`]).

use thiserror::Error;

#[derive(Debug, Error)]
pub enum RadarError {
    /// Deployment configuration is missing or invalid. The payload names keys
    /// and reasons only — never values.
    #[error("configuration error: {0}")]
    Config(String),
    #[error("validation error: {0}")]
    Validation(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("unauthorized")]
    Unauthorized,
    #[error("forbidden: {0}")]
    Forbidden(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("too many requests")]
    RateLimited,
    /// A capability is not usable in the current deployment (e.g. the model
    /// API key is not configured). Public reading stays available.
    #[error("unavailable: {0}")]
    Unavailable(String),
    #[error("internal error")]
    Internal(#[source] anyhow::Error),
}

pub type RadarResult<T> = Result<T, RadarError>;

/// Convenient conversion for wiring errors that are not user-facing.
pub fn internal<E: Into<anyhow::Error>>(e: E) -> RadarError {
    RadarError::Internal(e.into())
}

/// Error code used by the JSON API: `{ "error": { "code", "message" } }`.
impl RadarError {
    pub fn code(&self) -> &'static str {
        match self {
            RadarError::Config(_) => "config_error",
            RadarError::Validation(_) => "validation_failed",
            RadarError::NotFound(_) => "not_found",
            RadarError::Unauthorized => "unauthorized",
            RadarError::Forbidden(_) => "forbidden",
            RadarError::Conflict(_) => "conflict",
            RadarError::RateLimited => "rate_limited",
            RadarError::Unavailable(_) => "unavailable",
            RadarError::Internal(_) => "internal",
        }
    }

    /// HTTP status for the API layer.
    pub fn http_status(&self) -> u16 {
        match self {
            RadarError::Config(_) | RadarError::Internal(_) => 500,
            RadarError::Validation(_) => 400,
            RadarError::NotFound(_) => 404,
            RadarError::Unauthorized => 401,
            RadarError::Forbidden(_) => 403,
            RadarError::Conflict(_) => 409,
            RadarError::RateLimited => 429,
            RadarError::Unavailable(_) => 503,
        }
    }
}
