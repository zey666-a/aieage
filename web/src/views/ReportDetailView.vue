<script setup lang="ts">
import { computed, ref, shallowRef, watch } from 'vue'
import { useRoute } from 'vue-router'
import { getReport } from '../api'
import type { ReportDetail } from '../api/types'
import { ApiError } from '../api/client'
import { errorMessage } from '../utils/errors'
import { formatDateTime, formatDate, safeUrl } from '../utils/format'
import AnomalyList from '../components/AnomalyList.vue'
import EmptyState from '../components/EmptyState.vue'
import ReportSections from '../components/ReportSections.vue'
import ReportStatsBlock from '../components/ReportStatsBlock.vue'

/**
 * 简报详情（历史快照）。固定顺序：
 * ① 重点可领 → ② 新增/变更 → ③ 即将过期 → ④ 待验证 → ⑤ 采集与 Agent 统计 → ⑥ 异常明细（最后）。
 * 快照不被改写；福利卡片链接到实时详情，由详情页提示当前状态（current_note）。
 */
const route = useRoute()
const report = shallowRef<ReportDetail | null>(null)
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
    error.value = '缺少简报 ID'
    loading.value = false
    return
  }
  try {
    const result = await getReport(id)
    if (current !== seq) return
    report.value = result
  } catch (err) {
    if (current !== seq) return
    notFound.value = err instanceof ApiError && err.status === 404
    error.value = errorMessage(err)
  } finally {
    if (current === seq) loading.value = false
  }
}

watch(() => route.params.id, () => void load(), { immediate: true })

const r = computed(() => report.value)
const dateLabel = computed(() => (r.value ? formatDate(r.value.report_date) : '简报详情'))
const totalOffers = computed(() =>
  r.value ? Object.values(r.value.sections).reduce((sum, list) => sum + list.length, 0) : 0,
)
const runPath = computed(() => (r.value ? `/runs/${encodeURIComponent(r.value.run_id)}` : ''))
const webHref = computed(() => safeUrl(r.value?.web_url ?? null))
</script>

<template>
  <div class="container page">
    <nav class="small breadcrumb" aria-label="面包屑">
      <RouterLink to="/reports">历史简报</RouterLink>
      <span aria-hidden="true">/</span>
      <span class="muted">{{ dateLabel }}</span>
    </nav>

    <div v-if="loading" class="loading">正在加载简报…</div>

    <EmptyState v-else-if="!r" :title="notFound ? '未找到该简报' : '无法加载简报'" :description="error">
      <RouterLink to="/reports" class="btn">返回简报列表</RouterLink>
      <button class="btn btn--primary" type="button" @click="load">重试</button>
    </EmptyState>

    <template v-else>
      <div class="banner banner--info" role="status">
        <span class="banner__body">
          <strong>历史快照；活动当前状态可能已变化。</strong>
          本页是 {{ dateLabel }} 简报的持久化快照，不会被后续变化改写；福利卡片可进入实时详情查看当前状态与最新证据。
        </span>
      </div>

      <section class="card rd__head" aria-label="简报信息">
        <div class="spread">
          <div class="stack">
            <h1 class="page-title rd__title">
              {{ dateLabel }} 简报
              <span class="chip">v{{ r.version }}</span>
              <span v-if="r.is_partial" class="badge badge--warning">部分报告</span>
            </h1>
            <p class="small muted">
              共 {{ totalOffers }} 条福利 · 生成于 {{ formatDateTime(r.generated_at) }} · 数据截止
              {{ formatDateTime(r.data_cutoff) }} · 发布于 {{ formatDateTime(r.published_at) }}
            </p>
          </div>
          <div class="row">
            <RouterLink v-if="runPath" :to="runPath" class="btn btn--sm">运行详情</RouterLink>
            <RouterLink v-if="r.supersedes_id" :to="`/reports/${encodeURIComponent(r.supersedes_id)}`" class="btn btn--sm btn--ghost">
              被替代的上一版本
            </RouterLink>
            <a v-if="webHref" :href="webHref" target="_blank" rel="noopener noreferrer nofollow" class="btn btn--sm btn--ghost">原始发布页</a>
          </div>
        </div>
        <p v-if="r.digest" class="rd__digest break">{{ r.digest }}</p>
        <div v-if="r.is_partial" class="banner banner--warn">
          <span class="banner__body">
            <strong>本报告为部分报告。</strong>部分消息来源未能完成检查，可能存在遗漏。
            <template v-if="r.gaps.length > 0">覆盖缺口见本页末尾"未覆盖说明"。</template>
          </span>
        </div>
      </section>

      <ReportSections :report="r" snapshot />

      <section aria-labelledby="rd-stats-title">
        <div class="rd__sec-head">
          <span class="section__index" aria-hidden="true">5</span>
          <h2 class="section__title" id="rd-stats-title">采集与 Agent 统计</h2>
        </div>
        <ReportStatsBlock :stats="r.stats" />
      </section>

      <section class="section" aria-labelledby="rd-anoms-title">
        <div class="section__head">
          <span class="section__index" aria-hidden="true">6</span>
          <h2 class="section__title" id="rd-anoms-title">异常、恢复、干预、中断、延期与未覆盖说明</h2>
        </div>
        <div class="section__body">
          <div class="rd__gaps">
            <h3 class="stat-group__title">未覆盖说明</h3>
            <p v-if="r.gaps.length === 0" class="small muted">本次报告没有记录覆盖缺口。</p>
            <ul v-else class="rd__gap-list">
              <li v-for="(gap, i) in r.gaps" :key="i" class="break small">· {{ gap }}</li>
            </ul>
          </div>
          <AnomalyList :items="r.anomaly_list" title="故障与处理过程" />
        </div>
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
.rd__title {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
}
.rd__head {
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.rd__digest {
  padding: 10px 12px;
  border-left: 3px solid var(--accent-border);
  background: var(--surface-2);
  border-radius: 0 var(--radius-sm) var(--radius-sm) 0;
  color: var(--text-2);
}
.rd__sec-head {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  gap: 6px 12px;
}
.rd__gaps {
  display: flex;
  flex-direction: column;
  gap: 6px;
}
.rd__gap-list {
  display: flex;
  flex-direction: column;
  gap: 4px;
  padding: 10px 12px;
  border-radius: var(--radius-sm);
  background: var(--warning-bg);
  color: var(--warning);
}
</style>
