<script setup lang="ts">
import { ref, shallowRef, watch } from 'vue'
import { listReports } from '../api'
import type { ReportSummary } from '../api/types'
import { errorMessage } from '../utils/errors'
import { formatDateTime, formatDate, formatNumber } from '../utils/format'
import EmptyState from '../components/EmptyState.vue'
import Pagination from '../components/Pagination.vue'
import StatusBadge from '../components/StatusBadge.vue'

/** 历史简报列表：日期、版本、是否部分报告、各分区数量 */
const PAGE_SIZE = 20

const items = shallowRef<ReportSummary[]>([])
const total = ref(0)
const page = ref(1)
const loading = ref(true)
const error = ref<string | null>(null)
let seq = 0

async function load(): Promise<void> {
  const current = ++seq
  loading.value = true
  error.value = null
  try {
    const result = await listReports({ page: page.value, page_size: PAGE_SIZE })
    if (current !== seq) return
    items.value = result.items
    total.value = result.total
  } catch (err) {
    if (current !== seq) return
    error.value = errorMessage(err)
  } finally {
    if (current === seq) loading.value = false
  }
}

watch(page, () => void load(), { immediate: true })

function onPageChange(next: number): void {
  page.value = next
}
</script>

<template>
  <div class="container page">
    <header class="page-head">
      <h1 class="page-title">历史简报</h1>
      <p class="page-desc">
        每日简报的持久化快照：当日发现即当日记录，不会被后续变化改写。活动当前状态请在福利详情中查看。
      </p>
    </header>

    <div v-if="loading && items.length === 0" class="loading">正在加载简报列表…</div>

    <div v-else-if="error" class="banner banner--danger" role="alert">
      <span class="banner__body">无法加载简报列表：{{ error }}</span>
      <button class="btn btn--sm" type="button" @click="load">重试</button>
    </div>

    <EmptyState
      v-else-if="items.length === 0"
      title="还没有简报"
      description="系统尚未发布过任何简报。每日采集完成后会自动生成并出现在这里。"
    >
      <RouterLink to="/progress" class="btn">查看采集进度</RouterLink>
    </EmptyState>

    <template v-else>
      <div class="card">
        <div class="table-wrap">
          <table class="table">
            <thead>
              <tr>
                <th>日期</th>
                <th>版本</th>
                <th>报告</th>
                <th class="num">重点可领</th>
                <th class="num">新增 / 变更</th>
                <th class="num">即将过期</th>
                <th class="num">待验证</th>
                <th>生成时间</th>
                <th><span class="sr-only">操作</span></th>
              </tr>
            </thead>
            <tbody>
              <tr v-for="item in items" :key="item.id">
                <td>
                  <RouterLink :to="`/reports/${encodeURIComponent(item.id)}`" class="bold nowrap">{{ formatDate(item.report_date) }}</RouterLink>
                </td>
                <td class="num">v{{ item.version }}</td>
                <td>
                  <StatusBadge :label="item.is_partial ? '部分报告' : '完整'" :tone="item.is_partial ? 'warning' : 'success'" />
                </td>
                <td class="num">{{ formatNumber(item.counts.key) }}</td>
                <td class="num">{{ formatNumber(item.counts.new_changed) }}</td>
                <td class="num">{{ formatNumber(item.counts.expiring) }}</td>
                <td class="num">{{ formatNumber(item.counts.unverified) }}</td>
                <td class="nowrap small muted">{{ formatDateTime(item.generated_at) }}</td>
                <td class="nowrap">
                  <RouterLink :to="`/reports/${encodeURIComponent(item.id)}`" class="btn btn--ghost btn--sm">查看</RouterLink>
                </td>
              </tr>
            </tbody>
          </table>
        </div>
      </div>
      <Pagination :page="page" :page-size="PAGE_SIZE" :total="total" @change="onPageChange" />
    </template>
  </div>
</template>
