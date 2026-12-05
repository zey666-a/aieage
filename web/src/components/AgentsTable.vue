<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import type { AgentView } from '../api/types'
import { TASK_KIND_LABELS, isTerminalStatus, taskStatusLabel, taskStatusTone } from '../utils/labels'
import { formatDateTime, formatDuration, relativeTime } from '../utils/format'
import { useClock } from '../composables/useClock'
import StatusBadge from './StatusBadge.vue'

/**
 * Agent 列表：来源、当前任务阶段（状态徽章）、简短动作描述、已用时、最后更新时间、步数、线索数、候选数、状态。
 * 状态与动作均来自调度与工具事件（服务端结构化生成），不展示模型内部推理。
 */
type StatusFilter = 'active' | 'terminal' | 'all'

const props = withDefaults(
  defineProps<{ agents: AgentView[]; inspectable?: boolean; busyTaskId?: string | null }>(),
  { inspectable: false, busyTaskId: null },
)
const emit = defineEmits<{ (e: 'inspect', taskId: string): void }>()

const PAGE_SIZE = 50
const now = useClock(10_000)

const keyword = ref('')
const debounced = ref('')
let debounceTimer: ReturnType<typeof setTimeout> | null = null
watch(keyword, value => {
  if (debounceTimer !== null) clearTimeout(debounceTimer)
  debounceTimer = setTimeout(() => {
    debounceTimer = null
    debounced.value = value.trim().toLowerCase()
  }, 200)
})
onBeforeUnmount(() => {
  if (debounceTimer !== null) clearTimeout(debounceTimer)
})

const statusFilter = ref<StatusFilter>('active')
const page = ref(1)
watch([statusFilter, debounced], () => {
  page.value = 1
})

const ACTIVE_ORDER = ['running', 'recovering', 'verifying', 'reviewing', 'waiting', 'queued']

function rank(agent: AgentView): number {
  const index = ACTIVE_ORDER.indexOf(agent.status)
  return index >= 0 ? index : ACTIVE_ORDER.length
}

const counts = computed(() => {
  const active = props.agents.filter(a => !isTerminalStatus(a.status)).length
  return { active, terminal: props.agents.length - active, total: props.agents.length }
})

const filtered = computed(() => {
  const kw = debounced.value
  return props.agents.filter(agent => {
    const terminal = isTerminalStatus(agent.status)
    if (statusFilter.value === 'active' && terminal) return false
    if (statusFilter.value === 'terminal' && !terminal) return false
    if (kw !== '') {
      const hay = [agent.name, agent.kind, agent.task_id, agent.source_id ?? '', agent.action ?? ''].join('\n').toLowerCase()
      if (!hay.includes(kw)) return false
    }
    return true
  })
})

const sorted = computed(() =>
  [...filtered.value].sort((a, b) => {
    const diff = rank(a) - rank(b)
    if (diff !== 0) return diff
    return (b.last_update_at ?? '').localeCompare(a.last_update_at ?? '')
  }),
)

const pageCount = computed(() => Math.max(1, Math.ceil(sorted.value.length / PAGE_SIZE)))
const rows = computed(() => sorted.value.slice((page.value - 1) * PAGE_SIZE, page.value * PAGE_SIZE))

function shortId(id: string): string {
  return id.length > 16 ? `${id.slice(0, 8)}…${id.slice(-4)}` : id
}

function lastUpdate(agent: AgentView): string {
  return agent.last_update_at ? relativeTime(agent.last_update_at, now.value, '—') : '—'
}
</script>

<template>
  <section class="card agents" aria-label="Agent 列表">
    <div class="spread agents__toolbar">
      <h2 class="card__title agents__title">Agent 执行列表 <span class="small muted">共 {{ counts.total }} 个</span></h2>
      <div class="seg" role="group" aria-label="按状态筛选">
        <button class="seg__btn" type="button" :class="{ 'is-active': statusFilter === 'active' }" @click="statusFilter = 'active'">
          进行中 {{ counts.active }}
        </button>
        <button class="seg__btn" type="button" :class="{ 'is-active': statusFilter === 'terminal' }" @click="statusFilter = 'terminal'">
          已终态 {{ counts.terminal }}
        </button>
        <button class="seg__btn" type="button" :class="{ 'is-active': statusFilter === 'all' }" @click="statusFilter = 'all'">
          全部
        </button>
      </div>
    </div>

    <label class="control agents__search">
      <span class="control__label">按来源名称 / 任务 ID / 动作筛选</span>
      <input v-model="keyword" class="input" type="search" placeholder="输入关键字" autocomplete="off" />
    </label>

    <p v-if="rows.length === 0" class="small muted agents__empty">
      <template v-if="statusFilter === 'active' && counts.total > 0">当前没有进行中的任务（全部已进入终态）。</template>
      <template v-else-if="counts.total === 0">尚无 Agent 任务记录。</template>
      <template v-else>没有匹配的任务。</template>
    </p>

    <div v-else class="table-wrap">
      <table class="table table--compact">
        <thead>
          <tr>
            <th>来源 / 任务</th>
            <th>状态</th>
            <th>当前动作</th>
            <th class="num">已用时</th>
            <th>最后更新</th>
            <th class="num">步数</th>
            <th class="num">线索</th>
            <th class="num">候选</th>
            <th v-if="inspectable">日志</th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="agent in rows" :key="agent.task_id">
            <td>
              <div class="agents__name break">{{ agent.name }}</div>
              <div class="small muted">
                <span class="chip">{{ TASK_KIND_LABELS[agent.kind] ?? agent.kind }}</span>
                <code class="mono" :title="agent.task_id">{{ shortId(agent.task_id) }}</code>
              </div>
            </td>
            <td><StatusBadge :label="taskStatusLabel(agent.status)" :tone="taskStatusTone(agent.status)" /></td>
            <td class="break agents__action">{{ agent.action ?? '—' }}</td>
            <td class="num">{{ formatDuration(agent.elapsed_seconds, '—') }}</td>
            <td class="nowrap" :title="agent.last_update_at ? formatDateTime(agent.last_update_at, { seconds: true }) : undefined">
              {{ lastUpdate(agent) }}
            </td>
            <td class="num">{{ agent.steps }}</td>
            <td class="num">{{ agent.clues }}</td>
            <td class="num">{{ agent.candidates }}</td>
            <td v-if="inspectable">
              <button class="btn btn--ghost btn--sm" type="button" :disabled="busyTaskId === agent.task_id" @click="emit('inspect', agent.task_id)">
                {{ busyTaskId === agent.task_id ? '加载中…' : '查看日志' }}
              </button>
            </td>
          </tr>
        </tbody>
      </table>
    </div>

    <nav v-if="sorted.length > PAGE_SIZE" class="pager" aria-label="Agent 列表分页">
      <span>第 {{ ((page - 1) * PAGE_SIZE) + 1 }}–{{ Math.min(page * PAGE_SIZE, sorted.length) }} 个，共 {{ sorted.length }} 个</span>
      <div class="pager__btns">
        <button class="btn btn--ghost btn--sm" type="button" :disabled="page <= 1" @click="page -= 1">上一页</button>
        <span class="pager__page">{{ page }} / {{ pageCount }}</span>
        <button class="btn btn--ghost btn--sm" type="button" :disabled="page >= pageCount" @click="page += 1">下一页</button>
      </div>
    </nav>
  </section>
</template>

<style scoped>
.agents {
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.agents__toolbar {
  align-items: center;
}
.agents__title {
  margin: 0;
}
.agents__search {
  max-width: 420px;
}
.agents__empty {
  margin: 0;
}
.agents__name {
  font-weight: 600;
  min-width: 140px;
}
.agents__action {
  min-width: 160px;
  max-width: 360px;
  color: var(--text-2);
}
</style>
