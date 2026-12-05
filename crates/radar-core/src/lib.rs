//! Shared foundations for AI Egg Radar.
//!
//! * [`config`] — deployment configuration read from the `.env` file that sits
//!   next to the running executable (never from the working directory).
//! * [`dotenv`] — a small, non-interpolating parser for that file.
//! * [`redact`] — secret redaction for logs, errors and URLs.
//! * [`clock`] — UTC storage format and timezone display helpers.
//! * [`ids`] — identifiers and content hashes.
//! * [`error`] — the shared error type.

pub mod clock;
pub mod config;
pub mod dotenv;
pub mod error;
pub mod ids;
pub mod redact;

pub use error::{RadarError, RadarResult};
