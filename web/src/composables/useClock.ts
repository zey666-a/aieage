import { onScopeDispose, ref, type Ref } from 'vue'

interface Clock {
  now: Ref<number>
  count: number
  timer: ReturnType<typeof setInterval> | null
}

/**
 * 共享的"当前时间"时钟：同一个间隔只跑一个定时器，按使用它的组件数量引用计数。
 * 组件卸载时自动释放；用于相对时间、剩余天数、已用时的本地递增。
 */
const clocks = new Map<number, Clock>()

function stopClock(entry: Clock, intervalMs: number): void {
  if (entry.timer !== null) {
    clearInterval(entry.timer)
    entry.timer = null
  }
  clocks.delete(intervalMs)
}

export function useClock(intervalMs = 1000): Ref<number> {
  let entry = clocks.get(intervalMs)
  if (!entry) {
    entry = { now: ref(Date.now()), count: 0, timer: null }
    clocks.set(intervalMs, entry)
  }
  const current = entry
  current.count += 1
  if (current.timer === null) {
    current.timer = setInterval(() => {
      current.now.value = Date.now()
    }, intervalMs)
  }
  onScopeDispose(() => {
    current.count -= 1
    if (current.count <= 0) stopClock(current, intervalMs)
  })
  return current.now
}
