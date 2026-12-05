//! Image understanding (posters, screenshots with benefit text) through the
//! metered model gateway.
//!
//! The image is downloaded with the same SSRF-guarded client as every other
//! resource and sent to the vision model as a data URL, so the provider is
//! never made to fetch an arbitrary address itself. Every call is a ledger
//! row like any other model call. What comes back is an **AI inference**:
//! callers store it as `image_analysis` evidence with `ai_inferred = true`,
//! and it never counts as an official link or a claim entry by itself.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use radar_core::config::Config;
use radar_db::Db;
use radar_llm::{ChatRequest, LlmContext, LlmError, Message, MeteredLlm, OpenAiCompatibleClient};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::error::{ToolError, categories};
use crate::net::{HttpService, RequestOptions};

const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;

pub struct VisionService {
    llm: Arc<MeteredLlm<OpenAiCompatibleClient>>,
    http: Arc<HttpService>,
    max_output_tokens: u32,
}

/// Image type decided from the file's magic bytes, not from a header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageKind {
    Png,
    Jpeg,
    Gif,
    Webp,
}

impl ImageKind {
    pub fn mime(self) -> &'static str {
        match self {
            ImageKind::Png => "image/png",
            ImageKind::Jpeg => "image/jpeg",
            ImageKind::Gif => "image/gif",
            ImageKind::Webp => "image/webp",
        }
    }

    pub fn detect(bytes: &[u8]) -> Option<Self> {
        if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
            Some(ImageKind::Png)
        } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
            Some(ImageKind::Jpeg)
        } else if bytes.starts_with(b"GIF8") {
            Some(ImageKind::Gif)
        } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
            Some(ImageKind::Webp)
        } else {
            None
        }
    }
}

impl VisionService {
    /// `None` when no vision model is configured.
    pub fn from_config(cfg: &Config, db: Db, http: Arc<HttpService>) -> Option<Self> {
        let vision = cfg.vision.as_ref()?;
        let timeout = Duration::from_secs(cfg.llm.as_ref().map(|l| l.timeout_seconds).unwrap_or(120).max(30));
        let inner = OpenAiCompatibleClient::from_vision_config(vision, timeout);
        // Prices of the vision model are not configured separately: its cost
        // is recorded as unknown rather than estimated with the main model's.
        let metered = MeteredLlm::new(inner, db, cfg.limits.max_llm_concurrency.max(1) as usize, cfg.daily.clone(), None, cfg.timezone, cfg.redactor.clone());
        Some(Self { llm: Arc::new(metered), http, max_output_tokens: cfg.llm.as_ref().map(|l| l.max_output_tokens).unwrap_or(1024).clamp(300, 1500) })
    }

    pub fn model(&self) -> &str {
        self.llm.model()
    }

    /// Downloads an image through the guarded client and returns it with its
    /// detected type.
    pub async fn fetch_image(&self, image_url: &str, cancel: &CancellationToken) -> Result<(ImageKind, Vec<u8>), ToolError> {
        // Images are sub-resources of a page that was already allowed; robots
        // rules apply to pages, not to the assets they embed.
        let opts = RequestOptions { accept: "image/avif,image/webp,image/png,image/jpeg,image/gif,image/*;q=0.8".into(), max_bytes: MAX_IMAGE_BYTES, respect_robots: false, use_cache: true, ..Default::default() };
        let resp = self.http.get(image_url, &opts, cancel).await?;
        if !(200..299).contains(&resp.status) {
            return Err(ToolError::from_status(resp.status));
        }
        let kind = ImageKind::detect(&resp.body).ok_or_else(|| ToolError::new(categories::UNSUPPORTED_CONTENT, "the address did not return a PNG, JPEG, GIF or WebP image"))?;
        Ok((kind, resp.body))
    }

    /// Asks the vision model about an image and returns its answer.
    pub async fn describe(&self, image_url: &str, prompt: &str, ctx: &LlmContext, cancel: &CancellationToken) -> Result<String, ToolError> {
        let (kind, bytes) = self.fetch_image(image_url, cancel).await?;
        let data_url = format!("data:{};base64,{}", kind.mime(), base64::engine::general_purpose::STANDARD.encode(bytes));
        let req = ChatRequest {
            messages: vec![Message::user_parts(json!([
                { "type": "text", "text": prompt },
                { "type": "image_url", "image_url": { "url": data_url } }
            ]))],
            max_tokens: self.max_output_tokens,
            ..Default::default()
        };
        let out = self.llm.chat(ctx, &req, cancel).await.map_err(tool_error)?;
        let text = out.response.message.text().map(str::trim).unwrap_or("").to_string();
        if text.is_empty() {
            return Err(ToolError::new(categories::EMPTY, "the vision model returned no text for the image"));
        }
        Ok(text)
    }
}

/// Model errors in the vocabulary the recovery policy understands.
pub fn tool_error(e: LlmError) -> ToolError {
    let mut err = match &e {
        LlmError::Budget(_) => ToolError::new(categories::BUDGET_DENIED, "the model budget refused the call"),
        LlmError::Cancelled => ToolError::cancelled(),
        LlmError::Timeout => ToolError::new(categories::TIMEOUT, "the vision model did not answer in time"),
        LlmError::RateLimited { retry_after } => ToolError::new(categories::RATE_LIMITED, "the vision model rate limited the call").with_retry(retry_after.unwrap_or(30)),
        LlmError::Http { status, .. } if matches!(status, 401 | 403) => ToolError::new(categories::BLOCKED_LOGIN, "the vision model rejected the configured key"),
        LlmError::Parse(_) => ToolError::new(categories::PARSE_ERROR, "the vision model returned an unreadable answer"),
        other => ToolError::new(categories::PROVIDER_ERROR, other.short()),
    };
    if err.category == categories::BUDGET_DENIED {
        err = err.with_hints(["finish with what you have and report the remaining gap"]);
    }
    err
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_types_come_from_magic_bytes() {
        assert_eq!(ImageKind::detect(b"\x89PNG\r\n\x1a\n\x00\x00"), Some(ImageKind::Png));
        assert_eq!(ImageKind::detect(&[0xff, 0xd8, 0xff, 0xe0]), Some(ImageKind::Jpeg));
        assert_eq!(ImageKind::detect(b"GIF89a"), Some(ImageKind::Gif));
        assert_eq!(ImageKind::detect(b"RIFF\0\0\0\0WEBPVP8 "), Some(ImageKind::Webp));
        assert_eq!(ImageKind::detect(b"RIFF\0\0\0\0WAVE"), None, "a RIFF container that is not WebP");
        assert_eq!(ImageKind::detect(b"<html>not an image</html>"), None);
        assert_eq!(ImageKind::detect(b""), None);
        assert_eq!(ImageKind::Jpeg.mime(), "image/jpeg");
    }

    #[test]
    fn model_errors_are_classified() {
        assert_eq!(tool_error(LlmError::Budget("x".into())).category, categories::BUDGET_DENIED);
        assert_eq!(tool_error(LlmError::RateLimited { retry_after: Some(7) }).retry_after_seconds, Some(7));
        assert_eq!(tool_error(LlmError::Http { status: 401, body: "bad key".into() }).category, categories::BLOCKED_LOGIN);
        assert_eq!(tool_error(LlmError::Http { status: 500, body: "down".into() }).category, categories::PROVIDER_ERROR);
        assert_eq!(tool_error(LlmError::Cancelled).category, categories::CANCELLED);
    }
}
