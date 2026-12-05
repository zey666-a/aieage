//! The tool registry: the operations an agent may choose from, the contract
//! each one enforces, and the ledger every call is written to.
//!
//! The program owns everything around the tool: arguments are validated
//! against the tool's schema before anything runs, the call is recorded in
//! `tool_calls` before it starts (so a crash leaves a visible `started`
//! row) and finished afterwards, the write is refused when the task's lease
//! generation is stale, and the result handed back to the model is bounded
//! and marked as untrusted data. What a tool *does* is deterministic code;
//! which tool to call is the model's decision.

pub mod web;

use std::sync::Arc;

use async_trait::async_trait;
use radar_db::models::ToolCallRow;
use radar_db::repo::runs::{self, Lease};
use radar_db::Db;
use radar_llm::ToolSpec;
use serde::Serialize;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::browser::BrowserPool;
use crate::error::{ToolError, categories};
use crate::github::GitHubService;
use crate::health::Breakers;
use crate::media::MediaService;
use crate::net::HttpService;
use crate::search::SearchService;
use crate::vision::VisionService;

/// Identifies the execution a tool call belongs to.
pub struct ToolContext<'a> {
    pub run_id: &'a str,
    pub task_id: &'a str,
    pub generation: i64,
    pub source_id: Option<&'a str>,
    /// Step number inside this execution (orders the ledger rows).
    pub seq: i64,
    pub cancel: &'a CancellationToken,
}

/// Which shared resource a call consumed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Resource {
    None,
    Http,
    Browser,
    Search,
    Llm,
}

#[derive(Debug, Clone, Default)]
pub struct ToolOutput {
    /// What the model is shown; bounded plain text.
    pub text: String,
    /// Facts for the program (evidence ids, links, new-content flag …).
    pub meta: Value,
    /// Whether the call produced an observable change (supervisor input).
    pub progress: bool,
    pub progress_note: Option<String>,
    pub content_hash: Option<String>,
}

#[async_trait]
pub trait Tool: Send + Sync {
    fn name(&self) -> &'static str;
    fn spec(&self) -> ToolSpec;
    /// `(tool, normalised target, semantic arguments)`: the same call always
    /// yields the same fingerprint, whatever the formatting of the arguments.
    fn fingerprint(&self, args: &Value) -> String;
    fn resource(&self) -> Resource {
        Resource::Http
    }
    /// `args` has been validated against `spec()` already.
    async fn call(&self, ctx: &ToolContext<'_>, svc: &ToolServices, args: Value) -> Result<ToolOutput, ToolError>;
}

/// Everything the tools need, built once per process.
pub struct ToolServices {
    pub db: Db,
    pub http: Arc<HttpService>,
    pub breakers: Arc<Breakers>,
    pub search: SearchService,
    pub github: GitHubService,
    pub media: MediaService,
    pub browser: Arc<BrowserPool>,
    pub vision: Option<VisionService>,
    pub redactor: radar_core::redact::Redactor,
}

impl ToolServices {
    pub fn new(cfg: &radar_core::config::Config, db: Db) -> Self {
        let breakers = Arc::new(Breakers::new(db.clone()));
        let http = Arc::new(HttpService::new(cfg.http.clone(), cfg.limits.max_http_concurrency.max(1) as usize, std::time::Duration::from_secs(cfg.limits.http_timeout_seconds.max(1))));
        let search = SearchService::from_config(cfg, db.clone(), breakers.clone());
        let github = GitHubService::new(cfg, breakers.clone());
        let media = MediaService::from_config(cfg, db.clone(), breakers.clone());
        let browser = BrowserPool::start(crate::browser::BrowserSettings::from_config(cfg), breakers.clone());
        let vision = VisionService::from_config(cfg, db.clone(), http.clone());
        Self { db, http, breakers, search, github, media, browser, vision, redactor: cfg.redactor.clone() }
    }

    /// Closes the browser process (application shutdown).
    pub async fn shutdown(&self) {
        self.browser.shutdown().await;
    }
}

pub struct ToolRegistry {
    tools: Vec<Arc<dyn Tool>>,
}

impl Default for ToolRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ToolRegistry {
    pub fn new() -> Self {
        Self { tools: web::all() }
    }

    pub fn names(&self) -> Vec<&'static str> {
        self.tools.iter().map(|t| t.name()).collect()
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools.iter().find(|t| t.name() == name).cloned()
    }

    /// Specifications of `names`, in registry order — the list handed to the
    /// model for one kind of task.
    pub fn specs(&self, names: &[&str]) -> Vec<ToolSpec> {
        self.tools.iter().filter(|t| names.contains(&t.name())).map(|t| t.spec()).collect()
    }

    pub fn fingerprint(&self, name: &str, args: &Value) -> String {
        self.get(name).map(|t| t.fingerprint(args)).unwrap_or_else(|| format!("{name}|?"))
    }
}

const EXECUTING: &[&str] = &[runs::task_status::RUNNING, runs::task_status::RECOVERING, runs::task_status::REVIEWING];

/// Validates `args` against the tool's schema and returns its fingerprint.
pub fn prepare(registry: &ToolRegistry, name: &str, args: &Value) -> Result<(Arc<dyn Tool>, String), ToolError> {
    let tool = registry.get(name).ok_or_else(|| ToolError::new(categories::INVALID_ARGUMENTS, format!("{name} is not one of the available tools")))?;
    if !args.is_object() {
        return Err(ToolError::new(categories::INVALID_ARGUMENTS, format!("arguments of {name} must be a JSON object")));
    }
    if let Err(problem) = validate_schema(&tool.spec().function.parameters, args, "arguments") {
        return Err(ToolError::new(categories::INVALID_ARGUMENTS, format!("{name}: {problem}")));
    }
    let fingerprint = tool.fingerprint(args);
    Ok((tool, fingerprint))
}

/// Runs one tool call for the current lease holder and writes its ledger
/// row. The row is written *before* the tool runs; the lease is checked
/// first, so a worker whose task was re-claimed elsewhere cannot act.
pub async fn execute(registry: &ToolRegistry, name: &str, args: Value, ctx: &ToolContext<'_>, svc: &ToolServices, lease: &Lease) -> Result<ToolOutput, ToolError> {
    if ctx.cancel.is_cancelled() {
        return Err(ToolError::cancelled());
    }
    if !runs::lease_valid(&svc.db, lease, EXECUTING).await.unwrap_or(false) {
        return Err(ToolError::new(categories::LEASE_LOST, "this task is no longer executed by this worker; nothing was done"));
    }
    let args_text = svc.redactor.redact(&truncate(&args.to_string(), 4000)).into_owned();
    let target = args.get("url").and_then(Value::as_str).or_else(|| args.get("repo").and_then(Value::as_str)).or_else(|| args.get("query").and_then(Value::as_str)).map(|s| s.chars().take(300).collect::<String>());
    let (tool, fingerprint) = match prepare(registry, name, &args) {
        Ok(prepared) => prepared,
        Err(e) => {
            // A rejected call is part of the record too: a model that keeps
            // sending invalid arguments must be visible to the supervisor.
            let id = radar_core::ids::new_id("call");
            let invalid = format!("{name}|invalid_arguments");
            runs::tool_call_record(
                &svc.db,
                &runs::NewToolCall { id: &id, run_id: ctx.run_id, task_id: ctx.task_id, generation: ctx.generation, seq: ctx.seq, tool: name, args: &args_text, target: target.as_deref(), fingerprint: &invalid },
                &runs::ToolCallOutcome {
                    status: "error",
                    error_category: Some(&e.category),
                    error_message: Some(&truncate(&e.message, 300)),
                    result_summary: None,
                    bytes: None,
                    duration_ms: Some(0),
                    progress: false,
                    progress_note: None,
                    content_hash: None,
                    resource_class: "none",
                },
            )
            .await
            .map_err(internal)?;
            return Err(e);
        }
    };
    let id = radar_core::ids::new_id("call");
    runs::tool_call_start(
        &svc.db,
        &runs::NewToolCall { id: &id, run_id: ctx.run_id, task_id: ctx.task_id, generation: ctx.generation, seq: ctx.seq, tool: tool.name(), args: &args_text, target: target.as_deref(), fingerprint: &fingerprint },
    )
    .await
    .map_err(internal)?;

    let started = std::time::Instant::now();
    let result = tool.call(ctx, svc, args).await;
    let duration_ms = started.elapsed().as_millis() as i64;
    let resource_class = serde_json::to_value(tool.resource()).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_else(|| "none".into());
    let outcome = match &result {
        Ok(out) => runs::ToolCallOutcome {
            status: "ok",
            error_category: None,
            error_message: None,
            result_summary: Some(&truncate(&out.text, 240)),
            bytes: Some(out.text.len() as i64),
            duration_ms: Some(duration_ms),
            progress: out.progress,
            progress_note: out.progress_note.as_deref(),
            content_hash: out.content_hash.as_deref(),
            resource_class: &resource_class,
        },
        Err(e) => {
            let message = svc.redactor.redact(&e.message).into_owned();
            runs::ToolCallOutcome {
                status: "error",
                error_category: Some(&e.category),
                error_message: Some(&truncate(&message, 300)),
                result_summary: None,
                bytes: None,
                duration_ms: Some(duration_ms),
                progress: false,
                progress_note: None,
                content_hash: None,
                resource_class: "none",
            }
        }
    };
    runs::tool_call_finish(&svc.db, &id, &outcome).await.map_err(internal)?;
    result
}

/// The ledger of one execution, newest step last.
pub async fn ledger(db: &Db, task_id: &str, generation: Option<i64>) -> Result<Vec<ToolCallRow>, ToolError> {
    runs::tool_calls_task(db, task_id, generation).await.map_err(internal)
}

fn internal(e: anyhow::Error) -> ToolError {
    ToolError::new("internal", format!("could not record the tool call: {e}"))
}

pub fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

// ---------------------------------------------------------------------------
// Minimal JSON-Schema validation (the subset the tool schemas use)
// ---------------------------------------------------------------------------

/// Validates `value` against `schema`. Supported: `type`, `enum`, `required`,
/// `properties`, `additionalProperties: false`, `items`, `minItems`,
/// `maxLength`, `minLength`, `minimum`, `maximum`, nested objects.
pub fn validate_schema(schema: &Value, value: &Value, path: &str) -> Result<(), String> {
    if let Some(types) = schema.get("type").and_then(Value::as_str) {
        let ok = match types {
            "object" => value.is_object(),
            "array" => value.is_array(),
            "string" => value.is_string(),
            "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
            "number" => value.is_number(),
            "boolean" => value.is_boolean(),
            "null" => value.is_null(),
            _ => true,
        };
        if !ok {
            return Err(format!("{path} must be of type {types}"));
        }
    }
    if let Some(allowed) = schema.get("enum").and_then(Value::as_array) {
        if !allowed.contains(value) {
            return Err(format!("{path} must be one of {}", allowed.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(", ")));
        }
    }
    if let (Some(max), Some(s)) = (schema.get("maxLength").and_then(Value::as_u64), value.as_str()) {
        if s.chars().count() > max as usize {
            return Err(format!("{path} is longer than {max} characters"));
        }
    }
    if let (Some(min), Some(s)) = (schema.get("minLength").and_then(Value::as_u64), value.as_str()) {
        if s.chars().count() < min as usize {
            return Err(format!("{path} is shorter than {min} characters"));
        }
    }
    if value.is_number() {
        let n = value.as_f64().unwrap_or(0.0);
        if let Some(min) = schema.get("minimum").and_then(Value::as_f64) {
            if n < min {
                return Err(format!("{path} must be at least {min}"));
            }
        }
        if let Some(max) = schema.get("maximum").and_then(Value::as_f64) {
            if n > max {
                return Err(format!("{path} must be at most {max}"));
            }
        }
    }
    if let (Some(min), Some(a)) = (schema.get("minItems").and_then(Value::as_u64), value.as_array()) {
        if (a.len() as u64) < min {
            return Err(format!("{path} must contain at least {min} items"));
        }
    }
    if let (Some(max), Some(a)) = (schema.get("maxItems").and_then(Value::as_u64), value.as_array()) {
        if (a.len() as u64) > max {
            return Err(format!("{path} must contain at most {max} items"));
        }
    }
    if let Some(list) = schema.get("allOf").and_then(Value::as_array) {
        for sub in list {
            validate_schema(sub, value, path)?;
        }
    }
    if let (Some(items), Some(a)) = (schema.get("items"), value.as_array()) {
        for (i, item) in a.iter().enumerate() {
            validate_schema(items, item, &format!("{path}[{i}]"))?;
        }
    }
    if let (Some(object), Some(map)) = (schema.get("properties").and_then(Value::as_object), value.as_object()) {
        if let Some(required) = schema.get("required").and_then(Value::as_array) {
            for key in required.iter().filter_map(Value::as_str) {
                if !map.contains_key(key) {
                    return Err(format!("{path} is missing the required field `{key}`"));
                }
            }
        }
        for (key, item) in map {
            match object.get(key) {
                Some(prop) => validate_schema(prop, item, &format!("{path}.{key}"))?,
                None if schema.get("additionalProperties").and_then(Value::as_bool) == Some(false) => {
                    return Err(format!("{path} has an unknown field `{key}`"));
                }
                None => {}
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema() -> Value {
        serde_json::json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["query"],
            "properties": {
                "query": { "type": "string", "minLength": 2, "maxLength": 300 },
                "limit": { "type": "integer", "minimum": 1, "maximum": 20 },
                "kind": { "type": "string", "enum": ["a", "b"] },
                "tags": { "type": "array", "items": { "type": "string" }, "maxItems": 2 }
            }
        })
    }

    #[test]
    fn schema_validation_catches_what_the_model_gets_wrong() {
        assert!(validate_schema(&schema(), &serde_json::json!({"query": "ab"}), "arguments").is_ok());
        assert!(validate_schema(&schema(), &serde_json::json!({"query": "ab", "limit": 20, "kind": "b", "tags": ["x"]}), "arguments").is_ok());
        let problem = |v: Value| validate_schema(&schema(), &v, "arguments").unwrap_err();
        assert!(problem(serde_json::json!({"limit": 3})).contains("required field `query`"));
        assert!(problem(serde_json::json!({"query": "a"})).contains("shorter than 2"));
        assert!(problem(serde_json::json!({"query": "ab", "limit": 21})).contains("at most 20"));
        assert!(problem(serde_json::json!({"query": "ab", "limit": 1.5})).contains("type integer"));
        assert!(problem(serde_json::json!({"query": "ab", "kind": "c"})).contains("must be one of"));
        assert!(problem(serde_json::json!({"query": "ab", "extra": 1})).contains("unknown field `extra`"));
        assert!(problem(serde_json::json!({"query": "ab", "tags": ["a", "b", "c"]})).contains("at most 2 items"));
        assert!(problem(serde_json::json!("not an object")).contains("type object"));
    }

    #[tokio::test]
    async fn registry_exposes_the_collection_tools_with_schemas() {
        let registry = ToolRegistry::new();
        let names = registry.names();
        for expected in ["fetch_url", "read_feed", "web_search", "github_query", "render_page", "analyze_image"] {
            assert!(names.contains(&expected), "{expected} missing from {names:?}");
        }
        let specs = registry.specs(&["fetch_url", "web_search", "nope"]);
        assert_eq!(specs.len(), 2);
        assert!(specs[0].function.parameters.get("properties").is_some());
        // At least one of url / link_ref is required; the schema language cannot express that, the tool checks it.
        assert!(prepare(&registry, "fetch_url", &serde_json::json!({})).is_ok());
        assert!(prepare(&registry, "fetch_url", &serde_json::json!({"nope": 1})).is_err());
        assert!(prepare(&registry, "fetch_url", &serde_json::json!({"link_ref": {"evidence_id": "ev-1"}})).is_err(), "link_ref needs both fields");
        assert!(prepare(&registry, "fetch_url", &serde_json::json!({"url": 12})).is_err());
        assert!(prepare(&registry, "fetch_url", &serde_json::json!({"url": "https://example.com/a?utm_source=x#frag"})).is_ok());
        assert_eq!(registry.fingerprint("fetch_url", &serde_json::json!({"url": "https://EXAMPLE.com/a?b=2&a=1&utm_source=x#f"})), registry.fingerprint("fetch_url", &serde_json::json!({"url": "https://example.com/a?a=1&b=2"})), "formatting and tracking parameters do not change the identity of a call");
        assert!(prepare(&registry, "nope", &serde_json::json!({})).is_err());
    }
}
