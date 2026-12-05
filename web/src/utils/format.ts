/**
 * 日期时间（Intl）、数字、时长、URL 安全过滤等纯函数。
 * 所有时间戳均为 ISO 8601 UTC 字符串，按浏览器时区或后端下发的 APP_TIMEZONE 展示。
 */

let displayTimeZone: string | undefined
let formatter: Intl.DateTimeFormat | null = null

/** 由 PublicStatus.app.timezone 设置；非法时区名会被忽略，回退到浏览器时区 */
export function setDisplayTimeZone(tz: string | null | undefined): void {
  if (!tz || tz === displayTimeZone) return
  try {
    void new Intl.DateTimeFormat('en-US', { timeZone: tz })
    displayTimeZone = tz
  } catch {
    displayTimeZone = undefined
  }
  formatter = null
}

export function timeZoneLabel(): string {
  return displayTimeZone ?? '浏览器时区'
}

function getFormatter(): Intl.DateTimeFormat {
  if (!formatter) {
    formatter = new Intl.DateTimeFormat('en-US', {
      timeZone: displayTimeZone,
      year: 'numeric',
      month: '2-digit',
      day: '2-digit',
      hour: '2-digit',
      minute: '2-digit',
      second: '2-digit',
      hourCycle: 'h23',
    })
  }
  return formatter
}

export function parseDate(value: string | null | undefined): Date | null {
  if (typeof value !== 'string' || value.trim() === '') return null
  const d = new Date(value)
  return Number.isNaN(d.getTime()) ? null : d
}

interface DateParts {
  y: string
  mo: string
  d: string
  h: string
  mi: string
  s: string
}

function partsOf(date: Date): DateParts {
  const map: Record<string, string> = {}
  for (const part of getFormatter().formatToParts(date)) {
    if (part.type !== 'literal') map[part.type] = part.value
  }
  return {
    y: map['year'] ?? '????',
    mo: map['month'] ?? '??',
    d: map['day'] ?? '??',
    h: map['hour'] ?? '??',
    mi: map['minute'] ?? '??',
    s: map['second'] ?? '??',
  }
}

const DATE_ONLY = /^\d{4}-\d{2}-\d{2}$/

/** 2026-12-05 14:30（seconds=true 时带秒）；无效/空值显示 fallback */
export function formatDateTime(
  value: string | null | undefined,
  options: { seconds?: boolean; fallback?: string } = {},
): string {
  const d = parseDate(value)
  if (!d) return options.fallback ?? '未知'
  const p = partsOf(d)
  const time = options.seconds ? `${p.h}:${p.mi}:${p.s}` : `${p.h}:${p.mi}`
  return `${p.y}-${p.mo}-${p.d} ${time}`
}

/** 2026-12-05；纯日期字符串（如 report_date）原样返回 */
export function formatDate(value: string | null | undefined, fallback = '未知'): string {
  if (typeof value === 'string' && DATE_ONLY.test(value)) return value
  const d = parseDate(value)
  if (!d) return fallback
  const p = partsOf(d)
  return `${p.y}-${p.mo}-${p.d}`
}

/** 14:30:25 */
export function formatTime(value: string | null | undefined, fallback = '未知'): string {
  const d = parseDate(value)
  if (!d) return fallback
  const p = partsOf(d)
  return `${p.h}:${p.mi}:${p.s}`
}

/** 当前日期（显示时区）的 YYYY-MM-DD */
export function todayKey(now: number = Date.now()): string {
  return formatDate(new Date(now).toISOString())
}

const numberFormatter = new Intl.NumberFormat('zh-CN')

export function formatNumber(value: number | null | undefined, fallback = '未知'): string {
  if (typeof value !== 'number' || !Number.isFinite(value)) return fallback
  return numberFormatter.format(value)
}

/** 0..1 的比例 → 百分比；null 显示"未知"（契约中 null 表示不可得） */
export function formatPercent(ratio: number | null | undefined, fallback = '未知'): string {
  if (typeof ratio !== 'number' || !Number.isFinite(ratio)) return fallback
  const pct = Math.round(ratio * 1000) / 10
  return `${pct}%`
}

export function formatDuration(seconds: number | null | undefined, fallback = '未知'): string {
  if (typeof seconds !== 'number' || !Number.isFinite(seconds) || seconds < 0) return fallback
  const total = Math.floor(seconds)
  const s = total % 60
  const m = Math.floor(total / 60) % 60
  const h = Math.floor(total / 3600)
  const d = Math.floor(h / 24)
  if (d > 0) return `${d} 天 ${h % 24} 小时`
  if (h > 0) return `${h} 小时 ${m} 分`
  if (m > 0) return `${m} 分 ${s} 秒`
  return `${s} 秒`
}

export function formatMs(ms: number | null | undefined, fallback = '未知'): string {
  if (typeof ms !== 'number' || !Number.isFinite(ms) || ms < 0) return fallback
  if (ms < 1000) return `${Math.round(ms)} ms`
  return formatDuration(ms / 1000, fallback)
}

export function formatBytes(bytes: number | null | undefined, fallback = '—'): string {
  if (typeof bytes !== 'number' || !Number.isFinite(bytes) || bytes < 0) return fallback
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`
}

export function formatCost(usd: number | null | undefined, fallback = '未知'): string {
  if (typeof usd !== 'number' || !Number.isFinite(usd)) return fallback
  return `$${usd.toFixed(4)}`
}

export function formatUptime(seconds: number | null | undefined): string {
  return formatDuration(seconds, '未知')
}

const rtf = new Intl.RelativeTimeFormat('zh-CN', { numeric: 'auto' })

/** "刚刚" / "3 分钟前" / "2 小时前" */
export function relativeTime(value: string | null | undefined, now: number, fallback = '未知'): string {
  const d = parseDate(value)
  if (!d) return fallback
  const diff = d.getTime() - now
  const abs = Math.abs(diff)
  const MIN = 60_000
  const HOUR = 3_600_000
  const DAY = 86_400_000
  if (abs < MIN) return '刚刚'
  if (abs < HOUR) return rtf.format(Math.round(diff / MIN), 'minute')
  if (abs < DAY) return rtf.format(Math.round(diff / HOUR), 'hour')
  return rtf.format(Math.round(diff / DAY), 'day')
}

/** 距截止还有多少整天（负数表示已过）；无效时间返回 null */
export function daysUntil(value: string | null | undefined, now: number): number | null {
  const d = parseDate(value)
  if (!d) return null
  return Math.ceil((d.getTime() - now) / 86_400_000)
}

export type ValidityTone = 'ok' | 'warn' | 'ended' | 'muted'

/** 有效期文案：截止时间 + 剩余天数（由 ends_at 与当前时间计算，不推测未公布的截止时间） */
export function validityText(endsAt: string | null | undefined, now: number): { text: string; tone: ValidityTone } {
  const days = daysUntil(endsAt, now)
  if (days === null) return { text: '截止时间未确认', tone: 'muted' }
  const date = formatDate(endsAt)
  if (days < 0) return { text: `已于 ${date} 截止`, tone: 'ended' }
  if (days === 0) return { text: `今天截止（${date}）`, tone: 'warn' }
  if (days <= 3) return { text: `${date} 截止 · 剩 ${days} 天`, tone: 'warn' }
  return { text: `${date} 截止 · 剩 ${days} 天`, tone: 'ok' }
}

// ---------------------------------------------------------------------------
// URL 安全
// ---------------------------------------------------------------------------

/**
 * 只放行 http: / https: 的绝对 URL；带用户名密码的 URL 一律拒绝。
 * 返回原字符串（去首尾空白）或 null。渲染链接时必须经过这里。
 */
export function safeUrl(raw: string | null | undefined): string | null {
  if (typeof raw !== 'string') return null
  const trimmed = raw.trim()
  if (!trimmed || !/^(https?):\/\//i.test(trimmed)) return null
  try {
    const u = new URL(trimmed)
    if (u.protocol !== 'http:' && u.protocol !== 'https:') return null
    if (u.username !== '' || u.password !== '') return null
    return trimmed
  } catch {
    return null
  }
}

export function urlHost(raw: string | null | undefined): string | null {
  if (typeof raw !== 'string') return null
  try {
    return new URL(raw.trim()).host || null
  } catch {
    return null
  }
}

/** 用于展示的短链接：主机 + 路径 + 查询，超长截断 */
export function displayUrl(raw: string | null | undefined, max = 64): string {
  if (typeof raw !== 'string' || raw === '') return ''
  let text = raw.trim()
  try {
    const u = new URL(text)
    text = (u.host + u.pathname + u.search).replace(/\/$/, '')
  } catch {
    // 非法 URL：按纯文本截断显示
  }
  return text.length > max ? `${text.slice(0, max - 1)}…` : text
}

export function truncate(text: string | null | undefined, max = 120): string {
  if (!text) return ''
  return text.length > max ? `${text.slice(0, max - 1)}…` : text
}

// ---------------------------------------------------------------------------
// 三态布尔与杂项
// ---------------------------------------------------------------------------

/** boolean | null → 是 / 否 / 未确认 */
export function yesNoUnknown(value: boolean | null | undefined): string {
  if (value === true) return '是'
  if (value === false) return '否'
  return '未确认'
}

export function fieldList(values: readonly string[], max = 4): { shown: string[]; more: number } {
  return { shown: values.slice(0, max), more: Math.max(0, values.length - max) }
}

/** 把错误 details（结构未知）转成可读的文本行；只做文本拼接 */
export function detailLines(details: Record<string, unknown> | undefined): string[] {
  if (!details) return []
  const lines: string[] = []
  for (const [key, value] of Object.entries(details)) {
    if (value === null || value === undefined) continue
    if (Array.isArray(value)) {
      const items = value.filter((v): v is string | number => typeof v === 'string' || typeof v === 'number')
      if (items.length > 0) lines.push(`${key}：${items.join('；')}`)
    } else if (typeof value === 'string' || typeof value === 'number' || typeof value === 'boolean') {
      lines.push(`${key}：${String(value)}`)
    }
  }
  return lines
}
