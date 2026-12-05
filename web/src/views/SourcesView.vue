<script setup lang="ts">
import { computed, ref, shallowRef, watch } from 'vue'
import { getSourceSummary, listSources } from '../api'
import type { Page, SourceSummary, SourcesSummary } from '../api/types'
import { HEALTH_LABELS, HEALTH_TONE, LIFECYCLE_LABELS, LIFECYCLE_TONE, SOURCE_LIFECYCLE_OPTIONS, type BadgeTone } from '../utils/labels'
import { formatDateTime, formatNumber } from '../utils/format'
import { errorMessage } from '../utils/errors'
import type { SelectOption } from '../utils/ui'
import FilterSelect from '../components/FilterSelect.vue'
import Pagination from '../components/Pagination.vue'
import SearchBox from '../components/SearchBox.vue'
import StatTile from '../components/StatTile.vue'
import StatusBadge from '../components/StatusBadge.vue'

/** 消息源（公开、脱敏只读）：汇总 + 分页列表；管理入口跳转 /admin（需要口令） */
const PAGE_SIZE = 50

const summary = shallowRef<SourcesSummary | null>(null)
const summaryError = ref<string | null>(null)

const items = shallowRef<SourceSummary[]>([])
const total = ref(0)
const pageNum = ref(1)
const loading = ref(true)
const error = ref<string | null>(null)
const category = ref('')
const lifecycle = ref('')
const q = ref('')
let seq = 0

async function loadSummary(): Promise<void> {
  try {
    summary.value = await getSourceSummary()
    summaryError.value = null
  } catch (err) {
    summaryError.value = errorMessage(err)
  }
}

async function load(): Promise<void> {
  const current = ++seq
  loading.value = true
  error.value = null
  try {
    const result: Page<SourceSummary> = await listSources({
      category: category.value,
      lifecycle: lifecycle.value,
      q: q.value.trim(),
      page: pageNum.value,
      page_size: PAGE_SIZE,
    })
    if (current !== seq) return
    items.value = result.items
    total.value = result.total
    pageNum.value = result.page
  } catch (err) {
    if (current !== seq) return
    error.value = errorMessage(err)
  } finally {
    if (current === seq) loading.value = false
  }
}

watch(
  [category, lifecycle, q],
  () => {
    pageNum.value = 1
    void load()
  },
  { immediate: true },
)
void loadSummary()

function onPageChange(next: number): void {
  pageNum.value = next
  void load()
}

const lifecycleOptions = computed<SelectOption[]>(() => [{ value: '', label: '全部生命周期' }, ...SOURCE_LIFECYCLE_OPTIONS])

const categoryOptions = computed<SelectOption[]>(() => {
  const set = new Set<string>()
  for (const key of Object.keys(summary.value?.by_category ?? {})) set.add(key)
  for (const item of items.value) {
    const c = item.category?.trim()
    if (c) set.add(c)
  }
  return [{ value: '', label: '全部分类' }, ...Array.from(set).sort((a, b) => a.localeCompare(b, 'zh-CN')).map(c => ({ value: c, label: c }))]
})

const categoryRows = computed(() => {
  const byCategory = summary.value?.by_category ?? {}
  return Object.entries(byCategory)
    .map(([name, v]) => ({ name, total: v?.total ?? 0, enabled: v?.enabled ?? 0, ready: v?.ready ?? 0, candidates: v?.candidates ?? 0, unavailable: v?.unavailable ?? 0 }))
    .sort((a, b) => b.total - a.total || a.name.localeCompare(b.name, 'zh-CN'))
})

function lifecycleTone(value: string): BadgeTone {
  return LIFECYCLE_TONE[value] ?? 'neutral'
}
function healthTone(value: string): BadgeTone {
  return HEALTH_TONE[value] ?? 'muted'
}
</script>

<template>
  <div class="container page">
    <header class="page-head">
      <div class="spread">
        <div>
          <h1 class="page-title">消息源</h1>
          <p class="page-desc">
            公开页面只显示脱敏信息：来源分类、生命周期、健康状态与检查间隔。不包含具体抓取地址、账号标识或任何凭据。
          </p>
        </div>
        <RouterLink to="/admin" class="btn">管理入口</RouterLink>
      </div>
    </header>

    <template v-if="summary">
      <div class="stat-grid">
        <StatTile label="候选来源" :value="summary.totals.candidates" />
        <StatTile label="已启用" :value="summary.totals.enabled" tone="success" />
        <StatTile label="已就绪" :value="summary.totals.ready" />
        <StatTile label="今日到期" :value="summary.totals.due_today" />
        <StatTile label="已验证可用" :value="summary.totals.verified_usable" tone="success" />
      </div>
      <div class="card">
        <h2 class="card__title">按分类汇总</h2>
        <div class="table-wrap">
          <table class="table table--compact">
            <thead>
              <tr><th>分类</th><th class="num">总数</th><th class="num">已启用</th><th class="num">已就绪</th><th class="num">候选</th><th class="num">不可用</th></tr>
            </thead>
            <tbody>
              <tr v-for="row in categoryRows" :key="row.name">
                <td>{{ row.name }}</td>
                <td class="num">{{ formatNumber(row.total) }}</td>
                <td class="num">{{ formatNumber(row.enabled) }}</td>
                <td class="num">{{ formatNumber(row.ready) }}</td>
                <td class="num">{{ formatNumber(row.candidates) }}</td>
                <td class="num">{{ formatNumber(row.unavailable) }}</td>
              </tr>
            </tbody>
          </table>
        </div>
      </div>
    </template>
    <div v-else-if="summaryError" class="banner banner--warn">
      <span class="banner__body">汇总信息暂不可用：{{ summaryError }}</span>
      <button class="btn btn--sm" type="button" @click="loadSummary">重试</button>
    </div>

    <div class="card">
      <div class="filters">
        <FilterSelect v-model="category" label="分类" :options="categoryOptions" />
        <FilterSelect v-model="lifecycle" label="生命周期" :options="lifecycleOptions" />
        <SearchBox v-model="q" label="关键字" placeholder="来源名称、主机名、产品" />
      </div>
    </div>

    <div class="card">
      <div v-if="loading && items.length === 0" class="loading">正在加载消息源…</div>

      <div v-else-if="error" class="banner banner--danger" role="alert">
        <span class="banner__body">无法加载消息源列表：{{ error }}</span>
        <button class="btn btn--sm" type="button" @click="load">重试</button>
      </div>

      <template v-else>
        <p v-if="items.length === 0" class="small muted">没有符合条件的消息源。</p>
        <div v-else class="table-wrap">
          <table class="table table--compact">
            <thead>
              <tr>
                <th>名称</th>
                <th>分类</th>
                <th>地区</th>
                <th>优先级</th>
                <th>生命周期</th>
                <th>健康</th>
                <th>已启用</th>
                <th>验证状态</th>
                <th class="num">检查间隔</th>
                <th>最近成功</th>
                <th>最近失败</th>
                <th>产品</th>
              </tr>
            </thead>
            <tbody>
              <tr v-for="item in items" :key="item.id">
                <td>
                  <div class="src__name break">{{ item.name }}</div>
                  <div v-if="item.host" class="small muted mono break">{{ item.host }}</div>
                  <div v-else-if="item.is_account_target" class="small muted">账号类来源（不显示具体账号）</div>
                  <div class="small muted mono">{{ item.id }}</div>
                </td>
                <td><span class="chip">{{ item.category }}</span></td>
                <td>{{ item.region ?? '—' }}</td>
                <td>{{ item.priority }}</td>
                <td><StatusBadge :label="LIFECYCLE_LABELS[item.lifecycle] ?? item.lifecycle" :tone="lifecycleTone(item.lifecycle)" /></td>
                <td><StatusBadge :label="HEALTH_LABELS[item.health] ?? item.health" :tone="healthTone(item.health)" /></td>
                <td>{{ item.enabled ? '是' : '否' }}</td>
                <td class="break" :title="item.verification_note ?? undefined">
                  {{ item.verification_status }}
                  <span v-if="item.verification_note" class="small muted">· {{ item.verification_note }}</span>
                </td>
                <td class="num nowrap">{{ formatNumber(item.check_interval_hours, '—') }} 小时</td>
                <td class="nowrap small muted">{{ item.last_success_at ? formatDateTime(item.last_success_at) : '从未' }}</td>
                <td class="nowrap small muted">
                  <template v-if="item.last_failure_at">{{ formatDateTime(item.last_failure_at) }}<span v-if="item.last_error_category"> · {{ item.last_error_category }}</span></template>
                  <template v-else>—</template>
                </td>
                <td class="break">{{ item.product ?? '—' }}</td>
              </tr>
            </tbody>
          </table>
        </div>
        <Pagination :page="pageNum" :page-size="PAGE_SIZE" :total="total" @change="onPageChange" />
      </template>
    </div>
  </div>
</template>

<style scoped>
.src__name {
  font-weight: 600;
  min-width: 160px;
}
</style>
