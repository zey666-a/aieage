/**
 * 契约（docs/design/06-api-contract.md）中每个接口对应一个函数。
 * 路径、方法、请求体与响应类型均按契约实现，不新增契约之外的字段。
 */
import { apiGet, apiSend } from './client'
import type {
  ActivityStatus,
  AdminSession,
  AdminSource,
  AuditEntry,
  CancelRunResult,
  ConfigChange,
  Delivery,
  Grade,
  HealthStatus,
  MailSettings,
  MailTestResult,
  OfferDetail,
  OfferFilter,
  OfferView,
  Page,
  PublicStatus,
  Recipient,
  ReportDetail,
  ReportSummary,
  ResendResult,
  RunDetail,
  RunProgress,
  RunSummary,
  SourceBatchRequest,
  SourceBatchResult,
  SourceCreate,
  SourceImportResult,
  SourcePatch,
  SourceSummary,
  SourcesSummary,
  SourceTestResult,
  SourceValidateRequest,
  SourceValidateResult,
  StartRunRequest,
  StartRunResult,
  TaskLog,
} from './types'

// ---------------------------------------------------------------------------
// 参数类型（契约 §0：page 从 1 起；page_size 默认 50，最大 200）
// ---------------------------------------------------------------------------

type PageParams = { page?: number; page_size?: number }
export type RunListParams = PageParams
export type ReportListParams = PageParams
export type OfferListParams = PageParams & {
  filter?: OfferFilter
  category?: string
  grade?: Grade
  status?: ActivityStatus
  q?: string
}
export type SourceListParams = PageParams & {
  category?: string
  lifecycle?: string
  q?: string
}
export type DeliveryListParams = PageParams & {
  report_id?: string
}
export type AuditListParams = PageParams

/** SSE 实时事件端点（EventSource 直接使用） */
export const EVENTS_PATH = '/api/public/events'

function id(value: string): string {
  return encodeURIComponent(value)
}

// ---------------------------------------------------------------------------
// §1 公开接口（无需登录）
// ---------------------------------------------------------------------------

/** §1.1 系统状态 */
export function getPublicStatus(signal?: AbortSignal): Promise<PublicStatus> {
  return apiGet<PublicStatus>('/api/public/status', undefined, signal)
}

/** §1.2 当前运行进度（没有活动/最近运行时为 null） */
export function getCurrentRun(signal?: AbortSignal): Promise<RunProgress | null> {
  return apiGet<RunProgress | null>('/api/public/runs/current', undefined, signal)
}
/** §1.2 运行列表（分页） */
export function listRuns(params: RunListParams = {}): Promise<Page<RunSummary>> {
  return apiGet<Page<RunSummary>>('/api/public/runs', params)
}
/** §1.2 运行详情 */
export function getRun(runId: string, signal?: AbortSignal): Promise<RunDetail> {
  return apiGet<RunDetail>(`/api/public/runs/${id(runId)}`, undefined, signal)
}

/** §1.4 简报列表（分页） */
export function listReports(params: ReportListParams = {}): Promise<Page<ReportSummary>> {
  return apiGet<Page<ReportSummary>>('/api/public/reports', params)
}
/** §1.4 最新已发布报告（没有时为 null） */
export function getCurrentReport(signal?: AbortSignal): Promise<ReportDetail | null> {
  return apiGet<ReportDetail | null>('/api/public/reports/current', undefined, signal)
}
/** §1.4 简报详情（:id 可为报告 ID 或 report_date） */
export function getReport(reportIdOrDate: string, signal?: AbortSignal): Promise<ReportDetail> {
  return apiGet<ReportDetail>(`/api/public/reports/${id(reportIdOrDate)}`, undefined, signal)
}

/** §1.5 福利列表（当前有效状态；不含已结束，除非 status=ended） */
export function listOffers(params: OfferListParams = {}): Promise<Page<OfferView>> {
  return apiGet<Page<OfferView>>('/api/public/offers', params)
}
/** §1.5 福利详情 */
export function getOffer(offerId: string, signal?: AbortSignal): Promise<OfferDetail> {
  return apiGet<OfferDetail>(`/api/public/offers/${id(offerId)}`, undefined, signal)
}

/** §1.6 来源（脱敏只读，分页） */
export function listSources(params: SourceListParams = {}): Promise<Page<SourceSummary>> {
  return apiGet<Page<SourceSummary>>('/api/public/sources', params)
}
/** §1.6 来源汇总 */
export function getSourceSummary(signal?: AbortSignal): Promise<SourcesSummary> {
  return apiGet<SourcesSummary>('/api/public/sources/summary', undefined, signal)
}

/** §1.7 健康检查 */
export function getHealth(signal?: AbortSignal): Promise<HealthStatus> {
  return apiGet<HealthStatus>('/api/public/health', undefined, signal)
}

// ---------------------------------------------------------------------------
// §2 管理接口（口令会话）
// ---------------------------------------------------------------------------

/** §2.1 登录：204 + Set-Cookie；401 口令错误；429 locked；503 admin_auth_not_configured */
export function adminLogin(password: string): Promise<void> {
  return apiSend<void>('/api/admin/login', { method: 'POST', body: { password } })
}
/** §2.1 会话状态与 CSRF 令牌 */
export function getAdminSession(): Promise<AdminSession> {
  return apiGet<AdminSession>('/api/admin/session')
}
/** §2.1 退出（需要 CSRF） */
export function adminLogout(csrfToken: string | null): Promise<void> {
  return apiSend<void>('/api/admin/logout', { method: 'POST', csrfToken })
}

/** §2.2 邮件设置 */
export function getMailSettings(signal?: AbortSignal): Promise<MailSettings> {
  return apiGet<MailSettings>('/api/admin/mail/settings', undefined, signal)
}
export function updateMailSettings(csrfToken: string | null, body: { email_enabled: boolean }): Promise<MailSettings> {
  return apiSend<MailSettings>('/api/admin/mail/settings', { method: 'PUT', body, csrfToken })
}
export function addRecipient(csrfToken: string | null, body: { email: string; enabled?: boolean }): Promise<Recipient> {
  return apiSend<Recipient>('/api/admin/mail/recipients', { method: 'POST', body, csrfToken })
}
export function updateRecipient(csrfToken: string | null, recipientId: string, body: { email?: string; enabled?: boolean }): Promise<Recipient> {
  return apiSend<Recipient>(`/api/admin/mail/recipients/${id(recipientId)}`, { method: 'PATCH', body, csrfToken })
}
export function deleteRecipient(csrfToken: string | null, recipientId: string): Promise<void> {
  return apiSend<void>(`/api/admin/mail/recipients/${id(recipientId)}`, { method: 'DELETE', csrfToken })
}
export function sendTestMail(csrfToken: string | null, to?: string): Promise<MailTestResult> {
  return apiSend<MailTestResult>('/api/admin/mail/test', { method: 'POST', body: to === undefined ? {} : { to }, csrfToken })
}
export function listDeliveries(params: DeliveryListParams = {}, signal?: AbortSignal): Promise<Page<Delivery>> {
  return apiGet<Page<Delivery>>('/api/admin/mail/deliveries', params, signal)
}
export function resendReport(csrfToken: string | null, reportId: string, body: { recipient_ids?: string[] } = {}): Promise<ResendResult> {
  return apiSend<ResendResult>(`/api/admin/reports/${id(reportId)}/resend`, { method: 'POST', body, csrfToken })
}

/** §2.3 来源管理 */
export function listAdminSources(signal?: AbortSignal): Promise<AdminSource[]> {
  return apiGet<AdminSource[]>('/api/admin/sources', undefined, signal)
}
export function importSources(csrfToken: string | null, body: { format: 'seed' | 'json' | 'csv'; content?: string }): Promise<SourceImportResult> {
  return apiSend<SourceImportResult>('/api/admin/sources/import', { method: 'POST', body, csrfToken })
}
export function validateSources(csrfToken: string | null, body: SourceValidateRequest): Promise<SourceValidateResult> {
  return apiSend<SourceValidateResult>('/api/admin/sources/validate', { method: 'POST', body, csrfToken })
}
export function setSourceEnabled(csrfToken: string | null, sourceId: string, enabled: boolean): Promise<AdminSource> {
  return apiSend<AdminSource>(`/api/admin/sources/${id(sourceId)}/enable`, { method: 'POST', body: { enabled }, csrfToken })
}
export function batchSources(csrfToken: string | null, body: SourceBatchRequest): Promise<SourceBatchResult> {
  return apiSend<SourceBatchResult>('/api/admin/sources/batch', { method: 'POST', body, csrfToken })
}
export function testSource(csrfToken: string | null, sourceId: string): Promise<SourceTestResult> {
  return apiSend<SourceTestResult>(`/api/admin/sources/${id(sourceId)}/test`, { method: 'POST', csrfToken })
}
export function updateSource(csrfToken: string | null, sourceId: string, body: SourcePatch): Promise<AdminSource> {
  return apiSend<AdminSource>(`/api/admin/sources/${id(sourceId)}`, { method: 'PATCH', body, csrfToken })
}
export function createSource(csrfToken: string | null, body: SourceCreate): Promise<AdminSource> {
  return apiSend<AdminSource>('/api/admin/sources', { method: 'POST', body, csrfToken })
}

/** §2.4 运行控制 */
export function startRun(csrfToken: string | null, body: StartRunRequest): Promise<StartRunResult> {
  return apiSend<StartRunResult>('/api/admin/runs', { method: 'POST', body, csrfToken })
}
export function cancelRun(csrfToken: string | null, runId: string): Promise<CancelRunResult> {
  return apiSend<CancelRunResult>(`/api/admin/runs/${id(runId)}/cancel`, { method: 'POST', csrfToken })
}
export function getTaskLog(taskId: string, signal?: AbortSignal): Promise<TaskLog> {
  return apiGet<TaskLog>(`/api/admin/tasks/${id(taskId)}/log`, undefined, signal)
}

/** §2.5 配置变更与审计 */
export function listConfigChanges(signal?: AbortSignal): Promise<ConfigChange[]> {
  return apiGet<ConfigChange[]>('/api/admin/config-changes', undefined, signal)
}
export function approveConfigChange(csrfToken: string | null, changeId: string): Promise<ConfigChange> {
  return apiSend<ConfigChange>(`/api/admin/config-changes/${id(changeId)}/approve`, { method: 'POST', csrfToken })
}
export function rollbackConfigChange(csrfToken: string | null, changeId: string): Promise<ConfigChange> {
  return apiSend<ConfigChange>(`/api/admin/config-changes/${id(changeId)}/rollback`, { method: 'POST', csrfToken })
}
export function listAudit(params: AuditListParams = {}, signal?: AbortSignal): Promise<Page<AuditEntry>> {
  return apiGet<Page<AuditEntry>>('/api/admin/audit', params, signal)
}
