import { computed, ref, shallowRef, type ComputedRef } from 'vue'
import { EVENTS_PATH, getCurrentRun } from '../api'
import type { PublicStatus, ReportSummary, RunInfo, RunProgress } from '../api/types'
import { ApiError, isAbortError } from '../api/client'
import { formatDateTime } from '../utils/format'
import { usePublicStatus } from './usePublicStatus'

/**
 * 当前运行进度（全应用共享一个实例）：
 *  - SSE `GET /api/public/events`（event: progress / report / status）
 *  - SSE 不可用时每 5 秒轮询 `GET /api/public/runs/current`
 *  - 两者都失败：保留最后一次成功的快照，并标记为"可能滞后"——绝不生成模拟进度
 *  - 断线重连后立即重新拉取当前运行，恢复同一 run 的最新状态
 *
 * 连接状态：
 *  connecting 还没有任何数据
 *  sse        SSE 已连接（另每 30 秒做一次低频校准拉取，防止"静默死连接"）
 *  polling    SSE 不可用，轮询正常
 *  stale      SSE 与轮询都失败，但手里有旧数据 → 显示"更新时间 … 可能滞后"
 *  offline    SSE 与轮询都失败，且从未拿到数据
 */
export type ConnectionState = 'connecting' | 'sse' | 'polling' | 'stale' | 'offline'

const POLL_INTERVAL_MS = 5_000
const SAFETY_POLL_INTERVAL_MS = 30_000
const SSE_OPEN_TIMEOUT_MS = 8_000
const SSE_RETRY_INTERVAL_MS = 60_000
const TEARDOWN_DELAY_MS = 3_000

const data = shallowRef<RunProgress | null>(null)
const reportEvent = shallowRef<ReportSummary | null>(null)
const reportEventSeq = ref(0)
const sseOpen = ref(false)
const fetchedOnce = ref(false)
const lastFetchFailed = ref(false)
const lastError = shallowRef<ApiError | null>(null)
const receivedAt = ref<number | null>(null)
const lastEventAt = ref<number | null>(null)

let source: EventSource | null = null
let pollTimer: ReturnType<typeof setTimeout> | null = null
let watchdogTimer: ReturnType<typeof setTimeout> | null = null
let sseRetryTimer: ReturnType<typeof setTimeout> | null = null
let teardownTimer: ReturnType<typeof setTimeout> | null = null
let consumers = 0
let active = false
let sseUnavailable = false
let pollInFlight = false

const connection: ComputedRef<ConnectionState> = computed(() => {
  if (sseOpen.value) return 'sse'
  if (lastFetchFailed.value) return fetchedOnce.value ? 'stale' : 'offline'
  if (fetchedOnce.value) return 'polling'
  return 'connecting'
})

const isLive: ComputedRef<boolean> = computed(() => connection.value === 'sse' || connection.value === 'polling')

function clearTimer(timer: ReturnType<typeof setTimeout> | null): void {
  if (timer !== null) clearTimeout(timer)
}

function setData(next: RunProgress | null): void {
  data.value = next
  receivedAt.value = Date.now()
  lastFetchFailed.value = false
  lastError.value = null
}

function isHidden(): boolean {
  return typeof document !== 'undefined' && document.visibilityState === 'hidden'
}

function scheduleNextPoll(): void {
  if (!active) return
  clearTimer(pollTimer)
  pollTimer = null
  if (isHidden()) return
  const interval = sseOpen.value ? SAFETY_POLL_INTERVAL_MS : POLL_INTERVAL_MS
  pollTimer = setTimeout(() => {
    pollTimer = null
    void poll()
  }, interval)
}

/** 拉取当前运行；成功则替换快照，失败则保留旧快照并标记 */
async function poll(): Promise<void> {
  if (!active || pollInFlight) return
  clearTimer(pollTimer)
  pollTimer = null
  if (isHidden()) return
  pollInFlight = true
  try {
    const result = await getCurrentRun()
    if (!active) return
    fetchedOnce.value = true
    setData(result)
  } catch (err) {
    if (isAbortError(err)) return
    lastFetchFailed.value = true
    lastError.value = err instanceof ApiError ? err : new ApiError(0, 'unknown', '获取运行进度失败')
  } finally {
    pollInFlight = false
  }
  scheduleNextPoll()
}

function parseEvent(event: MessageEvent): unknown {
  try {
    return JSON.parse(String(event.data)) as unknown
  } catch {
    return null
  }
}

function onProgress(event: MessageEvent): void {
  const next = parseEvent(event) as RunProgress | null
  if (!next || typeof next !== 'object') return
  lastEventAt.value = Date.now()
  fetchedOnce.value = true
  setData(next)
}

function onReport(event: MessageEvent): void {
  const next = parseEvent(event) as ReportSummary | null
  if (!next || typeof next !== 'object') return
  reportEvent.value = next
  reportEventSeq.value += 1
}

function onStatus(event: MessageEvent): void {
  const next = parseEvent(event) as PublicStatus | null
  if (!next || typeof next !== 'object') return
  usePublicStatus().setStatus(next)
}

function closeSse(): void {
  if (source) {
    source.onopen = null
    source.onerror = null
    source.removeEventListener('progress', onProgress)
    source.removeEventListener('report', onReport)
    source.removeEventListener('status', onStatus)
    source.close()
    source = null
  }
  sseOpen.value = false
}

/** SSE 打不开（或断开后一个窗口内没重连上）→ 关闭并降级为轮询，稍后再试 */
function fallbackToPolling(): void {
  closeSse()
  sseUnavailable = true
  clearTimer(sseRetryTimer)
  sseRetryTimer = setTimeout(() => {
    sseRetryTimer = null
    if (!active) return
    sseUnavailable = false
    openSse()
  }, SSE_RETRY_INTERVAL_MS)
  scheduleNextPoll()
}

function onSseOpen(): void {
  sseOpen.value = true
  clearTimer(watchdogTimer)
  watchdogTimer = null
  // 重连后重新拉取同一 run 的最新完整状态，并按 SSE 模式的低频节奏继续校准
  void poll()
}

function onSseError(): void {
  sseOpen.value = false
  if (!source) return
  if (source.readyState === EventSource.CLOSED) {
    fallbackToPolling()
    return
  }
  // CONNECTING：浏览器会自动重连；给一个窗口，仍未打开就降级
  if (watchdogTimer === null) armWatchdog()
}

function armWatchdog(): void {
  watchdogTimer = setTimeout(() => {
    watchdogTimer = null
    if (!sseOpen.value) fallbackToPolling()
  }, SSE_OPEN_TIMEOUT_MS)
}

function openSse(): void {
  if (source || sseUnavailable || !active) return
  clearTimer(watchdogTimer)
  watchdogTimer = null
  try {
    const es = new EventSource(EVENTS_PATH)
    es.onopen = onSseOpen
    es.onerror = onSseError
    es.addEventListener('progress', onProgress)
    es.addEventListener('report', onReport)
    es.addEventListener('status', onStatus)
    source = es
    armWatchdog()
  } catch {
    sseUnavailable = true
  }
}

function onVisibilityChange(): void {
  if (!active) return
  if (isHidden()) {
    clearTimer(pollTimer)
    pollTimer = null
  } else {
    void poll()
  }
}

function begin(): void {
  active = true
  sseUnavailable = false
  document.addEventListener('visibilitychange', onVisibilityChange)
  openSse()
  void poll()
}

function teardown(): void {
  active = false
  closeSse()
  clearTimer(pollTimer)
  clearTimer(watchdogTimer)
  clearTimer(sseRetryTimer)
  pollTimer = watchdogTimer = sseRetryTimer = null
  if (typeof document !== 'undefined') document.removeEventListener('visibilitychange', onVisibilityChange)
}

/**
 * 组件挂载时调用（引用计数）。第一个使用者启动连接；
 * 最后一个使用者离开后延迟 3 秒再断开，避免路由切换时反复重连。
 */
function start(): void {
  consumers += 1
  clearTimer(teardownTimer)
  teardownTimer = null
  if (consumers > 1 || active) return
  begin()
}

function stop(): void {
  consumers = Math.max(0, consumers - 1)
  if (consumers > 0) return
  clearTimer(teardownTimer)
  teardownTimer = setTimeout(() => {
    teardownTimer = null
    if (consumers === 0) teardown()
  }, TEARDOWN_DELAY_MS)
}

/** 立即拉取一次（手动刷新 / 新简报发布后） */
function refresh(): Promise<void> {
  if (!active) return Promise.resolve()
  return poll()
}

/**
 * 已用时：运行进行中且连接正常时，在服务端给的 elapsed_seconds 基础上按本地时钟递增；
 * 连接滞后或运行已结束时冻结为服务端值（不显示任何预估完成时间）。
 */
function liveElapsedSeconds(now: number): number | null {
  const run: RunInfo | null = data.value?.run ?? null
  if (!run) return null
  if (run.status !== 'active' || !isLive.value || receivedAt.value === null) return run.elapsed_seconds
  return run.elapsed_seconds + Math.max(0, Math.floor((now - receivedAt.value) / 1000))
}

export function useRunProgress() {
  return {
    /** 最新 RunProgress 快照（服务端持久化状态 + 增量事件） */
    progress: computed(() => data.value),
    run: computed<RunInfo | null>(() => data.value?.run ?? null),
    /** 最近一次 SSE `event: report` 的载荷，以及它的序号（用于提示"新简报已发布"） */
    reportEvent: computed(() => reportEvent.value),
    reportEventSeq: computed(() => reportEventSeq.value),
    connection,
    isLive,
    lastError: computed(() => lastError.value),
    lastEventAt: computed(() => lastEventAt.value),
    updatedLabel: computed(() => formatDateTime(data.value?.updated_at, { seconds: true, fallback: '尚未获取' })),
    /** 首页顶部细条：仅当存在进行中的运行时为 true */
    hasActiveRun: computed(() => data.value?.run?.status === 'active'),
    start,
    stop,
    refresh,
    liveElapsedSeconds,
  }
}
