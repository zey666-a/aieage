<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, reactive, ref, shallowRef, watch } from 'vue'
import { getCurrentReport, listOffers } from '../api'
import type { Grade, OfferView, Page, ReportDetail, ReportSummary } from '../api/types'
import { useRunProgress } from '../composables/useRunProgress'
import { useToast } from '../composables/useToast'
import { RUN_PHASE_LABELS } from '../utils/labels'
import { errorMessage } from '../utils/errors'
import {
  EMPTY_FILTERS,
  GRADE_OPTIONS,
  NEW_UPDATED_OPTIONS,
  STATUS_OPTIONS_ALL,
  STATUS_OPTIONS_REPORT,
  categoryOptions,
  isFilterActive,
  toOfferQuery,
  type OfferFilters,
} from '../utils/filters'
import { formatDate, formatDateTime, formatNumber, todayKey } from '../utils/format'
import EmptyState from '../components/EmptyState.vue'
import FilterSelect from '../components/FilterSelect.vue'
import OfferCard from '../components/OfferCard.vue'
import Pagination from '../components/Pagination.vue'
import ProgressBar from '../components/ProgressBar.vue'
import ReportSections from '../components/ReportSections.vue'
import SearchBox from '../components/SearchBox.vue'

/**
 * 首页 · 今日鸡蛋（公开阅读，无需登录）。
 * 默认展示最新已发布简报的四个固定分区；运行中时顶部显示简明进度条（不占主体）。
 * "全部有效福利"模式切换为 GET /api/public/offers 的实时分页数据。
 */
type Mode = 'report' | 'all'
const ALL_PAGE_SIZE = 30

// ——— 运行进度（共享 SSE / 轮询实例） ———
const { hasActiveRun, progress, connection, updatedLabel, reportEvent, reportEventSeq, start, stop } = useRunProgress()

const stripPhase = computed(() => {
  const run = progress.value?.run
  return run ? RUN_PHASE_LABELS[run.phase] ?? run.phase : ''
})

// ——— 最新简报 ———
const report = shallowRef<ReportDetail | null>(null)
const reportLoading = ref(true)
const reportError = ref<string | null>(null)
const newReport = shallowRef<ReportSummary | null>(null)
let reportSeq = 0
const toast = useToast()

async function loadReport(): Promise<void> {
  const seq = ++reportSeq
  reportLoading.value = true
  reportError.value = null
  try {
    const result = await getCurrentReport()
    if (seq !== reportSeq) return
    report.value = result
    newReport.value = null
  } catch (err) {
    if (seq !== reportSeq) return
    reportError.value = errorMessage(err)
  } finally {
    if (seq === reportSeq) reportLoading.value = false
  }
}

// SSE 推送新简报时不打断阅读：只在顶部提示，由用户点击刷新
watch(reportEventSeq, () => {
  const event = reportEvent.value
  if (!event) return
  const current = report.value
  if (!current || event.id !== current.id || event.version !== current.version) {
    newReport.value = event
    toast.info('新简报已发布', `${formatDate(event.report_date)} 简报 v${event.version} 已发布，点击顶部提示查看。`)
  }
})

function applyNewReport(): void {
  newReport.value = null
  void loadReport()
}

// ——— 筛选 ———
const filters = reactive<OfferFilters>({ ...EMPTY_FILTERS })
const mode = ref<Mode>('report')
const filterActive = computed(() => isFilterActive(filters))

function clearFilters(): void {
  Object.assign(filters, EMPTY_FILTERS)
}

function switchMode(next: Mode): void {
  mode.value = next
  if (next === 'report' && filters.status === 'ended') filters.status = ''
}

// ——— 全部有效福利（服务端分页） ———
const pageNum = ref(1)
const allPage = shallowRef<Page<OfferView> | null>(null)
const allLoading = ref(false)
const allError = ref<string | null>(null)
let allSeq = 0

async function loadAll(): Promise<void> {
  const seq = ++allSeq
  allLoading.value = true
  allError.value = null
  try {
    const result = await listOffers(toOfferQuery(filters, pageNum.value, ALL_PAGE_SIZE))
    if (seq !== allSeq) return
    allPage.value = result
  } catch (err) {
    if (seq !== allSeq) return
    allError.value = errorMessage(err)
  } finally {
    if (seq === allSeq) allLoading.value = false
  }
}

watch(
  () => [filters.category, filters.grade, filters.status, filters.q, filters.newUpdated],
  () => {
    pageNum.value = 1
    if (mode.value === 'all') void loadAll()
  },
)
watch(mode, next => {
  if (next === 'all' && !allPage.value) void loadAll()
})

const GRADE_ORDER: Record<Grade, number> = { S: 0, A: 1, B: 2, C: 3, D: 4 }
/** 当前页内排序：等级优先，其次截止时间更早者优先（未知截止排后） */
const allSorted = computed<OfferView[]>(() => {
  const items = allPage.value?.items ?? []
  return [...items].sort((a, b) => {
    const g = (GRADE_ORDER[a.grade] ?? 9) - (GRADE_ORDER[b.grade] ?? 9)
    if (g !== 0) return g
    const ea = a.ends_at ?? ''
    const eb = b.ends_at ?? ''
    if (ea === eb) return 0
    if (ea === '') return 1
    if (eb === '') return -1
    return ea.localeCompare(eb)
  })
})

const categoryOpts = computed(() => {
  const groups: OfferView[][] = []
  const sections = report.value?.sections
  if (sections) groups.push(...Object.values(sections))
  if (allPage.value) groups.push(allPage.value.items)
  return categoryOptions(groups)
})

const isToday = computed(() => report.value !== null && report.value.report_date === todayKey())

function onAllPageChange(page: number): void {
  pageNum.value = page
  void loadAll()
}

onMounted(() => {
  start()
  void loadReport()
})
onBeforeUnmount(() => {
  stop()
})
</script>

<template>
  <div class="container page">
    <!-- 运行中：顶部细进度条 -->
    <RouterLink
      v-if="hasActiveRun && progress"
      to="/progress"
      class="strip"
      :class="{ 'strip--stale': connection === 'stale' || connection === 'offline' }"
    >
      <span class="strip__main">
        <span class="strip__dot" aria-hidden="true"></span>
        <span class="strip__phase">采集进行中 · {{ stripPhase }}</span>
        <span v-if="progress.base.total === 0" class="strip__count">无可运行来源/配置待验证</span>
        <span v-else class="strip__count num">{{ formatNumber(progress.base.terminal) }} / {{ formatNumber(progress.base.total) }}</span>
        <ProgressBar class="strip__bar" :progress="progress.base.progress" :total="progress.base.total" thin :show-meta="false" />
        <span class="strip__more">查看运行详情 →</span>
      </span>
      <span v-if="connection === 'stale' || connection === 'offline'" class="strip__warn small">
        连接中断，进度可能滞后 · 最后更新于 {{ updatedLabel }}
      </span>
    </RouterLink>

    <header class="page-head">
      <div class="spread">
        <div>
          <h1 class="page-title">今日鸡蛋</h1>
          <p class="page-desc">
            每日 AI 免费福利简报：今日重点可领、新增与变更、即将过期、待验证情报。公开内容无需登录；领取与注册由你自行完成。
          </p>
        </div>
        <div class="seg" role="group" aria-label="数据范围">
          <button class="seg__btn" type="button" :class="{ 'is-active': mode === 'report' }" @click="switchMode('report')">今日简报</button>
          <button class="seg__btn" type="button" :class="{ 'is-active': mode === 'all' }" @click="switchMode('all')">全部有效福利</button>
        </div>
      </div>
    </header>

    <div v-if="newReport" class="banner banner--accent">
      <span class="banner__body">有新的简报已发布：{{ formatDate(newReport.report_date) }} 简报 v{{ newReport.version }}。</span>
      <button class="btn btn--sm btn--primary" type="button" @click="applyNewReport">查看新简报</button>
    </div>

    <div class="card">
      <div class="filters">
        <FilterSelect v-model="filters.category" label="分类" :options="categoryOpts" />
        <FilterSelect v-model="filters.grade" label="验证等级" :options="GRADE_OPTIONS" />
        <FilterSelect
          v-model="filters.status"
          label="活动状态"
          :options="mode === 'all' ? STATUS_OPTIONS_ALL : STATUS_OPTIONS_REPORT"
        />
        <FilterSelect v-model="filters.newUpdated" label="新增 / 更新" :options="NEW_UPDATED_OPTIONS" />
        <SearchBox v-model="filters.q" label="关键字" placeholder="标题、说明、产品、模型" />
        <button v-if="filterActive" class="btn" type="button" @click="clearFilters">清除筛选</button>
      </div>
    </div>

    <template v-if="mode === 'report'">
      <div v-if="reportLoading && !report" class="loading">正在加载今日简报…</div>

      <div v-else-if="reportError && !report" class="banner banner--danger" role="alert">
        <span class="banner__body">无法加载简报：{{ reportError }}</span>
        <button class="btn btn--sm" type="button" @click="loadReport">重试</button>
      </div>

      <template v-else-if="report">
        <section class="card rhead" aria-label="简报信息">
          <div class="spread">
            <div class="stack">
              <h2 class="rhead__title">
                {{ formatDate(report.report_date) }} 简报
                <span class="chip">v{{ report.version }}</span>
                <span v-if="report.is_partial" class="badge badge--warning">部分报告</span>
              </h2>
              <p class="small muted">
                生成于 {{ formatDateTime(report.generated_at) }} · 数据截止 {{ formatDateTime(report.data_cutoff) }} · 发布于
                {{ formatDateTime(report.published_at) }}
              </p>
              <p v-if="!isToday" class="small rhead__not-today">
                最近一次简报不是今天发布的：今日简报尚未生成，以下为最近一次发布的内容。
              </p>
            </div>
            <RouterLink to="/reports" class="btn btn--sm">历史简报</RouterLink>
          </div>
          <p v-if="report.digest" class="rhead__digest break">{{ report.digest }}</p>
          <div v-if="report.is_partial" class="banner banner--warn">
            <div class="banner__body">
              <strong>本次简报为部分报告（采集覆盖不足）。</strong>部分消息来源未能完成检查，可能存在遗漏，不能据此认为没有新福利。
              <ul v-if="report.gaps.length > 0" class="rhead__gaps">
                <li v-for="(gap, i) in report.gaps" :key="i" class="break">覆盖缺口：{{ gap }}</li>
              </ul>
            </div>
          </div>
        </section>

        <ReportSections :report="report" :filters="filters" snapshot>
          <template #clear>
            <button class="btn btn--sm" type="button" @click="clearFilters">清除筛选</button>
          </template>
        </ReportSections>

        <p class="center small muted">
          链接仅验证公告与可达性，系统未实际领取。活动状态可能变化，详情页显示当前状态。
        </p>
      </template>

      <EmptyState
        v-else
        title="尚未发布简报"
        description="系统还没有发布过任何简报。每日采集完成后会自动生成；你可以查看当前采集进度，或稍后刷新。"
      >
        <RouterLink to="/progress" class="btn">查看采集进度</RouterLink>
        <button class="btn btn--primary" type="button" @click="loadReport">刷新</button>
      </EmptyState>
    </template>

    <template v-else>
      <section class="card" aria-label="全部有效福利">
        <div class="section__head">
          <h2 class="section__title">全部有效福利</h2>
          <span v-if="allPage" class="section__count">{{ formatNumber(allPage.total) }} 条</span>
          <p class="section__desc">
            实时数据（非简报快照）：当前仍有效的福利；已结束的活动仅在状态筛选为"已结束"时显示。排序仅作用于当前页。
          </p>
        </div>

        <div v-if="allLoading" class="loading">正在加载福利列表…</div>
        <div v-else-if="allError" class="banner banner--danger" role="alert">
          <span class="banner__body">无法加载福利列表：{{ allError }}</span>
          <button class="btn btn--sm" type="button" @click="loadAll">重试</button>
        </div>
        <template v-else-if="allPage">
          <EmptyState
            v-if="allPage.items.length === 0"
            title="没有符合条件的福利"
            description="当前没有匹配筛选条件的有效福利。"
            compact
          >
            <button v-if="filterActive" class="btn btn--sm" type="button" @click="clearFilters">清除筛选</button>
          </EmptyState>
          <div v-else class="stack">
            <OfferCard v-for="offer in allSorted" :key="offer.id" :offer="offer" />
          </div>
          <Pagination :page="allPage.page" :page-size="allPage.page_size" :total="allPage.total" @change="onAllPageChange" />
        </template>
      </section>
    </template>
  </div>
</template>

<style scoped>
.strip {
  display: flex;
  flex-direction: column;
  gap: 4px;
  padding: 8px 14px;
  border-radius: var(--radius-sm);
  border: 1px solid var(--accent-border);
  background: var(--accent-soft);
  color: var(--accent-strong);
  text-decoration: none;
}
.strip:hover {
  text-decoration: none;
  border-color: var(--accent);
}
.strip--stale {
  border-color: var(--warning-border);
  background: var(--warning-bg);
  color: var(--warning);
}
.strip__main {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px 12px;
}
.strip__dot {
  width: 8px;
  height: 8px;
  border-radius: 50%;
  background: currentColor;
  animation: strip-pulse 1.6s ease-in-out infinite;
  flex: none;
}
@keyframes strip-pulse {
  50% { opacity: 0.35; }
}
.strip__phase {
  font-weight: 600;
  font-size: 14px;
}
.strip__count {
  font-size: 14px;
}
.strip__bar {
  flex: 1 1 120px;
  min-width: 80px;
}
.strip__more {
  font-size: 13px;
  white-space: nowrap;
}
.strip__warn {
  color: inherit;
}
.rhead__title {
  font-size: 20px;
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
}
.rhead__not-today {
  color: var(--warning);
}
.rhead__digest {
  margin-top: 12px;
  padding: 10px 12px;
  border-left: 3px solid var(--accent-border);
  background: var(--surface-2);
  border-radius: 0 var(--radius-sm) var(--radius-sm) 0;
  color: var(--text-2);
}
.rhead__gaps {
  margin-top: 6px;
  display: flex;
  flex-direction: column;
  gap: 2px;
}
</style>
