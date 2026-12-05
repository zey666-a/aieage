<script setup lang="ts">
import { onBeforeUnmount, ref, shallowRef, watch } from 'vue'
import { listDeliveries } from '../../api'
import type { Delivery, Page } from '../../api/types'
import { UNAUTHORIZED_EVENT } from '../../api/client'
import { MAIL_STATUS_LABELS, MAIL_STATUS_TONE, type BadgeTone } from '../../utils/labels'
import { formatDateTime } from '../../utils/format'
import { errorMessage } from '../../utils/errors'
import Pagination from '../Pagination.vue'
import StatusBadge from '../StatusBadge.vue'

/** 投递历史（GET /api/admin/mail/deliveries）。仅在服务端确认会话有效后由父组件挂载 */
const PAGE_SIZE = 20

const items = shallowRef<Delivery[]>([])
const total = ref(0)
const pageNum = ref(1)
const loading = ref(true)
const error = ref<string | null>(null)
const reportFilter = ref('')
const appliedReport = ref('')
let seq = 0

async function load(): Promise<void> {
  const current = ++seq
  loading.value = true
  error.value = null
  try {
    const result: Page<Delivery> = await listDeliveries({
      report_id: appliedReport.value || undefined,
      page: pageNum.value,
      page_size: PAGE_SIZE,
    })
    if (current !== seq) return
    items.value = result.items
    total.value = result.total
    pageNum.value = result.page
  } catch (err) {
    if (current !== seq) return
    items.value = []
    total.value = 0
    error.value = errorMessage(err)
  } finally {
    if (current === seq) loading.value = false
  }
}

watch(
  [pageNum, appliedReport],
  () => {
    void load()
  },
  { immediate: true },
)

function applyFilter(): void {
  const value = reportFilter.value.trim()
  pageNum.value = 1
  appliedReport.value = value
}

function onPageChange(next: number): void {
  pageNum.value = next
}

// 会话失效时立即丢弃内存中的收件地址
function clear(): void {
  items.value = []
  total.value = 0
}
if (typeof window !== 'undefined') {
  window.addEventListener(UNAUTHORIZED_EVENT, clear)
  onBeforeUnmount(() => window.removeEventListener(UNAUTHORIZED_EVENT, clear))
}

function toneOf(status: Delivery['status']): BadgeTone {
  return (MAIL_STATUS_TONE[status] as BadgeTone | undefined) ?? 'muted'
}
</script>

<template>
  <section class="card stack" aria-label="发送历史">
    <div class="spread">
      <h2 class="card__title deliv__title">发送历史</h2>
      <form class="row" @submit.prevent="applyFilter">
        <label class="control">
          <span class="control__label">按报告 ID 筛选</span>
          <input v-model="reportFilter" class="input deliv__filter" placeholder="留空显示全部" autocomplete="off" />
        </label>
        <button class="btn btn--sm" type="submit">筛选</button>
      </form>
    </div>

    <div v-if="loading" class="loading">正在加载发送记录…</div>
    <div v-else-if="error" class="banner banner--danger" role="alert">
      <span class="banner__body">无法加载发送记录：{{ error }}</span>
      <button class="btn btn--sm" type="button" @click="load">重试</button>
    </div>
    <template v-else>
      <p v-if="items.length === 0" class="small muted">没有发送记录。</p>
      <div v-else class="table-wrap">
        <table class="table table--compact">
          <thead>
            <tr>
              <th>创建时间</th>
              <th>报告</th>
              <th>收件地址</th>
              <th>状态</th>
              <th class="num">尝试</th>
              <th>最近错误</th>
              <th>下次尝试</th>
              <th>发送时间</th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="d in items" :key="d.id">
              <td class="nowrap small muted">{{ formatDateTime(d.created_at) }}</td>
              <td class="nowrap">
                <RouterLink :to="`/reports/${encodeURIComponent(d.report_id)}`" class="mono deliv__report">{{ d.report_id }}</RouterLink>
              </td>
              <td class="break">{{ d.recipient_email }}</td>
              <td>
                <StatusBadge
                  :label="(MAIL_STATUS_LABELS[d.status] as string | undefined) ?? d.status"
                  :tone="toneOf(d.status)"
                  :title="d.status === 'uncertain' ? '发送结果不确定：系统不会自动重发，请核实后再处理' : undefined"
                />
              </td>
              <td class="num">{{ d.attempts }}</td>
              <td class="break small">{{ d.last_error ?? '—' }}</td>
              <td class="nowrap small muted">{{ d.next_attempt_at ? formatDateTime(d.next_attempt_at) : '—' }}</td>
              <td class="nowrap small muted">{{ d.sent_at ? formatDateTime(d.sent_at) : '—' }}</td>
            </tr>
          </tbody>
        </table>
      </div>
      <Pagination :page="pageNum" :page-size="PAGE_SIZE" :total="total" @change="onPageChange" />
    </template>
  </section>
</template>

<style scoped>
.deliv__title {
  margin-bottom: 0;
}
.deliv__filter {
  min-width: 200px;
}
.deliv__report {
  max-width: 140px;
  display: inline-block;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  vertical-align: bottom;
}
</style>
