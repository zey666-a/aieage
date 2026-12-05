/**
 * 展示文案字典。契约中的枚举/字符串值（任务状态、运行阶段、生命周期……）映射为中文标签；
 * 字典中没有的值原样显示（后端新增取值时不丢信息）。
 * 字段名（offers / evidence / conflicts / versions 中的 field）同样映射为中文。
 */
import type { ActivityStatus, Consistency, Grade, MailStatus, OfferLink, RunPhase, RunType } from '../api/types'

export type BadgeTone = 'neutral' | 'success' | 'warning' | 'danger' | 'info' | 'muted' | 'orange' | 'accent'

function lookup(map: Readonly<Record<string, string>>, key: string | null | undefined): string {
  if (!key) return ''
  return map[key] ?? key
}

// ——— 运行 ———
export const RUN_TYPE_LABELS: Record<RunType, string> = {
  daily: '每日运行',
  manual: '手动运行',
  validate: '来源验证',
  smoke: '冒烟测试',
}
export const RUN_PHASE_LABELS: Record<RunPhase, string> = {
  preparing: '准备中',
  collecting: '采集中',
  reviewing: '审查中',
  reporting: '生成简报',
  delivering: '投递邮件',
  completed: '已完成',
  failed: '已失败',
  cancelled: '已中断',
}
export const RUN_PHASE_TONE: Record<RunPhase, BadgeTone> = {
  preparing: 'neutral',
  collecting: 'info',
  reviewing: 'info',
  reporting: 'info',
  delivering: 'info',
  completed: 'success',
  failed: 'danger',
  cancelled: 'orange',
}
export const RUN_STATUS_LABELS: Readonly<Record<string, string>> = {
  active: '进行中',
  completed: '已完成',
  failed: '已失败',
  cancelled: '已中断',
}
export const RUN_STATUS_TONE: Readonly<Record<string, BadgeTone>> = {
  active: 'info',
  completed: 'success',
  failed: 'danger',
  cancelled: 'orange',
}

// ——— 任务 / Agent ———
export const TASK_KIND_LABELS: Readonly<Record<string, string>> = {
  source_base: '基础来源',
  recovery: '异常恢复',
  explore: '延伸探索',
  verify: '福利核验',
  recheck: '状态复查',
  review: '质量审查',
  source_validate: '来源验证',
}
/** 任务终态（含三种 completed）；其它均为进行中 */
export const TERMINAL_TASK_STATUSES: ReadonlySet<string> = new Set([
  'completed_with_offers',
  'completed_without_offers',
  'completed_via_alternative',
  'partial',
  'failed',
  'terminated',
  'deferred',
])
export const TASK_STATUS_LABELS: Readonly<Record<string, string>> = {
  queued: '排队中',
  running: '运行中',
  waiting: '等待中',
  recovering: '恢复中',
  verifying: '核验中',
  reviewing: '审查中',
  completed_with_offers: '完成 · 发现福利',
  completed_without_offers: '完成 · 无福利',
  completed_via_alternative: '经替代渠道完成',
  partial: '部分完成',
  failed: '失败',
  terminated: '已终止',
  deferred: '延期',
}
/** 任务/运行状态徽章：中性色调；失败红色、终止橙色、延期灰色 */
export const TASK_STATUS_TONE: Readonly<Record<string, BadgeTone>> = {
  queued: 'muted',
  running: 'info',
  waiting: 'neutral',
  recovering: 'warning',
  verifying: 'neutral',
  reviewing: 'neutral',
  completed_with_offers: 'success',
  completed_without_offers: 'neutral',
  completed_via_alternative: 'success',
  partial: 'warning',
  failed: 'danger',
  terminated: 'orange',
  deferred: 'muted',
}

export function taskStatusLabel(status: string | null | undefined): string {
  return lookup(TASK_STATUS_LABELS, status) || '未知'
}
export function taskStatusTone(status: string | null | undefined): BadgeTone {
  if (!status) return 'muted'
  return TASK_STATUS_TONE[status] ?? 'neutral'
}
export function isTerminalStatus(status: string | null | undefined): boolean {
  return status !== null && status !== undefined && TERMINAL_TASK_STATUSES.has(status)
}

// ——— 来源 ———
export const LIFECYCLE_LABELS: Readonly<Record<string, string>> = {
  candidate: '候选',
  validating: '验证中',
  ready: '已就绪',
  unavailable: '不可用',
  enabled: '已启用',
  disabled: '已禁用',
  degraded: '已降级',
  cooling: '冷却中',
  retired: '已退役',
}
export const LIFECYCLE_TONE: Readonly<Record<string, BadgeTone>> = {
  candidate: 'muted',
  validating: 'info',
  ready: 'neutral',
  unavailable: 'danger',
  enabled: 'success',
  disabled: 'muted',
  degraded: 'warning',
  cooling: 'warning',
  retired: 'muted',
}
export const HEALTH_LABELS: Readonly<Record<string, string>> = {
  ok: '正常',
  degraded: '降级',
  cooling: '冷却中',
  down: '故障',
  unknown: '未知',
}
export const HEALTH_TONE: Readonly<Record<string, BadgeTone>> = {
  ok: 'success',
  degraded: 'warning',
  cooling: 'warning',
  down: 'danger',
  unknown: 'muted',
}
export const SOURCE_LIFECYCLE_OPTIONS: ReadonlyArray<{ value: string; label: string }> = [
  { value: 'candidate', label: '候选' },
  { value: 'validating', label: '验证中' },
  { value: 'ready', label: '已就绪' },
  { value: 'enabled', label: '已启用' },
  { value: 'disabled', label: '已禁用' },
  { value: 'degraded', label: '已降级' },
  { value: 'cooling', label: '冷却中' },
  { value: 'unavailable', label: '不可用' },
  { value: 'retired', label: '已退役' },
]

// ——— 福利 ———
export const GRADE_LABELS: Record<Grade, string> = {
  S: '官方 + 独立印证',
  A: '官方确认',
  B: '多源独立一致',
  C: '单一来源',
  D: '存在未解决冲突',
}
export const GRADE_DESCRIPTIONS: Record<Grade, string> = {
  S: '有官方证据，且有至少一个独立非官方来源支持关键字段，无未解决冲突',
  A: '有官方证据（无独立来源支持）',
  B: '无官方证据，但至少两个相互独立的非官方来源关键字段一致',
  C: '仅一个非官方来源，或关键证据不足',
  D: '关键字段存在未解决冲突',
}
export const ACTIVITY_STATUS_LABELS: Record<ActivityStatus, string> = {
  active: '有效',
  expiring: '即将过期',
  ended: '已结束',
  unknown: '状态未知',
}
/** 活动状态颜色：有效绿色、即将过期琥珀、已结束灰色、未知灰色 */
export const ACTIVITY_STATUS_TONE: Record<ActivityStatus, BadgeTone> = {
  active: 'success',
  expiring: 'warning',
  ended: 'muted',
  unknown: 'muted',
}
export const CONSISTENCY_LABELS: Record<Consistency, string> = {
  consistent: '一致',
  partial: '部分一致',
  conflict: '冲突',
  unverified: '未验证',
}
export const CONSISTENCY_TONE: Record<Consistency, BadgeTone> = {
  consistent: 'success',
  partial: 'warning',
  conflict: 'danger',
  unverified: 'muted',
}
export const LINK_KIND_LABELS: Record<OfferLink['kind'], string> = {
  claim: '领取',
  official: '官方公告',
  source: '原始来源',
}
export const LINK_STATUS_LABELS: Record<OfferLink['status'], string> = {
  checked_ok: '已检查可用',
  blocked: '访问受限',
  unreachable: '无法访问',
  unchecked: '未检查',
}
/** 链接三分类（互不冒充）的说明 */
export const LINK_KIND_NOTES: Record<OfferLink['kind'], string> = {
  claim: '直接领取 / 使用入口（仅知道产品首页时标注为官网，不代表直达领取页）',
  official: '官方公告原文',
  source: '各原始线索来源（聚合站、社区、媒体等）',
}

// ——— 证据 ———
export const EVIDENCE_KIND_LABELS: Readonly<Record<string, string>> = {
  page: '网页',
  feed: '订阅源',
  apijson: '接口 JSON',
  searchsnippet: '搜索摘要',
  browserrender: '浏览器渲染页',
  imageanalysis: '图片识别',
  githubreadme: 'GitHub README',
  githubcommit: 'GitHub 提交',
  githubissue: 'GitHub Issue',
  githubrelease: 'GitHub Release',
}
export const FETCH_METHOD_LABELS: Readonly<Record<string, string>> = {
  http: 'HTTP 抓取',
  fetch_url: '网页抓取',
  read_feed: '订阅读取',
  github: 'GitHub API',
  github_api: 'GitHub API',
  web_search: '网页搜索',
  search: '搜索',
  browser: '浏览器渲染',
  render_page: '浏览器渲染',
  analyze_image: '视觉识别',
  vision: '视觉识别',
  link_ref: '页面内链接',
  typed: '手动输入地址',
}

export function evidenceKindLabel(kind: string | null | undefined): string {
  if (!kind) return '未知类型'
  return EVIDENCE_KIND_LABELS[kind.toLowerCase().replace(/_/g, '')] ?? kind
}
export function fetchMethodLabel(method: string | null | undefined): string {
  if (!method) return '未知方式'
  return FETCH_METHOD_LABELS[method.toLowerCase()] ?? method
}

// ——— 字段名 ———
export const FIELD_LABELS: Readonly<Record<string, string>> = {
  id: 'ID',
  key: '活动标识',
  version: '版本',
  product: '产品',
  product_version: '产品版本',
  category: '分类',
  benefit_type: '权益类型',
  title: '标题',
  summary: '说明',
  amount: '数量',
  unit: '单位',
  models: '适用模型',
  conditions: '适用条件',
  region: '地区',
  eligibility: '适用人群',
  requires_card: '需绑卡',
  is_paid: '需付费',
  requires_real_name: '需实名',
  requires_tasks: '需完成任务',
  claim_method: '领取方式',
  redemption_code: '兑换码',
  starts_at: '开始时间',
  ends_at: '截止时间',
  validity_after_claim: '领取后有效期',
  published_at: '原文发布时间',
  first_seen_at: '首次发现时间',
  last_verified_at: '最近验证时间',
  activity_status: '活动状态',
  grade: '验证等级',
  links: '链接',
  claim_url: '领取链接',
  official_url: '官方公告链接',
  evidence: '证据',
}

export function fieldLabel(field: string | null | undefined): string {
  if (!field) return '未知字段'
  return FIELD_LABELS[field] ?? field
}
export function fieldLabels(fields: readonly (string | null | undefined)[]): string[] {
  return fields.map(fieldLabel)
}

// ——— 邮件 ———
export const MAIL_STATUS_LABELS: Record<MailStatus, string> = {
  not_configured: '未配置',
  disabled: '已关闭',
  skipped: '已跳过',
  pending: '待发送',
  sending: '发送中',
  sent: '已发送',
  partial: '部分发送',
  failed: '失败',
  uncertain: '状态不确定',
  none: '无',
}
export const MAIL_STATUS_TONE: Record<MailStatus, BadgeTone> = {
  not_configured: 'muted',
  disabled: 'muted',
  skipped: 'muted',
  pending: 'neutral',
  sending: 'info',
  sent: 'success',
  partial: 'warning',
  failed: 'danger',
  uncertain: 'warning',
  none: 'muted',
}

// ——— 系统能力 ———
export const CAPABILITY_LABELS: Readonly<Record<string, string>> = {
  llm: '模型（LLM）',
  vision: '视觉模型',
  search: '搜索',
  github: 'GitHub',
  wechat: '微信',
  xiaohongshu: '小红书',
  smtp: '邮件（SMTP）',
  admin_auth: '管理认证',
  scheduler: '调度器',
  browser: '浏览器',
}
export const CAPABILITY_STATE_LABELS: Readonly<Record<string, string>> = {
  ok: '正常',
  not_configured: '未配置',
  invalid: '配置无效',
  disabled: '已停用',
}
export const CAPABILITY_STATE_TONE: Readonly<Record<string, BadgeTone>> = {
  ok: 'success',
  not_configured: 'muted',
  invalid: 'danger',
  disabled: 'muted',
}

// ——— 配置变更状态（词汇表未在契约中固定，按设计文档 Proposal/Testing/Applied/RolledBack/Rejected）———
export const CONFIG_STATUS_LABELS: Readonly<Record<string, string>> = {
  proposal: '待审批',
  proposed: '待审批',
  pending: '待审批',
  testing: '测试中',
  applied: '已应用',
  rolledback: '已回滚',
  rolled_back: '已回滚',
  rejected: '已拒绝',
}
export function configStatusLabel(status: string | null | undefined): string {
  return lookup(CONFIG_STATUS_LABELS, status) || '未知'
}
export function configStatusTone(status: string | null | undefined): BadgeTone {
  const s = (status ?? '').toLowerCase()
  if (s === 'applied') return 'success'
  if (s === 'testing') return 'info'
  if (s.startsWith('rolled') || s === 'rejected') return 'muted'
  return 'warning'
}
