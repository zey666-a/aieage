import { computed, ref, shallowRef } from 'vue'
import { getPublicStatus } from '../api'
import type { PublicStatus } from '../api/types'
import { ApiError } from '../api/client'
import { setDisplayTimeZone } from '../utils/format'
import { errorMessage } from '../utils/errors'

/**
 * 公共系统状态（GET /api/public/status）：全应用共享一份。
 * SSE 的 status 事件也会写入这里（见 useRunProgress）。
 */
const status = shallowRef<PublicStatus | null>(null)
const loading = ref(false)
const loaded = ref(false)
const error = ref<string | null>(null)
let inFlight: Promise<void> | null = null

function apply(next: PublicStatus | null): void {
  status.value = next
  if (next) setDisplayTimeZone(next.app?.timezone)
}

async function fetchStatus(): Promise<void> {
  loading.value = true
  error.value = null
  try {
    apply(await getPublicStatus())
  } catch (err) {
    error.value = errorMessage(err)
    if (err instanceof ApiError && err.status !== 0) {
      // 服务端明确返回错误：不要保留旧的能力状态
      status.value = null
    }
  } finally {
    loading.value = false
    loaded.value = true
    inFlight = null
  }
}

export function usePublicStatus() {
  function refresh(): Promise<void> {
    if (inFlight) return inFlight
    inFlight = fetchStatus()
    return inFlight
  }

  /** 应用启动时调用一次；之后可由 SSE status 事件或手动 refresh 更新 */
  function ensureLoaded(): Promise<void> {
    if (loaded.value && status.value) return Promise.resolve()
    return refresh()
  }

  /** 由 SSE `event: status` 推送的状态 */
  function setStatus(next: PublicStatus): void {
    apply(next)
    loaded.value = true
  }

  return {
    status: computed(() => status.value),
    loading: computed(() => loading.value),
    loaded: computed(() => loaded.value),
    error: computed(() => error.value),
    refresh,
    ensureLoaded,
    setStatus,
  }
}
