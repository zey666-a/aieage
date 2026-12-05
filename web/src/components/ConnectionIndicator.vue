<script setup lang="ts">
import { computed } from 'vue'
import type { ConnectionState } from '../composables/useRunProgress'

/**
 * 连接状态指示：
 *  sse       实时更新（SSE 已连接）
 *  polling   实时推送不可用，已切换为每 5 秒轮询
 *  stale     两者都失败：显示"更新时间 … 可能滞后"
 *  offline   两者都失败且没有任何数据
 *  connecting 正在获取
 */
const props = defineProps<{ state: ConnectionState; updatedAt: string; error?: string | null }>()

const text = computed<string>(() => {
  switch (props.state) {
    case 'sse':
      return `实时更新 · 更新于 ${props.updatedAt}`
    case 'polling':
      return `实时推送不可用，已切换为每 5 秒轮询 · 更新于 ${props.updatedAt}`
    case 'stale':
      return `连接中断，数据可能滞后 · 最后更新于 ${props.updatedAt}`
    case 'offline':
      return '无法获取运行状态（实时推送与轮询均失败）'
    default:
      return '正在获取运行状态…'
  }
})

const title = computed(() => (props.error ? `最后一次错误：${props.error}` : undefined))
</script>

<template>
  <span class="conn" :class="`conn--${state}`" role="status" :title="title">
    <span class="conn__dot" aria-hidden="true"></span>
    <span class="break">{{ text }}</span>
  </span>
</template>

<style scoped>
.conn {
  display: inline-flex;
  align-items: flex-start;
  gap: 8px;
  padding: 4px 12px;
  border-radius: 999px;
  font-size: 13px;
  border: 1px solid var(--border);
  background: var(--surface);
  color: var(--text-2);
  max-width: 100%;
}
.conn__dot {
  flex: none;
  width: 8px;
  height: 8px;
  margin-top: 6px;
  border-radius: 50%;
  background: var(--text-3);
}
.conn--sse .conn__dot { background: var(--success); box-shadow: 0 0 0 3px var(--success-bg); animation: conn-pulse 2.4s ease-in-out infinite; }
.conn--polling { border-color: var(--info-border); background: var(--info-bg); color: var(--info); }
.conn--polling .conn__dot { background: var(--info); }
.conn--stale { border-color: var(--warning-border); background: var(--warning-bg); color: var(--warning); }
.conn--stale .conn__dot { background: var(--warning); }
.conn--offline { border-color: var(--danger-border); background: var(--danger-bg); color: var(--danger); }
.conn--offline .conn__dot { background: var(--danger); }
.conn--connecting .conn__dot { animation: conn-pulse 1.2s ease-in-out infinite; }
@keyframes conn-pulse {
  50% { opacity: 0.45; }
}
</style>
