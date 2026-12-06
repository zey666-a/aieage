//! The one path from an agent to a model.
//!
//! Production uses [`radar_llm::MeteredLlm`] (concurrency slot, ledger row
//! per attempt, daily limits). Tests supply a scripted implementation of the
//! same trait, so the runtime's behaviour can be verified without a real
//! provider while every production call still goes through the metered
//! gateway.

use std::sync::Arc;

use async_trait::async_trait;
use radar_llm::metered::MeteredOutcome;
use radar_llm::{ChatRequest, LlmClient, LlmContext, LlmError, MeteredLlm};
use tokio_util::sync::CancellationToken;

#[async_trait]
pub trait Gateway: Send + Sync {
    /// Model name as recorded with every call.
    fn model(&self) -> String;

    async fn chat(&self, ctx: &LlmContext, req: &ChatRequest, cancel: &CancellationToken) -> Result<MeteredOutcome, LlmError>;
}

#[async_trait]
impl<C: LlmClient + 'static> Gateway for MeteredLlm<C> {
    fn model(&self) -> String {
        MeteredLlm::model(self).to_string()
    }

    async fn chat(&self, ctx: &LlmContext, req: &ChatRequest, cancel: &CancellationToken) -> Result<MeteredOutcome, LlmError> {
        MeteredLlm::chat(self, ctx, req, cancel).await
    }
}

pub type SharedGateway = Arc<dyn Gateway>;
