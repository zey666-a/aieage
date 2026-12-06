//! Multi-agent runtime (design doc 02).
//!
//! * [`budget`] — run budgets in model-call slots, split into pools.
//! * [`bus`] — wake-up notifications between workers, dispatcher and web UI.
//! * [`supervisor`] — the non-AI loop detector and its three intervention levels.
//! * [`context`] — everything one process shares: config, database, model
//!   gateway, tool services, live task registry.
//! * [`agent`] — the tool-calling loop of one task execution.
//! * [`collab`] — blackboard tools (clues, delegation, verification requests).
//! * [`submit`] / [`offers`] / [`grading`] — structured results, offer identity
//!   and merging, evidence-based grades.
//! * [`runner`] / [`run`] — task execution with lease and heartbeat; the
//!   dispatcher that drives a run through its phases.
//! * [`report`] / [`progress`] — the persisted briefing and live views.
//! * [`validate`] / [`learning`] — source validation; strategy memory and
//!   bounded self-correction of source configuration.

pub mod agent;
pub mod budget;
pub mod bus;
pub mod collab;
pub mod context;
pub mod gateway;
pub mod grading;
pub mod identity;
pub mod learning;
pub mod offers;
pub mod progress;
pub mod prompts;
pub mod report;
pub mod run;
pub mod runner;
pub mod specs;
pub mod submit;
pub mod supervisor;
pub mod validate;

#[cfg(test)]
pub mod testutil;

pub use context::Runtime;
pub use gateway::{Gateway, SharedGateway};
