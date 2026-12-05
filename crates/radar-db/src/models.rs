//! Database row models. Each struct maps exactly one table (see
//! `migrations/0001_init.sql`). JSON columns use `Json<T>` so that structured
//! data stays typed; timestamps are UTC RFC 3339 strings.
//!
//! These rows are an internal persistence format. The HTTP layer never
//! serialises them directly — it maps to dedicated public/admin DTOs so that
//! protected data (recipients, sessions) can never leak by accident.

use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use sqlx::FromRow;

// ---------------------------------------------------------------------------
// Sources
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SourceStrategy {
    pub kind: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct SourceRow {
    pub id: String,
    pub name: String,
    pub category: String,
    pub region: Option<String>,
    pub adapter: String,
    pub target_url: Option<String>,
    pub account_handle: Option<String>,
    pub product: Option<String>,
    #[sqlx(json)]
    pub official_domains: Json<Vec<String>>,
    pub priority: String,
    pub monitor_scope: Option<String>,
    pub check_interval_hours: i64,
    #[sqlx(json)]
    pub strategies: Json<Vec<SourceStrategy>>,
    pub lifecycle: String,
    pub health: String,
    pub verification_status: String,
    pub verification_note: Option<String>,
    pub enabled: bool,
    pub user_modified: bool,
    pub seed_version: i64,
    pub config_version: i64,
    pub consecutive_failures: i64,
    pub last_success_at: Option<String>,
    pub last_failure_at: Option<String>,
    pub last_error_category: Option<String>,
    pub next_due_at: Option<String>,
    pub origin: String,
    pub created_at: String,
    pub updated_at: String,
    pub retired_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct SourceVersionRow {
    pub id: String,
    pub source_id: String,
    pub version: i64,
    pub config: String,
    pub changed_by: String,
    pub reason: Option<String>,
    pub config_change_id: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct ProductRow {
    pub id: String,
    pub name: String,
    #[sqlx(json)]
    pub aliases: Json<Vec<String>>,
    #[sqlx(json)]
    pub official_domains: Json<Vec<String>>,
    pub region: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

// ---------------------------------------------------------------------------
// Runs and tasks
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct RunRow {
    pub id: String,
    pub run_type: String,
    pub report_date: String,
    pub phase: String,
    pub status: String,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub collect_deadline: Option<String>,
    pub base_total: i64,
    #[sqlx(json)]
    pub counts: Json<serde_json::Value>,
    #[sqlx(json)]
    pub budget: Json<serde_json::Value>,
    #[sqlx(json)]
    pub config_snapshot: Json<serde_json::Value>,
    pub report_id: Option<String>,
    pub is_partial: Option<bool>,
    pub send_mail: bool,
    pub cancel_requested: bool,
    pub cancel_reason: Option<String>,
    pub error: Option<String>,
    #[sqlx(json)]
    pub stages: Json<serde_json::Value>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct TaskRow {
    pub id: String,
    pub run_id: String,
    pub kind: String,
    pub status: String,
    pub root_task_id: String,
    pub parent_task_id: Option<String>,
    pub depth: i64,
    pub source_id: Option<String>,
    pub source_config_version: Option<i64>,
    pub clue_key: Option<String>,
    pub offer_key: Option<String>,
    pub target_key: String,
    pub label: String,
    pub priority: i64,
    pub pool: String,
    pub lease_owner: Option<String>,
    pub lease_generation: i64,
    pub lease_expires_at: Option<String>,
    pub heartbeat_at: Option<String>,
    pub started_at: Option<String>,
    pub ended_at: Option<String>,
    pub deadline_at: Option<String>,
    pub not_before: Option<String>,
    #[sqlx(json)]
    pub counters: Json<serde_json::Value>,
    #[sqlx(json)]
    pub root_counters: Json<serde_json::Value>,
    #[sqlx(json)]
    pub blocked_fingerprints: Json<Vec<String>>,
    #[sqlx(json)]
    pub result: Json<serde_json::Value>,
    #[sqlx(json)]
    pub acceptance: Json<serde_json::Value>,
    pub terminal_reason: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct ToolCallRow {
    pub id: String,
    pub run_id: String,
    pub task_id: String,
    pub generation: i64,
    pub seq: i64,
    pub tool: String,
    pub args: String,
    pub target: Option<String>,
    pub fingerprint: String,
    pub status: String,
    pub error_category: Option<String>,
    pub error_message: Option<String>,
    pub result_summary: Option<String>,
    pub bytes: Option<i64>,
    pub duration_ms: Option<i64>,
    pub progress: bool,
    pub progress_note: Option<String>,
    pub content_hash: Option<String>,
    pub resource_class: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct LlmCallRow {
    pub id: String,
    pub run_id: Option<String>,
    pub task_id: Option<String>,
    pub attempt: i64,
    pub purpose: String,
    pub provider: String,
    pub model: String,
    pub request_id: Option<String>,
    pub status: String,
    pub prompt_tokens: Option<i64>,
    pub completion_tokens: Option<i64>,
    pub total_tokens: Option<i64>,
    pub reasoning_tokens: Option<i64>,
    pub cached_tokens: Option<i64>,
    pub usage_known: bool,
    pub cost_usd: Option<f64>,
    pub cost_is_estimate: bool,
    pub cost_note: Option<String>,
    pub duration_ms: Option<i64>,
    pub error: Option<String>,
    pub created_at: String,
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct InterventionRow {
    pub id: String,
    pub run_id: String,
    pub task_id: String,
    pub level: i64,
    pub reason: String,
    pub evidence: String,
    pub counter: i64,
    pub outcome: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct RecoveryAttemptRow {
    pub id: String,
    pub run_id: String,
    pub task_id: String,
    pub source_id: Option<String>,
    pub category: String,
    pub url: Option<String>,
    pub strategy: String,
    pub tool: Option<String>,
    pub target: Option<String>,
    pub recovered: bool,
    pub new_evidence: Option<i64>,
    pub note: Option<String>,
    pub duration_ms: Option<i64>,
    pub created_at: String,
}

// ---------------------------------------------------------------------------
// Evidence, clues, offers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct LinkRef {
    pub url: String,
    #[serde(default)]
    pub text: String,
    /// Relevance hint computed by the program (e.g. `activity`, `pricing`).
    #[serde(default)]
    pub hint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct ImageRef {
    pub url: String,
    #[serde(default)]
    pub alt: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct EvidenceRow {
    pub id: String,
    pub run_id: Option<String>,
    pub task_id: Option<String>,
    pub source_id: Option<String>,
    pub url: String,
    pub final_url: Option<String>,
    pub discovered_from: Option<String>,
    pub link_grounded: bool,
    pub fetch_method: String,
    pub fetched_at: String,
    pub http_status: Option<i64>,
    pub title: Option<String>,
    pub author: Option<String>,
    pub published_at: Option<String>,
    pub language: Option<String>,
    pub kind: String,
    pub is_fulltext: bool,
    pub restricted: bool,
    pub restriction: Option<String>,
    pub readable_items: i64,
    pub content_hash: String,
    pub excerpt: Option<String>,
    pub content: Option<Vec<u8>>,
    pub has_images: bool,
    #[sqlx(json)]
    pub images: Json<Vec<ImageRef>>,
    #[sqlx(json)]
    pub links: Json<Vec<LinkRef>>,
    pub search_snippet: bool,
    pub ai_inferred: bool,
    pub body_dropped: bool,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct ClueRow {
    pub id: String,
    pub clue_key: String,
    pub run_id: String,
    pub root_task_id: String,
    pub product: String,
    pub suspected_benefit: String,
    pub origin_evidence_id: String,
    pub trigger_excerpt: String,
    pub proposed_next_step: Option<String>,
    pub reason: Option<String>,
    pub known_time: Option<String>,
    pub known_region: Option<String>,
    pub priority: i64,
    pub status: String,
    pub depth: i64,
    pub task_id: String,
    pub task_created: bool,
    pub note: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OfferLink {
    /// `claim` | `official` | `source`
    pub kind: String,
    pub url: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub source_id: Option<String>,
    #[serde(default)]
    pub source_name: Option<String>,
    #[serde(default)]
    pub is_official: bool,
    #[serde(default)]
    pub requires_login: Option<bool>,
    /// `checked_ok` | `blocked` | `unreachable` | `unchecked`
    #[serde(default = "default_unchecked")]
    pub status: String,
    #[serde(default)]
    pub note: Option<String>,
}

/// Structured benefit fields (spec 7.1). Unknown values stay `None`/empty and
/// are surfaced as "未确认"; the model never fills them by guessing.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct OfferData {
    #[serde(default)]
    pub product_version: Option<String>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub amount: Option<f64>,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default)]
    pub conditions: Option<String>,
    #[serde(default)]
    pub region: Option<String>,
    #[serde(default)]
    pub eligibility: Option<String>,
    #[serde(default)]
    pub requires_card: Option<bool>,
    #[serde(default)]
    pub is_paid: Option<bool>,
    #[serde(default)]
    pub requires_real_name: Option<bool>,
    #[serde(default)]
    pub requires_tasks: Option<String>,
    #[serde(default)]
    pub claim_method: Option<String>,
    #[serde(default)]
    pub redemption_code: Option<String>,
    #[serde(default)]
    pub validity_after_claim: Option<String>,
    /// When the source text was published / the activity runs / it ends, as
    /// UTC RFC 3339. Mirrored on `offers` for queries; kept here so every
    /// version snapshot is complete on its own.
    #[serde(default)]
    pub published_at: Option<String>,
    #[serde(default)]
    pub starts_at: Option<String>,
    #[serde(default)]
    pub ends_at: Option<String>,
    #[serde(default)]
    pub links: Vec<OfferLink>,
    #[serde(default)]
    pub unknown_fields: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct OfferRow {
    pub id: String,
    pub offer_key: String,
    pub identity_confidence: String,
    pub version: i64,
    pub status: String,
    pub product: String,
    pub benefit_type: String,
    pub category: Option<String>,
    #[sqlx(json)]
    pub data: Json<OfferData>,
    pub grade: String,
    pub grade_reason: Option<String>,
    pub verification_status: String,
    pub activity_status: String,
    pub first_seen_run_id: String,
    pub first_seen_at: String,
    pub last_verified_at: Option<String>,
    pub last_verified_run_id: Option<String>,
    pub published_at: Option<String>,
    pub starts_at: Option<String>,
    pub ends_at: Option<String>,
    pub verify_task_id: Option<String>,
    pub verify_count: i64,
    pub is_new: bool,
    pub is_changed: bool,
    #[sqlx(json)]
    pub changed_fields: Json<Vec<String>>,
    pub newly_confirmed: bool,
    pub last_seen_run_id: Option<String>,
    pub last_seen_at: Option<String>,
    pub times_seen: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct FieldChange {
    pub field: String,
    pub old: Option<String>,
    pub new: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct OfferVersionRow {
    pub id: String,
    pub offer_id: String,
    pub version: i64,
    pub changed_at: String,
    pub reason: Option<String>,
    pub run_id: Option<String>,
    pub task_id: Option<String>,
    #[sqlx(json)]
    pub changes: Json<Vec<FieldChange>>,
    #[sqlx(json)]
    pub data: Json<OfferData>,
}

/// One field value as claimed by one piece of evidence.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct FieldClaim {
    pub field: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct OfferEvidenceRow {
    pub offer_id: String,
    pub evidence_id: String,
    pub role: String,
    pub is_official: bool,
    pub official_basis: Option<String>,
    pub independence_group: Option<String>,
    pub is_independent: bool,
    pub consistency: String,
    pub participates: bool,
    #[sqlx(json)]
    pub supports: Json<Vec<String>>,
    #[sqlx(json)]
    pub conflicts: Json<Vec<String>>,
    #[sqlx(json)]
    pub cites: Json<Vec<String>>,
    #[sqlx(json)]
    pub field_claims: Json<Vec<FieldClaim>>,
    pub verified_at: Option<String>,
    pub verified_by_task: Option<String>,
    pub note: Option<String>,
    pub added_run_id: String,
    pub added_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct ConflictValue {
    pub value: String,
    pub evidence_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct FieldConflictRow {
    pub id: String,
    pub offer_id: String,
    pub field: String,
    pub official_value: Option<String>,
    #[sqlx(json)]
    pub other_values: Json<Vec<ConflictValue>>,
    pub resolution: String,
    pub note: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

// ---------------------------------------------------------------------------
// Reports
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct ReportRow {
    pub id: String,
    pub run_id: Option<String>,
    pub report_date: String,
    pub version: i64,
    pub generated_at: String,
    pub data_cutoff: String,
    pub published_at: String,
    pub is_partial: bool,
    pub supersedes_id: Option<String>,
    pub snapshot: String,
    pub html: String,
    pub text: String,
    pub content_hash: String,
    pub mail_status: String,
    pub mail_scheduled_at: Option<String>,
    pub mail_note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct ReportOfferRow {
    pub report_id: String,
    pub offer_id: String,
    pub offer_version: i64,
    pub section: String,
    pub position: i64,
}

// ---------------------------------------------------------------------------
// Events, interventions, learning
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct EventRow {
    pub id: String,
    pub kind: String,
    pub run_id: String,
    pub sender_task_id: Option<String>,
    pub target_task_id: Option<String>,
    pub topic: Option<String>,
    pub ref_type: Option<String>,
    pub ref_id: Option<String>,
    pub root_task_id: Option<String>,
    pub idempotency_key: String,
    pub payload: String,
    pub delivered: bool,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct StrategyMemoryRow {
    pub id: String,
    pub scope: String,
    pub scope_id: Option<String>,
    pub kind: String,
    pub content: String,
    pub state: String,
    pub evidence: Option<String>,
    pub run_id: Option<String>,
    pub success_count: i64,
    pub fail_count: i64,
    pub expires_at: Option<String>,
    pub rollback_of: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct ConfigChangeRow {
    pub id: String,
    pub target_type: String,
    pub target_id: String,
    pub field: String,
    pub old_value: Option<String>,
    pub new_value: String,
    pub reason: String,
    pub status: String,
    pub test_result: Option<String>,
    pub evidence: Option<String>,
    pub proposed_by: String,
    pub run_id: Option<String>,
    pub version: Option<i64>,
    pub created_at: String,
    pub applied_at: Option<String>,
    pub rolled_back_at: Option<String>,
    pub decided_by: Option<String>,
}

// ---------------------------------------------------------------------------
// Mail (protected dynamic settings)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct RecipientRow {
    pub id: String,
    pub email: String,
    pub enabled: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct SettingRow {
    pub key: String,
    pub value: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct DeliveryRow {
    pub id: String,
    pub kind: String,
    pub report_id: Option<String>,
    pub recipient_id: Option<String>,
    pub recipient_email: String,
    pub status: String,
    pub skip_reason: Option<String>,
    pub attempts: i64,
    pub next_attempt_at: Option<String>,
    pub last_error: Option<String>,
    pub sent_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

// ---------------------------------------------------------------------------
// Admin auth, audit, operations
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct AdminSessionRow {
    pub id: String,
    pub token_hash: String,
    pub created_at: String,
    pub expires_at: String,
    pub last_seen_at: String,
    pub revoked: bool,
    pub ip: Option<String>,
    pub user_agent: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct AuditRow {
    pub id: i64,
    pub actor: String,
    pub action: String,
    pub target: Option<String>,
    pub detail: Option<String>,
    pub ip: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct AdapterHealthRow {
    pub name: String,
    pub state: String,
    pub failures: i64,
    pub successes: i64,
    pub cooldown_until: Option<String>,
    pub last_error_category: Option<String>,
    pub last_failure_at: Option<String>,
    pub opened_at: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct ScheduleFireRow {
    pub job: String,
    pub fire_key: String,
    pub run_id: Option<String>,
    pub fired_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct DailyUsageRow {
    pub day: String,
    pub kind: String,
    pub used: f64,
    pub updated_at: String,
}

fn default_true() -> bool {
    true
}

fn default_unchecked() -> String {
    "unchecked".to_string()
}
