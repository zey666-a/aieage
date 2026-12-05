//! Provider-neutral chat and tool-calling types.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    #[default]
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FunctionCall {
    pub name: String,
    /// Raw JSON text exactly as returned by the provider.
    pub arguments: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub function: FunctionCall,
}

/// A chat message. `content` accepts provider extensions such as image parts.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

impl Message {
    pub fn system(text: impl Into<String>) -> Self {
        Self { role: Role::System, content: Some(Value::String(text.into())), ..Default::default() }
    }

    pub fn user(text: impl Into<String>) -> Self {
        Self { role: Role::User, content: Some(Value::String(text.into())), ..Default::default() }
    }

    pub fn user_parts(parts: Value) -> Self {
        Self { role: Role::User, content: Some(parts), ..Default::default() }
    }

    /// The assistant turn that requested tool calls; it must be echoed back
    /// verbatim before the tool results.
    pub fn assistant(content: Option<String>, tool_calls: Vec<ToolCall>) -> Self {
        Self { role: Role::Assistant, content: content.map(Value::String), tool_calls: if tool_calls.is_empty() { None } else { Some(tool_calls) }, ..Default::default() }
    }

    pub fn tool_result(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self { role: Role::Tool, content: Some(Value::String(content.into())), tool_call_id: Some(tool_call_id.into()), ..Default::default() }
    }

    /// Plain text content if the message carries text.
    pub fn text(&self) -> Option<&str> {
        self.content.as_ref().and_then(Value::as_str)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct FunctionSpec {
    pub name: String,
    pub description: String,
    /// JSON Schema of the arguments object.
    pub parameters: Value,
}

#[derive(Debug, Clone, Serialize)]
pub struct ToolSpec {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub function: FunctionSpec,
}

impl ToolSpec {
    pub fn function(name: impl Into<String>, description: impl Into<String>, parameters: Value) -> Self {
        Self { kind: "function", function: FunctionSpec { name: name.into(), description: description.into(), parameters } }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolChoice {
    Auto,
    None,
    Required,
    Function(String),
}

#[derive(Debug, Clone)]
pub struct ChatRequest {
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSpec>,
    pub tool_choice: ToolChoice,
    pub max_tokens: u32,
    /// Ask the provider for a JSON object (`response_format`).
    pub json_mode: bool,
    pub temperature: Option<f32>,
}

impl Default for ChatRequest {
    fn default() -> Self {
        Self { messages: Vec::new(), tools: Vec::new(), tool_choice: ToolChoice::Auto, max_tokens: 4096, json_mode: false, temperature: None }
    }
}

/// Token usage as reported by the provider. `cached` and `reasoning` tokens
/// are **subsets** of prompt/completion tokens and must never be added again.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub prompt_tokens: Option<i64>,
    pub completion_tokens: Option<i64>,
    pub total_tokens: Option<i64>,
    pub reasoning_tokens: Option<i64>,
    pub cached_tokens: Option<i64>,
}

impl Usage {
    pub fn known(&self) -> bool {
        self.prompt_tokens.is_some() && self.completion_tokens.is_some()
    }

    /// Billable total used for budgets: prompt + completion. Falls back to the
    /// provider's `total_tokens` when the split is missing.
    pub fn billable(&self) -> Option<i64> {
        match (self.prompt_tokens, self.completion_tokens) {
            (Some(p), Some(c)) => Some(p + c),
            _ => self.total_tokens,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ChatResponse {
    pub message: Message,
    pub finish_reason: Option<String>,
    pub usage: Usage,
    pub request_id: Option<String>,
    pub model: Option<String>,
}

impl ChatResponse {
    /// The output hit `max_tokens` and is therefore incomplete.
    pub fn truncated(&self) -> bool {
        self.finish_reason.as_deref() == Some("length")
    }

    pub fn tool_calls(&self) -> &[ToolCall] {
        self.message.tool_calls.as_deref().unwrap_or(&[])
    }
}

#[derive(Debug, thiserror::Error)]
pub enum LlmError {
    #[error("model request timed out")]
    Timeout,
    #[error("model request was cancelled")]
    Cancelled,
    #[error("network error while calling the model: {0}")]
    Network(String),
    #[error("model provider returned HTTP {status}: {body}")]
    Http { status: u16, body: String },
    #[error("model provider rate limited the request")]
    RateLimited { retry_after: Option<u64> },
    #[error("budget refused the model call: {0}")]
    Budget(String),
    #[error("invalid model response: {0}")]
    Parse(String),
    #[error("internal error while recording the model call: {0}")]
    Internal(String),
}

impl LlmError {
    /// Failures that a single immediate retry may overcome.
    pub fn is_transient(&self) -> bool {
        match self {
            LlmError::Timeout | LlmError::Network(_) | LlmError::RateLimited { .. } => true,
            LlmError::Http { status, .. } => (500..=599).contains(status),
            _ => false,
        }
    }

    pub fn category(&self) -> &'static str {
        match self {
            LlmError::Timeout => "timeout",
            LlmError::Cancelled => "cancelled",
            LlmError::Network(_) => "network",
            LlmError::Http { status: 401 | 403, .. } => "auth",
            LlmError::Http { status: 429, .. } | LlmError::RateLimited { .. } => "rate_limited",
            LlmError::Http { status: 400 | 404 | 422, .. } => "bad_request",
            LlmError::Http { .. } => "provider_error",
            LlmError::Budget(_) => "budget_denied",
            LlmError::Parse(_) => "parse_error",
            LlmError::Internal(_) => "internal",
        }
    }

    /// Short, sanitised text for the model's own context.
    pub fn short(&self) -> String {
        match self {
            LlmError::Http { status, body } => format!("HTTP {status}: {}", body.chars().take(200).collect::<String>()),
            LlmError::Network(m) => format!("network: {}", m.chars().take(120).collect::<String>()),
            other => other.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_never_double_counts_subsets() {
        let u = Usage { prompt_tokens: Some(990), completion_tokens: Some(1039), total_tokens: Some(2029), reasoning_tokens: Some(248), cached_tokens: Some(100) };
        assert_eq!(u.billable(), Some(2029));
        assert!(u.known());
        let unknown = Usage::default();
        assert!(!unknown.known());
        assert_eq!(unknown.billable(), None);
    }

    #[test]
    fn messages_serialise_to_openai_shape() {
        let m = Message::tool_result("call_1", "{\"ok\":true}");
        let v = serde_json::to_value(&m).unwrap();
        assert_eq!(v["role"], "tool");
        assert_eq!(v["tool_call_id"], "call_1");
        assert!(v.get("tool_calls").is_none());
        let a = Message::assistant(None, vec![ToolCall { id: "c".into(), kind: "function".into(), function: FunctionCall { name: "f".into(), arguments: "{}".into() } }]);
        let v = serde_json::to_value(&a).unwrap();
        assert_eq!(v["tool_calls"][0]["function"]["name"], "f");
        assert!(v.get("content").is_none());
    }

    #[test]
    fn error_classes() {
        assert!(LlmError::Http { status: 503, body: "x".into() }.is_transient());
        assert!(!LlmError::Http { status: 400, body: "x".into() }.is_transient());
        assert_eq!(LlmError::Budget("daily".into()).category(), "budget_denied");
    }
}
