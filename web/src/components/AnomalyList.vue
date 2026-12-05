<script setup lang="ts">
import { computed } from 'vue'
import type { AnomalyView } from '../api/types'
import { taskStatusLabel, taskStatusTone } from '../utils/labels'
import { displayUrl, formatDateTime, safeUrl } from '../utils/format'
import StatusBadge from './StatusBadge.vue'

/** 故障与处理过程列表：桌面为表格，手机为卡片；放在运行/简报详情的最下方 */
interface AnomalyVm {
  a: AnomalyView
  href: string | null
  linkText: string
  at: string
}

const props = withDefaults(defineProps<{ items: AnomalyView[]; title?: string }>(), { title: '' })

const rows = computed<AnomalyVm[]>(() =>
  props.items.map(a => ({
    a,
    href: safeUrl(a.url),
    linkText: displayUrl(a.url, 44),
    at: formatDateTime(a.at),
  })),
)

const recoveredCount = computed(() => props.items.filter(a => a.recovered).length)
</script>

<template>
  <div class="anoms">
    <div v-if="title" class="spread anoms__head">
      <h3 class="anoms__title">{{ title }}</h3>
      <span v-if="rows.length > 0" class="small muted">共 {{ rows.length }} 条 · 已恢复 {{ recoveredCount }} 条</span>
    </div>
    <p v-if="rows.length === 0" class="anoms__empty small muted">无异常记录。</p>

    <div v-else class="table-wrap anoms__table">
      <table class="table table--compact">
        <thead>
          <tr>
            <th>来源</th>
            <th>类别</th>
            <th>问题</th>
            <th>页面</th>
            <th class="num">尝试</th>
            <th>恢复</th>
            <th>处理结果</th>
            <th>任务状态</th>
            <th>时间</th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="row in rows" :key="row.a.id">
            <td class="break">{{ row.a.source_name ?? '—' }}</td>
            <td><span class="chip">{{ row.a.category }}</span></td>
            <td class="break anoms__msg">{{ row.a.message }}</td>
            <td class="break">
              <a v-if="row.href" :href="row.href" target="_blank" rel="noopener noreferrer nofollow" :title="row.a.url ?? undefined">{{ row.linkText }}</a>
              <span v-else class="muted">—</span>
            </td>
            <td class="num">{{ row.a.attempts }}</td>
            <td><StatusBadge :label="row.a.recovered ? '已恢复' : '未恢复'" :tone="row.a.recovered ? 'success' : 'danger'" /></td>
            <td class="break">{{ row.a.outcome }}</td>
            <td><StatusBadge :label="taskStatusLabel(row.a.task_status)" :tone="taskStatusTone(row.a.task_status)" /></td>
            <td class="nowrap small muted">{{ row.at }}</td>
          </tr>
        </tbody>
      </table>
    </div>

    <ul v-if="rows.length > 0" class="anoms__cards">
      <li v-for="row in rows" :key="row.a.id" class="anoms__card">
        <div class="spread">
          <strong class="break">{{ row.a.source_name ?? '未知来源' }}</strong>
          <span class="small muted">{{ row.at }}</span>
        </div>
        <p class="anoms__msg break">{{ row.a.message }}</p>
        <div class="row">
          <span class="chip">{{ row.a.category }}</span>
          <StatusBadge :label="row.a.recovered ? '已恢复' : '未恢复'" :tone="row.a.recovered ? 'success' : 'danger'" />
          <StatusBadge :label="taskStatusLabel(row.a.task_status)" :tone="taskStatusTone(row.a.task_status)" />
        </div>
        <p class="small text-2 break">处理结果：{{ row.a.outcome }}（尝试 {{ row.a.attempts }} 次）</p>
        <p v-if="row.href" class="small break">
          页面：<a :href="row.href" target="_blank" rel="noopener noreferrer nofollow">{{ row.linkText }}</a>
        </p>
      </li>
    </ul>
  </div>
</template>

<style scoped>
.anoms {
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.anoms__title {
  font-size: 16px;
}
.anoms__empty {
  margin: 0;
}
.anoms__msg {
  min-width: 180px;
}
.anoms__cards {
  display: none;
}
@media (max-width: 767px) {
  .anoms__table {
    display: none;
  }
  .anoms__cards {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .anoms__card {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 10px 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius-sm);
    background: var(--surface-2);
    font-size: 14px;
  }
  .anoms__msg {
    min-width: 0;
    margin: 0;
  }
}
</style>
