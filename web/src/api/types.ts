/**
 * 与 docs/design/06-api-contract.md 一一对应的类型定义。
 *
 * 规则：
 *  - 契约中具名的接口/类型原样照抄（名称、字段、snake_case 均不改）。
 *  - 契约中以匿名对象字面量给出的形状，这里补充了前端自己的类型名（见 NOTES.md）。
 *  - 不新增契约之外的字段；需要的 UI 信息缺失时按"未确认/未知"处理。
 *
 * 安全：所有 string 字段（标题、摘要、证据摘录、来源名、异常信息……）都来自外部网页或
 * 后端，属于不可信数据，只能用文本插值渲染。
 */

// ---------------------------------------------------------------------------
// §0 通用约定
// ---------------------------------------------------------------------------

/** 契约 §0：失败响应体 `{ error: { code, message, details? } }`（前端命名） */
export interface ApiErrorBody {
  error: { code: string; message: string; details?: object }
}

/** 契约 §0：分页响应 `{ items, total, page, page_size }`（前端命名） */
export interface Page<T> {
  items: T[]
  total: number
  page: number
  page_size: number
}

// ---------------------------------------------------------------------------
// §1.1 系统状态
// ---------------------------------------------------------------------------

export interface Capability {
  state: 'ok' | 'not_configured' | 'invalid' | 'disabled'
  note: string | null
}
export interface PublicStatus {
  app: { name: string; version: string; env: string; timezone: string; started_at: string; uptime_seconds: number }
  capabilities: Record<string, Capability> // 键：llm, vision, search, github, wechat, xiaohongshu, smtp, admin_auth, scheduler, browser
  scheduler: { enabled: boolean; collection_cron: string; report_cron: string; next_collection_at: string | null; next_report_at: string | null }
  active_run_id: string | null
  latest_report_id: string | null
}

// ---------------------------------------------------------------------------
// §1.2 运行进度
// ---------------------------------------------------------------------------

export type RunType = 'daily' | 'manual' | 'validate' | 'smoke'
export type RunPhase = 'preparing' | 'collecting' | 'reviewing' | 'reporting' | 'delivering' | 'completed' | 'failed' | 'cancelled'
export type RunStatus = 'active' | 'completed' | 'failed' | 'cancelled'

export interface BaseStats {
  total: number // 冻结分母 N（N=0 时 progress=0 且 note 标注）
  terminal: number // 已进入终态的基础任务数 T
  progress: number // T/N，0..1
  queued: number
  running: number
  waiting: number
  recovering: number
  reviewing: number
  with_offers: number // CompletedWithOffers
  without_offers: number // CompletedWithoutOffers
  via_alternative: number // CompletedViaAlternative
  partial: number
  failed: number
  terminated: number
  deferred: number
  attempted: number // 实际发起过工具调用的基础任务数
  coverage_rate: number | null // 原始成功检查数 / N
  alternative_rate: number | null // 替代覆盖 / N
  not_due: number
  disabled: number
  pending_verification: number
  candidates: number
}
export interface DerivedStats {
  total: number
  terminal: number
  by_kind: Record<string, { total: number; terminal: number }>
  budget_deferred: number
}
export interface UsageStats {
  llm_calls: number
  prompt_tokens: number | null
  completion_tokens: number | null
  calls_without_usage: number
  search_calls: number
  http_calls: number
  browser_calls: number
}
export interface AnomalyStats {
  interventions: number
  recovery_attempts: number
  recovery_succeeded: number
  terminated: number
}
export interface AgentView {
  task_id: string
  kind: string // source_base | recovery | explore | verify | recheck | review | source_validate
  source_id: string | null
  name: string
  status: string // queued | running | waiting | recovering | verifying | reviewing | completed_with_offers | completed_without_offers | completed_via_alternative | partial | failed | terminated | deferred
  action: string | null // 最近一次动作的简短描述（由结构化事件生成）
  started_at: string | null
  elapsed_seconds: number | null
  last_update_at: string | null
  steps: number
  clues: number
  candidates: number
}

/** 契约中 RunProgress.run / RunDetail 内联对象的形状（前端命名，字段原样） */
export interface RunInfo {
  id: string
  type: RunType
  report_date: string
  phase: RunPhase
  status: RunStatus
  started_at: string
  finished_at: string | null
  elapsed_seconds: number
  collect_deadline: string | null
  report_id: string | null
  is_partial: boolean | null
}

export interface RunProgress {
  run: RunInfo | null
  base: BaseStats
  derived: DerivedStats
  provisional: { offers: number; clues: number; verifications_pending: number }
  usage: UsageStats
  anomalies: AnomalyStats
  agents: AgentView[]
  updated_at: string
}
export interface RunSummary {
  id: string
  type: RunType
  report_date: string
  phase: RunPhase
  status: RunStatus
  started_at: string
  finished_at: string | null
  base_total: number
  base_terminal: number
  with_offers: number
  via_alternative: number
  failed: number
  terminated: number
  deferred: number
  report_id: string | null
  is_partial: boolean | null
}
export type MailStatus =
  | 'not_configured'
  | 'disabled'
  | 'skipped'
  | 'pending'
  | 'sending'
  | 'sent'
  | 'partial'
  | 'failed'
  | 'uncertain'
  | 'none'
/** 不含地址与数量 */
export interface MailStatusView {
  status: MailStatus
  scheduled_at: string | null
  last_attempt_at: string | null
  note: string | null
}
export interface AnomalyView {
  id: string
  source_id: string | null
  source_name: string | null
  category: string
  url: string | null
  message: string
  attempts: number
  recovered: boolean
  outcome: string
  task_status: string
  at: string
}
export interface RunDetail extends RunSummary {
  base: BaseStats
  derived: DerivedStats
  usage: UsageStats
  anomalies: AnomalyStats
  anomaly_list: AnomalyView[] // 故障与处理过程，位于运行详情下部
  gaps: string[] // 覆盖缺口说明
  mail: MailStatusView
  stages: {
    collect_started_at: string | null
    collect_finished_at: string | null
    review_started_at: string | null
    report_generated_at: string | null
  }
}

// ---------------------------------------------------------------------------
// §1.3 实时事件（SSE）GET /api/public/events
//   event: progress → RunProgress；event: report → ReportSummary；event: status → PublicStatus
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// §1.4 简报
// ---------------------------------------------------------------------------

export interface SourceStats {
  candidates: number
  enabled: number
  due: number
  attempted: number
  original_success: number
  via_alternative: number
  partial: number
  failed: number
  terminated: number
  deferred: number
  not_due: number
  disabled: number
  pending_verification: number
}
export interface ReportStats {
  sources: SourceStats
  coverage_rate: number | null
  alternative_rate: number | null
  agents: {
    base_logical: number
    derived_tasks: number
    by_kind: Record<string, { total: number; terminal: number }>
    executed_instances: number
    worker_peak: number
  }
  offers: {
    new: number
    updated: number
    confirmed: number
    unverified: number
    conflicts: number
    deduped: number
    from_exploration: number
    new_candidate_sources: number
  }
  verification: { performed: number; official_confirmed: number; independent_cross: number; no_official_found: number }
  llm: {
    calls: number
    by_model: Record<string, { calls: number; prompt_tokens: number; completion_tokens: number }>
    prompt_tokens: number | null
    completion_tokens: number | null
    cached_tokens: number | null
    reasoning_tokens: number | null
    calls_without_usage: number
    failed_calls: number
    cost_usd: number | null
    cost_note: string | null
  }
  tools: {
    http_calls: number
    search_calls: number
    browser_calls: number
    recovery_attempts: number
    interventions: number
    terminated: number
    run_seconds: number | null
  }
}
export interface ReportSummary {
  id: string
  run_id: string
  report_date: string
  version: number
  generated_at: string
  data_cutoff: string
  published_at: string
  is_partial: boolean
  counts: { key: number; new_changed: number; expiring: number; unverified: number }
  stats: ReportStats
}
export interface ReportDetail extends ReportSummary {
  supersedes_id: string | null
  web_url: string | null
  digest: string | null
  gaps: string[]
  sections: { key: OfferView[]; new_changed: OfferView[]; expiring: OfferView[]; unverified: OfferView[] } // 顺序固定：福利优先，统计其次，异常最后
  anomaly_list: AnomalyView[]
}

// ---------------------------------------------------------------------------
// §1.5 福利
// ---------------------------------------------------------------------------

export type Grade = 'S' | 'A' | 'B' | 'C' | 'D'
export type ActivityStatus = 'active' | 'expiring' | 'ended' | 'unknown'
export interface OfferLink {
  kind: 'claim' | 'official' | 'source'
  url: string
  label: string | null
  source_id: string | null
  source_name: string | null
  is_official: boolean
  requires_login: boolean | null
  status: 'checked_ok' | 'blocked' | 'unreachable' | 'unchecked'
  note: string | null
}
export interface OfferView {
  id: string
  key: string
  version: number
  product: string
  product_version: string | null
  category: string | null
  benefit_type: string
  title: string
  summary: string
  amount: number | null
  unit: string | null
  models: string[]
  conditions: string | null
  region: string | null
  eligibility: string | null
  requires_card: boolean | null
  is_paid: boolean | null
  requires_real_name: boolean | null
  requires_tasks: string | null
  claim_method: string | null
  redemption_code: string | null
  starts_at: string | null
  ends_at: string | null
  validity_after_claim: string | null
  published_at: string | null
  first_seen_at: string
  last_verified_at: string | null
  activity_status: ActivityStatus
  grade: Grade
  grade_reason: string
  flags: { is_new: boolean; is_changed: boolean; is_expiring: boolean; newly_confirmed: boolean }
  links: OfferLink[]
  unknown_fields: string[]
  evidence_count: number
  independent_sources: number
  has_official: boolean
  conflicts_count: number
  changed_fields: string[] // is_changed 时的实质变更字段
}
export type Consistency = 'consistent' | 'partial' | 'conflict' | 'unverified'
export interface EvidenceView {
  id: string
  url: string
  final_url: string | null
  source_id: string | null
  source_name: string | null
  fetch_method: string
  fetched_at: string
  title: string | null
  author: string | null
  published_at: string | null
  excerpt: string
  kind: string
  is_fulltext: boolean
  is_search_snippet: boolean
  restricted: boolean
  is_official: boolean
  official_basis: string | null
  independence_group: string
  is_independent: boolean
  consistency: Consistency
  participates_in_verification: boolean
  supports: string[]
  conflicts: string[]
  cites: string[]
  verified_at: string | null
}
export interface FieldConflictView {
  field: string
  official_value: string | null
  other_values: { value: string; evidence_ids: string[] }[]
  resolution: 'resolved_by_official' | 'unresolved'
  note: string | null
}
export interface OfferVersionView {
  version: number
  changed_at: string
  reason: string | null
  changes: { field: string; old: string | null; new: string | null }[]
}
export interface OfferDetail extends OfferView {
  evidence: EvidenceView[]
  conflicts: FieldConflictView[]
  versions: OfferVersionView[]
  report_dates: string[]
  current_note: string | null
}

/** GET /api/public/offers 的 filter 参数取值（契约 §1.5） */
export type OfferFilter = 'all' | 'new' | 'changed' | 'expiring' | 'unverified'

// ---------------------------------------------------------------------------
// §1.6 来源（脱敏只读）
// ---------------------------------------------------------------------------

export interface SourceSummary {
  id: string
  name: string
  category: string
  region: string | null
  priority: string
  lifecycle: string // candidate | validating | ready | unavailable | enabled | disabled | degraded | cooling | retired
  health: string // ok | degraded | cooling | down | unknown
  enabled: boolean
  verification_status: string
  verification_note: string | null
  check_interval_hours: number
  last_success_at: string | null
  last_failure_at: string | null
  last_error_category: string | null
  product: string | null
  host: string | null // 仅主机名，不含路径/查询；账号类来源为 null
  is_account_target: boolean
}

/** GET /api/public/sources/summary 的响应（前端命名） */
export interface SourcesSummary {
  by_category: Record<string, { total: number; enabled: number; ready: number; candidates: number; unavailable: number }>
  totals: { candidates: number; enabled: number; ready: number; due_today: number; verified_usable: number }
}

// ---------------------------------------------------------------------------
// §1.7 健康检查
// ---------------------------------------------------------------------------

/** GET /api/public/health 的响应（前端命名） */
export interface HealthStatus {
  ok: boolean
  version: string
  db_ok: boolean
  uptime_seconds: number
}

// ---------------------------------------------------------------------------
// §2.1 会话
// ---------------------------------------------------------------------------

/** GET /api/admin/session 的响应（前端命名） */
export interface AdminSession {
  authenticated: boolean
  expires_at: string | null
  csrf_token: string | null
}

// ---------------------------------------------------------------------------
// §2.2 邮件设置
// ---------------------------------------------------------------------------

export interface Recipient {
  id: string
  email: string
  enabled: boolean
  created_at: string
  updated_at: string
}
export interface Delivery {
  id: string
  report_id: string
  recipient_email: string
  status: MailStatus
  attempts: number
  last_error: string | null
  next_attempt_at: string | null
  sent_at: string | null
  created_at: string
}

/** GET/PUT /api/admin/mail/settings 的响应（前端命名） */
export interface MailSettings {
  email_enabled: boolean
  initialized: boolean
  items: Recipient[]
}
/** POST /api/admin/mail/test 的响应（前端命名） */
export interface MailTestResult {
  status: MailStatus
  message: string
  delivery_id: string | null
}
/** POST /api/admin/reports/:id/resend 的响应（前端命名） */
export interface ResendResult {
  created: number
}

// ---------------------------------------------------------------------------
// §2.3 来源管理
// ---------------------------------------------------------------------------

export interface SourceStrategy {
  kind: string
  url: string | null
  enabled: boolean
  note: string | null
}
export interface AdminSource extends SourceSummary {
  target_url: string | null
  account_handle: string | null
  adapter: string
  monitor_scope: string | null
  official_domains: string[]
  strategies: SourceStrategy[]
  config_version: number
  user_modified: boolean
  consecutive_failures: number
  next_due_at: string | null
  created_at: string
  updated_at: string
}

/** POST /api/admin/sources/import 的响应（前端命名） */
export interface SourceImportResult {
  inserted: number
  updated: number
  skipped: number
}
/** POST /api/admin/sources/validate 的请求体（契约 §2.3） */
export interface SourceValidateRequest {
  ids?: string[]
  mode: 'program' | 'agent'
}
/** POST /api/admin/sources/validate 的响应（前端命名） */
export interface SourceValidateResult {
  run_id: string
}
/** POST /api/admin/sources/batch 的请求体（契约 §2.3） */
export interface SourceBatchRequest {
  ids: string[] | 'all_ready' | 'all'
  action: 'enable' | 'disable'
}
/** POST /api/admin/sources/batch 的响应（前端命名） */
export interface SourceBatchResult {
  updated: number
}
/** POST /api/admin/sources/:id/test 的响应（前端命名） */
export interface SourceTestResult {
  ok: boolean
  http_status: number | null
  kind: string | null
  note: string
  ms: number
}
/** PATCH /api/admin/sources/:id 的请求体（契约 §2.3） */
export interface SourcePatch {
  target_url?: string
  priority?: string
  check_interval_hours?: number
  monitor_scope?: string
  strategies?: SourceStrategy[]
}
/** POST /api/admin/sources 的请求体（契约 §2.3） */
export interface SourceCreate {
  name: string
  category: string
  adapter: string
  target_url?: string
  product?: string
  priority?: string
  monitor_scope?: string
}

// ---------------------------------------------------------------------------
// §2.4 运行控制
// ---------------------------------------------------------------------------

/** POST /api/admin/runs 的请求体（契约 §2.4） */
export interface StartRunRequest {
  send_mail?: boolean
}
/** POST /api/admin/runs 的响应（前端命名） */
export interface StartRunResult {
  run_id: string
}
/** POST /api/admin/runs/:id/cancel 的响应（前端命名） */
export interface CancelRunResult {
  ok: boolean
}
export interface ToolCallView {
  id: string
  tool: string
  target: string | null
  status: string
  progress: boolean
  duration_ms: number | null
  bytes: number | null
  error_category: string | null
  created_at: string
}
export interface LlmCallView {
  id: string
  provider: string
  model: string
  request_id: string | null
  status: string
  prompt_tokens: number | null
  completion_tokens: number | null
  reasoning_tokens: number | null
  cached_tokens: number | null
  duration_ms: number | null
  error: string | null
  created_at: string
}
export interface InterventionView {
  id: string
  level: number
  reason: string
  evidence: string
  created_at: string
}
export interface RecoveryView {
  id: string
  category: string
  url: string | null
  strategy: string
  recovered: boolean
  note: string | null
  created_at: string
}
/** GET /api/admin/tasks/:id/log 的响应（前端命名） */
export interface TaskLog {
  tool_calls: ToolCallView[]
  llm_calls: LlmCallView[]
  interventions: InterventionView[]
  recovery_attempts: RecoveryView[]
}

// ---------------------------------------------------------------------------
// §2.5 配置变更与审计
// ---------------------------------------------------------------------------

export interface ConfigChange {
  id: string
  target_type: string
  target_id: string
  field: string
  old_value: string | null
  new_value: string
  reason: string
  status: string
  test_result: string | null
  proposed_by: string
  created_at: string
  applied_at: string | null
}
export interface AuditEntry {
  id: string
  actor: string
  action: string
  target: string | null
  detail: string | null
  ip: string | null
  created_at: string
}
