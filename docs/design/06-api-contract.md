# 06 Web API 契约（前后端共用）

> 后端 `radar-web` 严格按本文实现；前端 `web/` 严格按本文调用。字段一律 `snake_case`。时间一律 ISO 8601 UTC 字符串（前端按浏览器时区或 `APP_TIMEZONE` 展示）。所有来自外部网页的文本都是不可信数据：前端只用文本插值渲染，**禁止**对它们使用 `v-html`。

## 0. 通用约定

- 成功：直接返回 JSON 对象（`200`）或 `204`（无内容）。
- 失败：`{ "error": { "code": string, "message": string, "details"?: object } }`。HTTP 状态：`400 validation_failed`、`401 unauthorized`、`403 forbidden | csrf_failed`、`404 not_found`、`409 conflict | run_active`、`422 llm_not_configured`、`429 rate_limited | locked`、`503 admin_auth_not_configured`、`500 internal`。
- 管理接口：需要登录会话 Cookie（`HttpOnly`），所有非 GET 请求必须带请求头 `X-CSRF-Token: <csrf_token>`（值来自 `GET /api/admin/session`）。
- 公开接口限速（默认 120 次/分钟/IP）。公开响应中**永不**出现收件邮箱、密钥、会话信息。
- 分页参数：`page`（从 1 起）、`page_size`（默认 50，最大 200）→ `{ items, total, page, page_size }`。

## 1. 公开接口（无需登录）

### 1.1 系统状态 `GET /api/public/status`

```ts
interface Capability { state: 'ok' | 'not_configured' | 'invalid' | 'disabled'; note: string | null }
interface PublicStatus {
  app: { name: string; version: string; env: string; timezone: string; started_at: string; uptime_seconds: number };
  capabilities: Record<string, Capability>; // 键：llm, vision, search, github, wechat, xiaohongshu, smtp, admin_auth, scheduler, browser
  scheduler: { enabled: boolean; collection_cron: string; report_cron: string; next_collection_at: string | null; next_report_at: string | null };
  active_run_id: string | null;
  latest_report_id: string | null;
}
```

### 1.2 运行进度

`GET /api/public/runs/current` → `RunProgress | null`（没有活动/最近运行时为 `null`）
`GET /api/public/runs?page=&page_size=` → 分页的 `RunSummary`
`GET /api/public/runs/:id` → `RunDetail`

```ts
type RunType = 'daily' | 'manual' | 'validate' | 'smoke';
type RunPhase = 'preparing' | 'collecting' | 'reviewing' | 'reporting' | 'delivering' | 'completed' | 'failed' | 'cancelled';
type RunStatus = 'active' | 'completed' | 'failed' | 'cancelled';

interface BaseStats {
  total: number;            // 冻结分母 N（N=0 时 progress=0 且 note 标注）
  terminal: number;         // 已进入终态的基础任务数 T
  progress: number;         // T/N，0..1
  queued: number; running: number; waiting: number; recovering: number; reviewing: number;
  with_offers: number;      // CompletedWithOffers
  without_offers: number;   // CompletedWithoutOffers
  via_alternative: number;  // CompletedViaAlternative
  partial: number; failed: number; terminated: number; deferred: number;
  attempted: number;        // 实际发起过工具调用的基础任务数
  coverage_rate: number | null;      // 原始成功检查数 / N
  alternative_rate: number | null;   // 替代覆盖 / N
  not_due: number; disabled: number; pending_verification: number; candidates: number;
}
interface DerivedStats { total: number; terminal: number; by_kind: Record<string, { total: number; terminal: number }>; budget_deferred: number }
interface UsageStats { llm_calls: number; prompt_tokens: number | null; completion_tokens: number | null; calls_without_usage: number; search_calls: number; http_calls: number; browser_calls: number }
interface AnomalyStats { interventions: number; recovery_attempts: number; recovery_succeeded: number; terminated: number }
interface AgentView {
  task_id: string; kind: string;            // source_base | recovery | explore | verify | recheck | review | source_validate
  source_id: string | null; name: string;
  status: string;                           // queued | running | waiting | recovering | verifying | reviewing | completed_with_offers | completed_without_offers | completed_via_alternative | partial | failed | terminated | deferred
  action: string | null;                    // 最近一次动作的简短描述（由结构化事件生成）
  started_at: string | null; elapsed_seconds: number | null; last_update_at: string | null;
  steps: number; clues: number; candidates: number;
}
interface RunProgress {
  run: { id: string; type: RunType; report_date: string; phase: RunPhase; status: RunStatus; started_at: string; finished_at: string | null; elapsed_seconds: number; collect_deadline: string | null; report_id: string | null; is_partial: boolean | null } | null;
  base: BaseStats; derived: DerivedStats;
  provisional: { offers: number; clues: number; verifications_pending: number };
  usage: UsageStats; anomalies: AnomalyStats; agents: AgentView[];
  updated_at: string;
}
interface RunSummary { id: string; type: RunType; report_date: string; phase: RunPhase; status: RunStatus; started_at: string; finished_at: string | null; base_total: number; base_terminal: number; with_offers: number; via_alternative: number; failed: number; terminated: number; deferred: number; report_id: string | null; is_partial: boolean | null }
type MailStatus = 'not_configured' | 'disabled' | 'skipped' | 'pending' | 'sending' | 'sent' | 'partial' | 'failed' | 'uncertain' | 'none';
interface MailStatusView { status: MailStatus; scheduled_at: string | null; last_attempt_at: string | null; note: string | null }  // 不含地址与数量
interface AnomalyView { id: string; source_id: string | null; source_name: string | null; category: string; url: string | null; message: string; attempts: number; recovered: boolean; outcome: string; task_status: string; at: string }
interface RunDetail extends RunSummary {
  base: BaseStats; derived: DerivedStats; usage: UsageStats; anomalies: AnomalyStats;
  anomaly_list: AnomalyView[];       // 故障与处理过程，位于运行详情下部
  gaps: string[];                    // 覆盖缺口说明
  mail: MailStatusView;
  stages: { collect_started_at: string | null; collect_finished_at: string | null; review_started_at: string | null; report_generated_at: string | null };
}
```

### 1.3 实时事件（SSE）`GET /api/public/events`

- `event: progress`，data 为 `RunProgress`（运行态变化、任务状态变化、计数变化时推送，节流 ≥ 1 秒）
- `event: report`，data 为 `ReportSummary`（报告发布时）
- `event: status`，data 为 `PublicStatus`（能力/调度变化时）
- 注释行 `: ping` 每 15 秒一次。连接断开由前端重连并重新拉取 `GET /api/public/runs/current`。
- 前端降级：SSE 不可用时每 5 秒轮询 `GET /api/public/runs/current`；两者都失败时显示"更新时间 + 可能滞后"的提示，不得显示模拟进度。

### 1.4 简报

`GET /api/public/reports?page=&page_size=` → 分页的 `ReportSummary`
`GET /api/public/reports/current` → `ReportDetail | null`（最新已发布报告）
`GET /api/public/reports/:id` → `ReportDetail`（`:id` 可为报告 ID 或 `report_date`）

```ts
interface SourceStats { candidates: number; enabled: number; due: number; attempted: number; original_success: number; via_alternative: number; partial: number; failed: number; terminated: number; deferred: number; not_due: number; disabled: number; pending_verification: number }
interface ReportStats {
  sources: SourceStats; coverage_rate: number | null; alternative_rate: number | null;
  agents: { base_logical: number; derived_tasks: number; by_kind: Record<string, { total: number; terminal: number }>; executed_instances: number; worker_peak: number };
  offers: { new: number; updated: number; confirmed: number; unverified: number; conflicts: number; deduped: number; from_exploration: number; new_candidate_sources: number };
  verification: { performed: number; official_confirmed: number; independent_cross: number; no_official_found: number };
  llm: { calls: number; by_model: Record<string, { calls: number; prompt_tokens: number; completion_tokens: number }>; prompt_tokens: number | null; completion_tokens: number | null; cached_tokens: number | null; reasoning_tokens: number | null; calls_without_usage: number; failed_calls: number; cost_usd: number | null; cost_note: string | null };
  tools: { http_calls: number; search_calls: number; browser_calls: number; recovery_attempts: number; interventions: number; terminated: number; run_seconds: number | null };
}
interface ReportSummary { id: string; run_id: string; report_date: string; version: number; generated_at: string; data_cutoff: string; published_at: string; is_partial: boolean; counts: { key: number; new_changed: number; expiring: number; unverified: number }; stats: ReportStats }
interface ReportDetail extends ReportSummary {
  supersedes_id: string | null; web_url: string | null; digest: string | null; gaps: string[];
  sections: { key: OfferView[]; new_changed: OfferView[]; expiring: OfferView[]; unverified: OfferView[] };  // 顺序固定：福利优先，统计其次，异常最后
  anomaly_list: AnomalyView[];
}
```

### 1.5 福利

`GET /api/public/offers?filter=all|new|changed|expiring|unverified&category=&grade=&status=&q=&page=&page_size=` → 分页的 `OfferView`（当前有效状态；不含已结束，除非 `status=ended`）
`GET /api/public/offers/:id` → `OfferDetail`

```ts
type Grade = 'S' | 'A' | 'B' | 'C' | 'D';
type ActivityStatus = 'active' | 'expiring' | 'ended' | 'unknown';
interface OfferLink { kind: 'claim' | 'official' | 'source'; url: string; label: string | null; source_id: string | null; source_name: string | null; is_official: boolean; requires_login: boolean | null; status: 'checked_ok' | 'blocked' | 'unreachable' | 'unchecked'; note: string | null }
interface OfferView {
  id: string; key: string; version: number; product: string; product_version: string | null; category: string | null; benefit_type: string;
  title: string; summary: string; amount: number | null; unit: string | null; models: string[];
  conditions: string | null; region: string | null; eligibility: string | null;
  requires_card: boolean | null; is_paid: boolean | null; requires_real_name: boolean | null; requires_tasks: string | null;
  claim_method: string | null; redemption_code: string | null;
  starts_at: string | null; ends_at: string | null; validity_after_claim: string | null;
  published_at: string | null; first_seen_at: string; last_verified_at: string | null;
  activity_status: ActivityStatus; grade: Grade; grade_reason: string;
  flags: { is_new: boolean; is_changed: boolean; is_expiring: boolean; newly_confirmed: boolean };
  links: OfferLink[]; unknown_fields: string[];
  evidence_count: number; independent_sources: number; has_official: boolean; conflicts_count: number;
  changed_fields: string[];   // is_changed 时的实质变更字段
}
type Consistency = 'consistent' | 'partial' | 'conflict' | 'unverified';
interface EvidenceView {
  id: string; url: string; final_url: string | null; source_id: string | null; source_name: string | null;
  fetch_method: string; fetched_at: string; title: string | null; author: string | null; published_at: string | null;
  excerpt: string; kind: string; is_fulltext: boolean; is_search_snippet: boolean; restricted: boolean;
  is_official: boolean; official_basis: string | null;
  independence_group: string; is_independent: boolean;
  consistency: Consistency; participates_in_verification: boolean;
  supports: string[]; conflicts: string[]; cites: string[]; verified_at: string | null;
}
interface FieldConflictView { field: string; official_value: string | null; other_values: { value: string; evidence_ids: string[] }[]; resolution: 'resolved_by_official' | 'unresolved'; note: string | null }
interface OfferVersionView { version: number; changed_at: string; reason: string | null; changes: { field: string; old: string | null; new: string | null }[] }
interface OfferDetail extends OfferView { evidence: EvidenceView[]; conflicts: FieldConflictView[]; versions: OfferVersionView[]; report_dates: string[]; current_note: string | null }
```

`current_note`：从历史简报进入且活动状态已变化时提示（如"该活动当前已结束"），不改写历史快照。

### 1.6 来源（脱敏只读）`GET /api/public/sources?category=&lifecycle=&q=&page=&page_size=`

```ts
interface SourceSummary {
  id: string; name: string; category: string; region: string | null; priority: string;
  lifecycle: string;      // candidate | validating | ready | unavailable | enabled | disabled | degraded | cooling | retired
  health: string;         // ok | degraded | cooling | down | unknown
  enabled: boolean; verification_status: string; verification_note: string | null;
  check_interval_hours: number; last_success_at: string | null; last_failure_at: string | null; last_error_category: string | null;
  product: string | null; host: string | null;   // 仅主机名，不含路径/查询；账号类来源为 null
  is_account_target: boolean;
}
```

`GET /api/public/sources/summary` → `{ by_category: Record<string, { total: number; enabled: number; ready: number; candidates: number; unavailable: number }>, totals: { candidates: number; enabled: number; ready: number; due_today: number; verified_usable: number } }`

### 1.7 健康检查 `GET /api/public/health` → `{ ok: boolean, version: string, db_ok: boolean, uptime_seconds: number }`

## 2. 管理接口（口令会话）

### 2.1 会话
- `POST /api/admin/login` body `{ password: string }` → `204` + `Set-Cookie`；口令错误 `401 unauthorized`；连续失败锁定 `429 locked`；认证未配置 `503 admin_auth_not_configured`。
- `GET /api/admin/session` → `{ authenticated: boolean, expires_at: string | null, csrf_token: string | null }`（未登录时 `authenticated:false`，其余 `null`；不泄露任何邮箱信息）。
- `POST /api/admin/logout`（CSRF）→ `204`。

### 2.2 邮件设置
- `GET /api/admin/mail/settings` → `{ email_enabled: boolean, initialized: boolean, items: Recipient[] }`
- `PUT /api/admin/mail/settings` body `{ email_enabled: boolean }` → 同上
- `POST /api/admin/mail/recipients` body `{ email: string, enabled?: boolean }` → `Recipient`（校验格式、去重）
- `PATCH /api/admin/mail/recipients/:id` body `{ email?: string, enabled?: boolean }` → `Recipient`
- `DELETE /api/admin/mail/recipients/:id` → `204`
- `POST /api/admin/mail/test` body `{ to?: string }` → `{ status: MailStatus, message: string, delivery_id: string | null }`（发送明确的测试消息，不触发采集；`to` 缺省发给全部启用收件人）
- `GET /api/admin/mail/deliveries?report_id=&page=&page_size=` → 分页的 `Delivery`
- `POST /api/admin/reports/:id/resend` body `{ recipient_ids?: string[] }` → `{ created: number }`

```ts
interface Recipient { id: string; email: string; enabled: boolean; created_at: string; updated_at: string }
interface Delivery { id: string; report_id: string; recipient_email: string; status: MailStatus; attempts: number; last_error: string | null; next_attempt_at: string | null; sent_at: string | null; created_at: string }
```

### 2.3 来源管理
- `GET /api/admin/sources` → `AdminSource[]`（完整配置，不含任何密钥——系统不保存来源密钥）
- `POST /api/admin/sources/import` body `{ format: 'seed' | 'json' | 'csv', content?: string }` → `{ inserted: number; updated: number; skipped: number }`（`seed` = 导入内置 300 候选；幂等，不覆盖用户修改）
- `POST /api/admin/sources/validate` body `{ ids?: string[], mode: 'program' | 'agent' }` → `{ run_id: string }`（创建 validate 运行）
- `POST /api/admin/sources/:id/enable` body `{ enabled: boolean }` → `AdminSource`
- `POST /api/admin/sources/batch` body `{ ids: string[] | 'all_ready', action: 'enable' | 'disable' }` → `{ updated: number }`
- `POST /api/admin/sources/:id/test` → `{ ok: boolean; http_status: number | null; kind: string | null; note: string; ms: number }`
- `PATCH /api/admin/sources/:id` body `{ target_url?, priority?, check_interval_hours?, monitor_scope?, strategies? }` → `AdminSource`（生成新配置版本）
- `POST /api/admin/sources` body `{ name, category, adapter, target_url?, product?, priority?, monitor_scope? }` → `AdminSource`

```ts
interface SourceStrategy { kind: string; url: string | null; enabled: boolean; note: string | null }
interface AdminSource extends SourceSummary { target_url: string | null; account_handle: string | null; adapter: string; monitor_scope: string | null; official_domains: string[]; strategies: SourceStrategy[]; config_version: number; user_modified: boolean; consecutive_failures: number; next_due_at: string | null; created_at: string; updated_at: string }
```

### 2.4 运行控制
- `POST /api/admin/runs` body `{ send_mail?: boolean }` → `{ run_id: string }`（`409 run_active`、`422 llm_not_configured`）
- `POST /api/admin/runs/:id/cancel` → `{ ok: boolean }`
- `GET /api/admin/tasks/:id/log` → `{ tool_calls: ToolCallView[]; llm_calls: LlmCallView[]; interventions: InterventionView[]; recovery_attempts: RecoveryView[] }`

```ts
interface ToolCallView { id: string; tool: string; target: string | null; status: string; progress: boolean; duration_ms: number | null; bytes: number | null; error_category: string | null; created_at: string }
interface LlmCallView { id: string; provider: string; model: string; request_id: string | null; status: string; prompt_tokens: number | null; completion_tokens: number | null; reasoning_tokens: number | null; cached_tokens: number | null; duration_ms: number | null; error: string | null; created_at: string }
interface InterventionView { id: string; level: number; reason: string; evidence: string; created_at: string }
interface RecoveryView { id: string; category: string; url: string | null; strategy: string; recovered: boolean; note: string | null; created_at: string }
```

### 2.5 配置变更与审计
- `GET /api/admin/config-changes` → `ConfigChange[]`
- `POST /api/admin/config-changes/:id/approve` → `ConfigChange`；`POST /api/admin/config-changes/:id/rollback` → `ConfigChange`
- `GET /api/admin/audit?page=&page_size=` → 分页的 `AuditEntry`

```ts
interface ConfigChange { id: string; target_type: string; target_id: string; field: string; old_value: string | null; new_value: string; reason: string; status: string; test_result: string | null; proposed_by: string; created_at: string; applied_at: string | null }
interface AuditEntry { id: string; actor: string; action: string; target: string | null; detail: string | null; ip: string | null; created_at: string }
```

## 3. 前端页面与路由（Vue Router，history 模式）

| 路由 | 页面 | 要点 |
| --- | --- | --- |
| `/` | 首页 / 今日鸡蛋 | 默认展示最新已完成简报的福利；顶部有运行中时显示简明进度条 + "查看运行详情"；分类/等级/状态/关键字/新更新筛选；福利优先于技术指标 |
| `/offers/:id` | 福利详情 | 数量、模型、条件、截止、使用方法、验证等级与理由；展开每条来源（官方性、独立性、一致性、支持/冲突字段、原文链接） |
| `/reports` | 历史简报列表 | 日期、版本、是否部分报告、各分区数量 |
| `/reports/:id` | 简报详情 | 固定顺序分区 → 统计 → 末尾异常明细；提示"历史快照，活动当前状态可能已变化"并提供到福利详情的链接 |
| `/progress` | 当前采集进度 | run 信息、基础进度 T/N、各终态计数、原来源成功率、替代覆盖、派生任务、Agent 列表（SSE/轮询，断线提示）、暂定福利、异常 |
| `/sources` | 消息源 | 脱敏只读汇总与列表；"管理入口"按钮跳到 `/admin` |
| `/admin` | 管理登录 + 来源/运行管理 | 口令登录后：来源列表（验证/导入/启停/测试）、启动/中断运行、配置变更审批、审计 |
| `/settings/mail` | 邮件设置 | 未验证只显示口令输入与说明；验证后显示收件地址、启停、测试发送、发送历史 |

前端静态文件由后端从 `WEB_DIR` 提供；`/api/*` 之外的所有路径回退到 `index.html`。
