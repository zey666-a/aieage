//! Controlled collection tools for AI Egg Radar.
//!
//! * [`net`] — SSRF-guarded HTTP client (URL policy, address pinning,
//!   robots.txt, limits).
//! * [`extract`] — HTML / feed / JSON extraction and content fingerprints.
//! * [`error`] — the shared tool error type.
//! * [`health`] — circuit breakers shared between all agents.
//! * [`search`], [`github`], [`media`] — adapters.
//! * [`browser`] — headless Chromium behind an egress proxy with the same
//!   address policy as the HTTP client.
//! * [`vision`] — image understanding through the metered model gateway.
//! * [`tools`] — the tool registry and the tools an agent may call.

pub mod browser;
pub mod error;
pub mod extract;
pub mod github;
pub mod health;
pub mod media;
pub mod net;
pub mod search;
pub mod tools;
pub mod vision;

#[cfg(test)]
pub mod testutil;

pub use tools::{ToolRegistry, ToolServices};
