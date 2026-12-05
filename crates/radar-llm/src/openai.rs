//! OpenAI-compatible Chat Completions client with native tool calling.
//!
//! The request/response shapes are the de-facto standard exposed by many
//! providers (OpenAI, SenseNova, DeepSeek, Moonshot, vLLM, …). The client
//! records the provider's request id and `usage` verbatim.

use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::http;
use crate::types::{ChatRequest, ChatResponse, LlmError, Message, Role, ToolCall, ToolChoice, Usage};

#[async_trait]
pub trait LlmClient: Send + Sync {
    fn provider(&self) -> &str;
    fn model(&self) -> &str;
    async fn chat(&self, req: &ChatRequest, cancel: CancellationToken) -> Result<ChatResponse, LlmError>;
}

pub struct OpenAiCompatibleClient {
    provider: String,
    http: reqwest::Client,
    base_url: String,
    api_key: String,
    model: String,
    default_max_tokens: u32,
    timeout: Duration,
}

impl OpenAiCompatibleClient {
    pub fn new(provider: &str, base_url: &str, api_key: &str, model: &str, timeout: Duration, default_max_tokens: u32) -> Self {
        Self {
            provider: provider.to_string(),
            http: http::client_builder(timeout).build().expect("static client configuration"),
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key: api_key.to_string(),
            model: model.to_string(),
            default_max_tokens,
            timeout,
        }
    }

    pub fn from_config(cfg: &radar_core::config::LlmConfig) -> Self {
        Self::new(&cfg.provider, &cfg.base_url, cfg.api_key.expose(), &cfg.model, Duration::from_secs(cfg.timeout_seconds), cfg.max_output_tokens)
    }

    pub fn from_vision_config(cfg: &radar_core::config::VisionConfig, timeout: Duration) -> Self {
        Self::new("vision", &cfg.base_url, cfg.api_key.expose(), &cfg.model, timeout, 2048)
    }

    fn body(&self, req: &ChatRequest) -> Value {
        let mut body = json!({
            "model": self.model,
            "messages": req.messages,
            "max_tokens": if req.max_tokens > 0 { req.max_tokens } else { self.default_max_tokens },
        });
        if !req.tools.is_empty() {
            body["tools"] = json!(req.tools);
            body["tool_choice"] = match &req.tool_choice {
                ToolChoice::Auto => json!("auto"),
                ToolChoice::None => json!("none"),
                ToolChoice::Required => json!("required"),
                ToolChoice::Function(name) => json!({ "type": "function", "function": { "name": name } }),
            };
        }
        if req.json_mode {
            body["response_format"] = json!({ "type": "json_object" });
        }
        if let Some(t) = req.temperature {
            body["temperature"] = json!(t);
        }
        body
    }

    /// Asks the model to describe an image (data URL or http(s) URL).
    pub async fn describe_image(&self, image_url: &str, prompt: &str, max_tokens: u32, cancel: CancellationToken) -> Result<ChatResponse, LlmError> {
        let req = ChatRequest {
            messages: vec![Message::user_parts(json!([
                { "type": "text", "text": prompt },
                { "type": "image_url", "image_url": { "url": image_url } }
            ]))],
            max_tokens,
            ..Default::default()
        };
        self.chat(&req, cancel).await
    }
}

#[derive(Deserialize)]
struct RawResponse {
    id: Option<String>,
    model: Option<String>,
    choices: Option<Vec<RawChoice>>,
    usage: Option<RawUsage>,
}

#[derive(Deserialize)]
struct RawChoice {
    message: Option<RawMessage>,
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct RawMessage {
    role: Option<String>,
    content: Option<Value>,
    tool_calls: Option<Vec<RawToolCall>>,
}

#[derive(Deserialize)]
struct RawToolCall {
    id: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    function: Option<RawFunction>,
}

#[derive(Deserialize)]
struct RawFunction {
    name: Option<String>,
    arguments: Option<Value>,
}

#[derive(Deserialize)]
struct RawUsage {
    prompt_tokens: Option<i64>,
    completion_tokens: Option<i64>,
    total_tokens: Option<i64>,
    completion_tokens_details: Option<Value>,
    prompt_tokens_details: Option<Value>,
}

fn opt_i64(v: Option<&Value>, key: &str) -> Option<i64> {
    v.and_then(|d| d.get(key)).and_then(Value::as_i64)
}

fn text_of(content: Option<Value>) -> Option<Value> {
    match content {
        Some(Value::String(s)) => Some(Value::String(s)),
        Some(Value::Array(parts)) => {
            let text: Vec<String> = parts
                .iter()
                .filter_map(|p| p.get("text").and_then(Value::as_str).map(str::to_string))
                .collect();
            if text.is_empty() { None } else { Some(Value::String(text.join("\n"))) }
        }
        other => other,
    }
}

pub(crate) fn parse_response(body: &[u8], request_id: Option<String>) -> Result<ChatResponse, LlmError> {
    let raw: RawResponse = serde_json::from_slice(body).map_err(|e| LlmError::Parse(format!("cannot decode response: {e}")))?;
    let choice = raw.choices.into_iter().flatten().next().ok_or_else(|| LlmError::Parse("response contains no choices".into()))?;
    let msg = choice.message.ok_or_else(|| LlmError::Parse("choice has no message".into()))?;
    let tool_calls: Vec<ToolCall> = msg
        .tool_calls
        .unwrap_or_default()
        .into_iter()
        .filter(|t| t.kind.as_deref().unwrap_or("function") == "function")
        .map(|t| {
            let f = t.function.unwrap_or(RawFunction { name: None, arguments: None });
            ToolCall {
                id: t.id.unwrap_or_else(|| format!("call_{}", radar_core::ids::short_id(&radar_core::ids::new_id("call")))),
                kind: "function".into(),
                function: crate::types::FunctionCall {
                    name: f.name.unwrap_or_default(),
                    arguments: match f.arguments {
                        Some(Value::String(s)) => s,
                        Some(v) => v.to_string(),
                        None => "{}".to_string(),
                    },
                },
            }
        })
        .collect();
    let usage = raw
        .usage
        .map(|u| Usage {
            prompt_tokens: u.prompt_tokens,
            completion_tokens: u.completion_tokens,
            total_tokens: u.total_tokens,
            reasoning_tokens: opt_i64(u.completion_tokens_details.as_ref(), "reasoning_tokens"),
            cached_tokens: opt_i64(u.prompt_tokens_details.as_ref(), "cached_tokens"),
        })
        .unwrap_or_default();
    let role = match msg.role.as_deref() {
        Some("assistant") => Role::Assistant,
        Some("tool") => Role::Tool,
        Some("system") => Role::System,
        _ => Role::Assistant,
    };
    Ok(ChatResponse {
        message: Message { role, content: text_of(msg.content), tool_calls: if tool_calls.is_empty() { None } else { Some(tool_calls) }, tool_call_id: None },
        finish_reason: choice.finish_reason,
        usage,
        request_id: request_id.or(raw.id),
        model: raw.model,
    })
}

#[async_trait]
impl LlmClient for OpenAiCompatibleClient {
    fn provider(&self) -> &str {
        &self.provider
    }

    fn model(&self) -> &str {
        &self.model
    }

    async fn chat(&self, req: &ChatRequest, cancel: CancellationToken) -> Result<ChatResponse, LlmError> {
        if req.messages.is_empty() {
            return Err(LlmError::Parse("request has no messages".into()));
        }
        let url = format!("{}/chat/completions", self.base_url);
        let body = self.body(req);
        let send = async {
            self.http
                .post(&url)
                .bearer_auth(&self.api_key)
                .header(reqwest::header::ACCEPT, "application/json")
                .json(&body)
                .send()
                .await
        };
        let response = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(LlmError::Cancelled),
            result = tokio::time::timeout(self.timeout, send) => match result {
                Err(_) => return Err(LlmError::Timeout),
                Ok(Ok(r)) => r,
                Ok(Err(e)) => return Err(map_send_error(e)),
            },
        };
        let status = response.status();
        let request_id = response
            .headers()
            .get("x-request-id")
            .or_else(|| response.headers().get("request-id"))
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let bytes = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(LlmError::Cancelled),
            result = tokio::time::timeout(self.timeout, read_limited(response)) => match result {
                Err(_) => return Err(LlmError::Timeout),
                Ok(Err(e)) => return Err(map_send_error(e)),
                Ok(Ok(b)) => b,
            },
        };
        if status.as_u16() == 429 {
            return Err(LlmError::RateLimited { retry_after: None });
        }
        if !status.is_success() {
            let text = String::from_utf8_lossy(&bytes).chars().take(300).collect::<String>();
            return Err(LlmError::Http { status: status.as_u16(), body: text });
        }
        parse_response(&bytes, request_id)
    }
}

/// Caps the response body (8 MiB) so a misbehaving provider cannot exhaust
/// memory on a 4 GB host.
async fn read_limited(response: reqwest::Response) -> Result<Vec<u8>, reqwest::Error> {
    use futures::StreamExt;
    const MAX: usize = 8 * 1024 * 1024;
    let mut stream = response.bytes_stream();
    let mut out: Vec<u8> = Vec::with_capacity(16 * 1024);
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        if out.len() + chunk.len() > MAX {
            break;
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

fn map_send_error(e: reqwest::Error) -> LlmError {
    if e.is_timeout() {
        LlmError::Timeout
    } else if e.is_connect() {
        LlmError::Network("connection failed".into())
    } else {
        LlmError::Network(e.to_string().chars().take(200).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ToolSpec;

    #[test]
    fn parses_a_tool_calling_response_with_usage() {
        let body = br#"{"id":"chatcmpl-1","model":"m","choices":[{"index":0,"message":{"role":"assistant","content":null,"tool_calls":[{"id":"call_a","type":"function","function":{"name":"fetch_url","arguments":"{\"url\":\"https://x.example\"}"}}]},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":990,"completion_tokens":1039,"total_tokens":2029,"completion_tokens_details":{"reasoning_tokens":248},"prompt_tokens_details":{"cached_tokens":16}}}"#;
        let r = parse_response(body, Some("req-1".into())).unwrap();
        assert_eq!(r.finish_reason.as_deref(), Some("tool_calls"));
        assert_eq!(r.tool_calls().len(), 1);
        assert_eq!(r.tool_calls()[0].function.arguments, "{\"url\":\"https://x.example\"}");
        assert_eq!(r.usage.billable(), Some(2029));
        assert_eq!(r.usage.reasoning_tokens, Some(248));
        assert_eq!(r.usage.cached_tokens, Some(16));
        assert_eq!(r.request_id.as_deref(), Some("req-1"));
        assert!(!r.truncated());
    }

    #[test]
    fn parses_truncation_text_parts_and_object_arguments() {
        let body = br#"{"choices":[{"message":{"role":"assistant","content":[{"type":"text","text":"a"},{"type":"text","text":"b"}],"tool_calls":[{"id":"c","type":"function","function":{"name":"f","arguments":{"x":1}}}]},"finish_reason":"length"}],"usage":{"prompt_tokens":5,"completion_tokens":7,"total_tokens":12}}"#;
        let r = parse_response(body, None).unwrap();
        assert!(r.truncated());
        assert_eq!(r.message.text(), Some("a\nb"));
        assert_eq!(r.tool_calls()[0].function.arguments, "{\"x\":1}");
    }

    #[test]
    fn rejects_bodies_without_choices() {
        assert!(parse_response(br#"{"error":{"message":"bad"}}"#, None).is_err());
    }

    #[test]
    fn request_body_has_openai_shape() {
        let c = OpenAiCompatibleClient::new("p", "https://api.example.com/v1/", "k", "model-x", Duration::from_secs(5), 4000);
        let req = ChatRequest {
            messages: vec![Message::user("hi")],
            tools: vec![ToolSpec::function("f", "d", json!({"type":"object"}))],
            tool_choice: ToolChoice::Auto,
            max_tokens: 0,
            json_mode: true,
            temperature: Some(0.2),
        };
        let b = c.body(&req);
        assert_eq!(b["model"], "model-x");
        assert_eq!(b["max_tokens"], 4000);
        assert_eq!(b["tool_choice"], "auto");
        assert_eq!(b["response_format"]["type"], "json_object");
        assert_eq!(b["tools"][0]["type"], "function");
    }
}
