//! LLM access for AI Egg Radar.
//!
//! * [`types`] — provider-neutral chat/tool-calling types and usage.
//! * [`openai`] — an OpenAI-compatible Chat Completions client with native
//!   tool calling (the protocol exposed by many providers).
//! * [`http`] — the shared HTTPS client configuration (rustls with the `ring`
//!   provider and Mozilla roots).
//! * [`metered`] — the only path the runtime uses to call a model: it takes a
//!   concurrency slot, writes one ledger row per attempt (including failed and
//!   unknown-usage attempts), retries transient failures once, and enforces
//!   daily token/cost limits.
//!
//! The runtime never calls a provider directly, so every real model call is
//! traceable to a task and run.

pub mod http;
pub mod metered;
pub mod openai;
pub mod types;

pub use metered::{LlmContext, MeteredLlm};
pub use openai::{LlmClient, OpenAiCompatibleClient};
pub use types::{ChatRequest, ChatResponse, LlmError, Message, Role, ToolCall, ToolSpec, Usage};
