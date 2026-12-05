<script setup lang="ts">
import { computed, ref, shallowRef, watch } from 'vue'
import { useRoute } from 'vue-router'
import { getRun } from '../api'
import type { RunDetail } from '../api/types'
import { ApiError } from '../api/client'
import { errorMessage } from '../utils/errors'
import { formatDateTime, formatDate, formatDuration, formatNumber } from '../utils/format'
import {
  MAIL_STATUS_LABELS,
  MAIL_STATUS_TONE,
  RUN_PHASE_LABELS,
  RUN_PHASE_TONE,
  RUN_STATUS_LABELS,
  RUN_STATUS_TONE,
  RUN_TYPE_LABELS,
  type BadgeTone,
} from '../utils/labels'
import AnomalyList from '../components/AnomalyList.vue'
import EmptyState from '../components/EmptyState.vue'
import ProgressBar from '../components/ProgressBar.vue'
import RunStats from '../components/RunStats.vue'
import StatusBadge from '../components/StatusBadge.vue'

/**
 * 运行详情（脱敏只读）：run 信息 → 基础进度 → 统计 → 阶段时间 → 邮件投递状态（不含地址与数量）
 * → 覆盖缺口与异常明细（最后）。路由 /runs/:id 为契约 §3 之外的补充页面（见 NOTES.md）。
 */
const route = useRoute()
const detail = shallowRef<RunDetail | null>(null)
const loading = ref(true)
const error = ref<string | null>(null)
const notFound = ref(false)
let seq = 0

async function load(): Promise<void> {
  const id = String(route.params.id ?? '')
  const current = ++seq
  loading.value = true
  error.value = null
  notFound.value = false
  if (!id) {
    error.value = '缺少运行 ID'
    loading.value = false
    return
  }
  try {
    const result = await getRun(id)
    if (current !== seq) return
    detail.value = result
  } catch (err) {
    if (current !== seq) return
    notFound.value = err instanceof ApiError && err.status === 404
    error.value = errorMessage(err)
  } finally {
    if (current === seq) loading.value = false
  }
}

watch(() => route.params.id, () => void load(), { immediate: true })

const d = computed(() => detail.value)

const durationText = computed(() => {
  const current = d.value
  if (!current || !current.finished_at) return '未知'
  const ms = new Date(current.finished_at).getTime() - new Date(current.started_at).getTime()
  return Number.isFinite(ms) && ms >= 0 ? formatDuration(ms / 1000) : '未知'
})

const progressText = computed(() => {
  const current = d.value
  return current && current.base.total > 0 ? `${formatNumber(current.base.terminal)} / ${formatNumber(current.base.total)}` : null
})

const mailTone = computed<BadgeTone>(() => (d.value ? (MAIL_STATUS_TONE[d.value.mail.status] as BadgeTone | undefined) ?? 'muted' : 'muted'))
const mailLabel = computed(() => (d.value ? (MAIL_STATUS_LABELS[d.value.mail.status] as string | undefined) ?? d.value.mail.status : ''))

interface Stage {
  label: string
  at: string | null
}
const stages = computed<Stage[]>(() => {
  const s = d.value?.stages
  if (!s) return []
  return [
    { label: '采集开始', at: s.collect_started_at },
    { label: '采集结束', at: s.collect_finished_at },
    { label: '审查开始', at: s.review_started_at },
    { label: '简报生成', at: s.report_generated_at },
  ]
})
</script>

<template>
  <div class="container page">
    <nav class="small breadcrumb" aria-label="面包屑">
      <RouterLink to="/progress">采集进度</RouterLink>
      <span aria-hidden="true">/</span>
      <span class="muted mono">{{ d?.id ?? '运行详情' }}</span>
    </nav>

    <div v-if="loading" class="loading">正在加载运行详情…</div>

    <EmptyState v-else-if="!d" :title="notFound ? '未找到该运行' : '无法加载运行详情'" :description="error">
      <RouterLink to="/progress" class="btn">返回采集进度</RouterLink>
      <button class="btn btn--primary" type="button" @click="load">重试</button>
    </EmptyState>

    <template v-else>
      <section class="card stack" aria-label="运行信息">
        <div class="spread">
          <div class="row">
            <StatusBadge :label="RUN_TYPE_LABELS[d.type] ?? d.type" tone="accent" />
            <StatusBadge :label="`阶段：${RUN_PHASE_LABELS[d.phase] ?? d.phase}`" :tone="RUN_PHASE_TONE[d.phase] ?? 'neutral'" />
            <StatusBadge :label="`运行${RUN_STATUS_LABELS[d.status] ?? d.status}`" :tone="RUN_STATUS_TONE[d.status] ?? 'neutral'" />
            <StatusBadge v-if="d.is_partial === true" label="部分报告" tone="warning" />
          </div>
          <span class="small muted break">运行 ID <code class="mono">{{ d.id }}</code></span>
        </div>
        <dl class="kv">
          <dt>报告日期</dt>
          <dd>{{ formatDate(d.report_date) }}</dd>
          <dt>开始时间</dt>
          <dd class="num">{{ formatDateTime(d.started_at) }}</dd>
          <dt>结束时间</dt>
          <dd class="num">{{ d.finished_at ? formatDateTime(d.finished_at) : '未结束' }}</dd>
          <dt>总时长</dt>
          <dd>{{ durationText }}</dd>
          <template v-if="d.report_id">
            <dt>简报</dt>
            <dd><RouterLink :to="`/reports/${encodeURIComponent(d.report_id)}`">查看本次简报 →</RouterLink></dd>
          </template>
        </dl>
        <ProgressBar
          :progress="d.base.progress"
          :total="d.base.total"
          large
          :text="progressText"
          label="已进入终态的基础任务 T / 冻结的到期来源 N（处理进度，非成功率）"
        />
      </section>

      <RunStats :base="d.base" :derived="d.derived" :usage="d.usage" :anomalies="d.anomalies" />

      <section class="card stack" aria-label="阶段时间与邮件投递">
        <h2 class="card__title">阶段时间与邮件投递</h2>
        <dl class="kv">
          <template v-for="stage in stages" :key="stage.label">
            <dt>{{ stage.label }}</dt>
            <dd class="num">{{ stage.at ? formatDateTime(stage.at) : '未开始' }}</dd>
          </template>
        </dl>
        <div class="table-wrap">
          <table class="table table--compact">
            <thead><tr><th>邮件投递状态</th><th>计划发送</th><th>最近尝试</th><th>说明</th></tr></thead>
            <tbody>
              <tr>
                <td><StatusBadge :label="mailLabel" :tone="mailTone" /></td>
                <td class="num">{{ d.mail.scheduled_at ? formatDateTime(d.mail.scheduled_at) : '—' }}</td>
                <td class="num">{{ d.mail.last_attempt_at ? formatDateTime(d.mail.last_attempt_at) : '—' }}</td>
                <td class="break">{{ d.mail.note ?? '—' }}</td>
              </tr>
            </tbody>
          </table>
        </div>
        <p class="small muted">公开接口不包含收件地址与数量。</p>
      </section>

      <section class="card stack" aria-label="覆盖缺口与异常明细">
        <h2 class="card__title">覆盖缺口与异常明细</h2>
        <div class="rund__gaps">
          <h3 class="stat-group__title">未覆盖说明</h3>
          <p v-if="d.gaps.length === 0" class="small muted">本次运行没有记录覆盖缺口。</p>
          <ul v-else class="rund__gap-list">
            <li v-for="(gap, i) in d.gaps" :key="i" class="break small">· {{ gap }}</li>
          </ul>
        </div>
        <AnomalyList :items="d.anomaly_list" title="故障与处理过程" />
      </section>
    </template>
  </div>
</template>

<style scoped>
.breadcrumb {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
}
.rund__gaps {
  display: flex;
  flex-direction: column;
  gap: 6px;
}
.rund__gap-list {
  display: flex;
  flex-direction: column;
  gap: 4px;
  padding: 10px 12px;
  border-radius: var(--radius-sm);
  background: var(--warning-bg);
  color: var(--warning);
}
</style>
