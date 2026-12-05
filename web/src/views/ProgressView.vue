<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, shallowRef, watch } from 'vue'
import { getRun, listRuns } from '../api'
import type { RunDetail, RunSummary } from '../api/types'
import { ApiError } from '../api/client'
import { useRunProgress } from '../composables/useRunProgress'
import { useClock } from '../composables/useClock'
import { useToast } from '../composables/useToast'
import { errorMessage } from '../utils/errors'
import { formatDateTime, formatDate, formatDuration, formatNumber } from '../utils/format'
import { RUN_PHASE_LABELS, RUN_STATUS_LABELS, RUN_STATUS_TONE, RUN_TYPE_LABELS, type BadgeTone } from '../utils/labels'
import AgentsTable from '../components/AgentsTable.vue'
import AnomalyList from '../components/AnomalyList.vue'
import ConnectionIndicator from '../components/ConnectionIndicator.vue'
import EmptyState from '../components/EmptyState.vue'
import RunHeader from '../components/RunHeader.vue'
import RunStats from '../components/RunStats.vue'
import StatusBadge from '../components/StatusBadge.vue'

/**
 * 当前采集进度（公开、脱敏）。所有数字来自后端的真实运行状态：
 * SSE 实时推送；不可用时每 5 秒轮询；两者都失败时保留最后快照并提示"更新时间 … 可能滞后"。
 * 不显示任何预估完成时间；运行中发现的福利标记为临时结果。
 */
const store = useRunProgress()
const { run, progress, connection, updatedLabel, lastError, reportEvent, reportEventSeq, start, stop, refresh } = store
const now = useClock(1000)
const toast = useToast()

const elapsedText = computed(() => formatDuration(store.liveElapsedSeconds(now.value), '未知'))
const runId = computed(() => run.value?.id ?? '')
const runActive = computed(() => run.value?.status === 'active')
const isStale = computed(() => connection.value === 'stale' || connection.value === 'offline')
const runPath = computed(() => (runId.value ? `/runs/${encodeURIComponent(runId.value)}` : ''))

// 新简报发布：只提示，不打断当前页面
watch(reportEventSeq, () => {
  const event = reportEvent.value
  if (event) toast.success('简报已发布', `${formatDate(event.report_date)} 简报 v${event.version} 已发布。`)
})

// ——— 异常明细：RunProgress 只有计数器，明细来自 GET /api/public/runs/:id ———
const runDetail = shallowRef<RunDetail | null>(null)
const detailError = ref<string | null>(null)
let detailSeq = 0
let loopToken = 0

function sleep(ms: number): Promise<void> {
  return new Promise(resolve => {
    setTimeout(resolve, ms)
  })
}

async function loadDetail(): Promise<void> {
  const id = runId.value
  if (!id) return
  const current = ++detailSeq
  try {
    const result = await getRun(id)
    if (current !== detailSeq) return
    runDetail.value = result
    detailError.value = null
  } catch (err) {
    if (current !== detailSeq) return
    // 运行进行中时服务端可能尚未提供明细：保持 null，只展示计数器
    runDetail.value = null
    detailError.value = err instanceof ApiError && err.status === 404 ? null : errorMessage(err)
  }
}

watch(runId, id => {
  const token = ++loopToken
  runDetail.value = null
  detailError.value = null
  if (!id) return
  void (async () => {
    while (token === loopToken) {
      await loadDetail()
      if (token !== loopToken || !runActive.value) return
      await sleep(15_000)
    }
  })()
}, { immediate: true })

// 运行结束后再拉一次，拿到最终的异常明细
watch(runActive, (active, prev) => {
  if (!active && prev === true) void loadDetail()
})

onBeforeUnmount(() => {
  loopToken += 1
})

// ——— 最近运行 ———
const recent = shallowRef<RunSummary[]>([])
const recentTotal = ref(0)

async function loadRecent(): Promise<void> {
  try {
    const result = await listRuns({ page: 1, page_size: 10 })
    recent.value = result.items
    recentTotal.value = result.total
  } catch {
    // 列表为辅助信息，失败时留空即可
  }
}

function phaseLabel(p: RunSummary['phase']): string {
  return RUN_PHASE_LABELS[p] ?? p
}
function typeLabel(t: RunSummary['type']): string {
  return RUN_TYPE_LABELS[t] ?? t
}
function statusTone(s: RunSummary['status']): BadgeTone {
  return RUN_STATUS_TONE[s] ?? 'neutral'
}

onMounted(() => {
  start()
  void loadRecent()
})
onBeforeUnmount(() => {
  stop()
})
</script>

<template>
  <div class="container page">
    <header class="page-head">
      <div class="spread">
        <div>
          <h1 class="page-title">当前采集进度</h1>
          <p class="page-desc">
            进度来自真实的运行状态：实时推送，断线时每 5 秒轮询。基础进度是处理进度而非成功率；系统不显示预估完成时间。
          </p>
        </div>
        <div class="stack prog__conn">
          <ConnectionIndicator :state="connection" :updated-at="updatedLabel" :error="lastError ? lastError.message : null" />
          <span class="small muted num">更新于 {{ updatedLabel }}</span>
        </div>
      </div>
    </header>

    <div v-if="isStale" class="banner banner--warn" role="status">
      <span class="banner__body">
        <strong>实时推送与轮询均失败。</strong>以下为 {{ updatedLabel }} 的最后状态，可能滞后；连接恢复后会自动更新。
        <template v-if="lastError">（{{ lastError.message }}）</template>
      </span>
      <button class="btn btn--sm" type="button" @click="refresh">重试</button>
    </div>

    <div v-if="connection === 'connecting'" class="loading">正在获取运行状态…</div>

    <EmptyState
      v-else-if="!progress || !run"
      title="当前没有运行"
      :description="isStale ? '无法确认运行状态（连接失败），以上为最后已知情况。' : '目前没有进行中的采集，也没有可显示的最近一次运行。每日采集会按计划自动开始。'"
    >
      <button class="btn btn--primary" type="button" @click="refresh">刷新</button>
    </EmptyState>

    <template v-else>
      <RunHeader :run="run" :elapsed-text="elapsedText" />

      <div v-if="!runActive" class="banner banner--info">
        <span class="banner__body">该运行已{{ RUN_STATUS_LABELS[run.status] ?? run.status }}；以下为最终状态。</span>
        <RouterLink v-if="run.report_id" :to="`/reports/${encodeURIComponent(run.report_id)}`" class="btn btn--sm">查看简报</RouterLink>
        <RouterLink :to="runPath" class="btn btn--sm btn--ghost">运行详情 →</RouterLink>
      </div>

      <RunStats
        :base="progress.base"
        :derived="progress.derived"
        :usage="progress.usage"
        :anomalies="progress.anomalies"
        :provisional="runActive ? progress.provisional : null"
      />

      <AgentsTable :agents="progress.agents" />

      <section class="card stack" aria-label="异常明细">
        <div class="spread">
          <h2 class="card__title prog__anom-title">异常明细</h2>
          <RouterLink :to="runPath" class="small">完整运行详情 →</RouterLink>
        </div>
        <template v-if="runDetail">
          <p v-if="runDetail.gaps.length > 0" class="small text-2 break">
            覆盖缺口：{{ runDetail.gaps.join('；') }}
          </p>
          <AnomalyList :items="runDetail.anomaly_list" />
        </template>
        <p v-else-if="detailError" class="small muted">暂时无法加载异常明细（{{ detailError }}）；上方"异常与干预"计数仍为最新。</p>
        <p v-else class="small muted">
          <template v-if="runActive">运行进行中，暂无可展示的异常明细；异常计数见上方"异常与干预"。</template>
          <template v-else>该运行没有可展示的异常明细。</template>
        </p>
      </section>
    </template>

    <section v-if="recent.length > 0" class="card stack" aria-label="最近运行">
      <div class="spread">
        <h2 class="card__title prog__anom-title">最近运行 <span class="small muted">共 {{ formatNumber(recentTotal) }} 次</span></h2>
      </div>
      <div class="table-wrap">
        <table class="table table--compact">
          <thead>
            <tr>
              <th>开始时间</th>
              <th>类型</th>
              <th>报告日期</th>
              <th>阶段</th>
              <th>状态</th>
              <th class="num">处理 T / N</th>
              <th class="num">发现福利</th>
              <th class="num">替代</th>
              <th class="num">失败</th>
              <th class="num">终止</th>
              <th class="num">延期</th>
              <th><span class="sr-only">操作</span></th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="item in recent" :key="item.id">
              <td class="nowrap small muted">{{ formatDateTime(item.started_at) }}</td>
              <td>{{ typeLabel(item.type) }}</td>
              <td class="nowrap">{{ formatDate(item.report_date) }}</td>
              <td>{{ phaseLabel(item.phase) }}</td>
              <td><StatusBadge :label="RUN_STATUS_LABELS[item.status] ?? item.status" :tone="statusTone(item.status)" /></td>
              <td class="num">{{ formatNumber(item.base_terminal) }} / {{ formatNumber(item.base_total) }}</td>
              <td class="num">{{ formatNumber(item.with_offers) }}</td>
              <td class="num">{{ formatNumber(item.via_alternative) }}</td>
              <td class="num">{{ formatNumber(item.failed) }}</td>
              <td class="num">{{ formatNumber(item.terminated) }}</td>
              <td class="num">{{ formatNumber(item.deferred) }}</td>
              <td class="nowrap">
                <RouterLink v-if="item.report_id" :to="`/reports/${encodeURIComponent(item.report_id)}`" class="btn btn--ghost btn--sm">简报</RouterLink>
                <RouterLink :to="`/runs/${encodeURIComponent(item.id)}`" class="btn btn--ghost btn--sm">详情</RouterLink>
              </td>
            </tr>
          </tbody>
        </table>
      </div>
    </section>
  </div>
</template>

<style scoped>
.prog__conn {
  align-items: flex-end;
}
.prog__anom-title {
  margin-bottom: 0;
}
</style>
