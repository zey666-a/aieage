//! The metered model gateway. The runtime calls models **only** through
//! [`MeteredLlm`], which guarantees for every real call:
//!
//! * a concurrency slot (`MAX_LLM_CONCURRENCY`) is held for the call;
//! * a ledger row exists before the request is sent (so a crash leaves a
//!   visible "usage unknown" record);
//! * the provider's `usage`, request id, duration and outcome are stored;
//! * transient failures are retried **once** (each attempt is its own row);
//! * daily token / cost limits are checked before and updated after;
//! * cancellation stops the in-flight request immediately.

use std::sync::Arc;
use std::time::{Duration, Instant};

use radar_core::clock;
use radar_core::config::{DailyLimits, LlmPrices};
use radar_core::redact::Redactor;
use radar_db::repo::{llm, ops};
use radar_db::Db;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

use crate::openai::LlmClient;
use crate::types::{ChatRequest, ChatResponse, LlmError, Usage};

/// Identifies what a model call belongs to.
#[derive(Debug, Clone, Default)]
pub struct LlmContext {
    pub run_id: Option<String>,
    pub task_id: Option<String>,
    /// `agent_step`, `orchestrator_plan`, `review`, `report_digest`, `source_validate`, …
    pub purpose: String,
}

#[derive(Debug)]
pub struct MeteredOutcome {
    pub response: ChatResponse,
    pub attempts: u32,
    pub call_ids: Vec<String>,
}

pub struct MeteredLlm<C: LlmClient> {
    inner: C,
    db: Db,
    slot: Arc<Semaphore>,
    daily: DailyLimits,
    prices: Option<LlmPrices>,
    tz: chrono_tz::Tz,
    redactor: Redactor,
    backoff: Duration,
}

fn internal(e: impl std::fmt::Display) -> LlmError {
    LlmError::Internal(e.to_string())
}

impl<C: LlmClient> MeteredLlm<C> {
    pub fn new(inner: C, db: Db, concurrency: usize, daily: DailyLimits, prices: Option<LlmPrices>, tz: chrono_tz::Tz, redactor: Redactor) -> Self {
        Self { inner, db, slot: Arc::new(Semaphore::new(concurrency.max(1))), daily, prices, tz, redactor, backoff: Duration::from_millis(800) }
    }

    pub fn provider(&self) -> &str {
        self.inner.provider()
    }

    pub fn model(&self) -> &str {
        self.inner.model()
    }

    /// Estimated cost in USD from configured prices; `None` when no prices are
    /// configured (never presented as an actual bill).
    pub fn estimate_cost(&self, usage: &Usage) -> (Option<f64>, Option<&'static str>) {
        match (&self.prices, usage.billable()) {
            (Some(p), Some(_)) => {
                let cost = usage.prompt_tokens.unwrap_or(0) as f64 * p.input_usd_per_mtok / 1_000_000.0
                    + usage.completion_tokens.unwrap_or(0) as f64 * p.output_usd_per_mtok / 1_000_000.0;
                (Some(cost), Some("estimated from configured LLM_PRICE_* (USD per million tokens); not the provider's invoice"))
            }
            _ => (None, None),
        }
    }

    async fn daily_exhausted(&self, day: &str) -> Result<(), LlmError> {
        if let Some(limit) = self.daily.llm_token_limit {
            let used = ops::usage_get(&self.db, day, ops::usage_kinds::LLM_TOKENS).await.map_err(internal)?;
            if used >= limit as f64 {
                return Err(LlmError::Budget("daily LLM token limit reached".into()));
            }
        }
        if let Some(limit) = self.daily.llm_cost_limit {
            let used = ops::usage_get(&self.db, day, ops::usage_kinds::LLM_COST_USD).await.map_err(internal)?;
            if used >= limit {
                return Err(LlmError::Budget("daily LLM cost limit reached".into()));
            }
        }
        Ok(())
    }

    async fn record_daily(&self, day: &str, usage: &Usage, cost: Option<f64>) -> Result<(), LlmError> {
        if let Some(tokens) = usage.billable() {
            ops::usage_add(&self.db, day, ops::usage_kinds::LLM_TOKENS, tokens as f64).await.map_err(internal)?;
        }
        if let Some(cost) = cost {
            ops::usage_add(&self.db, day, ops::usage_kinds::LLM_COST_USD, cost).await.map_err(internal)?;
        }
        Ok(())
    }

    pub async fn chat(&self, ctx: &LlmContext, req: &ChatRequest, cancel: &CancellationToken) -> Result<MeteredOutcome, LlmError> {
        if cancel.is_cancelled() {
            return Err(LlmError::Cancelled);
        }
        let day = clock::local_date_key(&clock::now(), self.tz);
        self.daily_exhausted(&day).await?;

        let _permit = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(LlmError::Cancelled),
            p = Arc::clone(&self.slot).acquire_owned() => p.map_err(internal)?,
        };
        let mut call_ids = Vec::new();

        for attempt in 1..=2u32 {
            let id = radar_core::ids::new_id("llm");
            {
                let mut conn = self.db.pool().acquire().await.map_err(internal)?;
                llm::call_start(&mut conn, &id, ctx.run_id.as_deref(), ctx.task_id.as_deref(), attempt as i64, &ctx.purpose, self.inner.provider(), self.inner.model())
                    .await
                    .map_err(internal)?;
            }
            let started = Instant::now();
            let result = self.inner.chat(req, cancel.clone()).await;
            let duration_ms = started.elapsed().as_millis() as i64;
            let mut conn = self.db.pool().acquire().await.map_err(internal)?;
            match result {
                Ok(resp) => {
                    let (cost, note) = self.estimate_cost(&resp.usage);
                    let u = &resp.usage;
                    llm::call_finish(
                        &mut conn,
                        &id,
                        &llm::CallOutcome {
                            status: if resp.truncated() { "truncated" } else { "ok" },
                            request_id: resp.request_id.as_deref(),
                            prompt_tokens: u.prompt_tokens,
                            completion_tokens: u.completion_tokens,
                            total_tokens: u.total_tokens,
                            reasoning_tokens: u.reasoning_tokens,
                            cached_tokens: u.cached_tokens,
                            cost_usd: cost,
                            cost_is_estimate: true,
                            cost_note: note,
                            duration_ms: Some(duration_ms),
                            error: None,
                        },
                    )
                    .await
                    .map_err(internal)?;
                    drop(conn);
                    self.record_daily(&day, &resp.usage, cost).await?;
                    call_ids.push(id);
                    return Ok(MeteredOutcome { response: resp, attempts: attempt, call_ids });
                }
                Err(e) => {
                    let status = match &e {
                        LlmError::Cancelled => "cancelled",
                        LlmError::Timeout => "timeout",
                        _ => "error",
                    };
                    let short = self.redactor.redact(&e.short()).into_owned();
                    llm::call_finish(
                        &mut conn,
                        &id,
                        &llm::CallOutcome {
                            status,
                            request_id: None,
                            prompt_tokens: None,
                            completion_tokens: None,
                            total_tokens: None,
                            reasoning_tokens: None,
                            cached_tokens: None,
                            cost_usd: None,
                            cost_is_estimate: true,
                            cost_note: None,
                            duration_ms: Some(duration_ms),
                            error: Some(short.as_str()),
                        },
                    )
                    .await
                    .map_err(internal)?;
                    drop(conn);
                    call_ids.push(id);
                    let retry = e.is_transient() && attempt == 1 && !cancel.is_cancelled();
                    tracing::warn!(task = ctx.task_id.as_deref().unwrap_or("-"), attempt, error = %short, retry, "model call failed");
                    if !retry {
                        return Err(e);
                    }
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => return Err(LlmError::Cancelled),
                        _ = tokio::time::sleep(self.backoff) => {}
                    }
                }
            }
        }
        Err(LlmError::Internal("retry loop exited unexpectedly".into()))
    }
}
