//! Controlled collection tools for AI Egg Radar.
//!
//! * [`net`] — SSRF-guarded HTTP client (URL policy, address pinning,
//!   robots.txt, limits).
//! * [`extract`] — HTML / feed / JSON extraction and content fingerprints.
//! * [`error`] — the shared tool error type.
//! * [`health`] — circuit breakers shared between all agents.
//! * [`search`], [`github`], [`media`] — adapters.
//! * [`browser`], [`vision`] — Chromium rendering and image understanding.
//! * [`tools`] — the tool registry and the tools an agent may call.

pub mod error;
pub mod extract;
pub mod net;
