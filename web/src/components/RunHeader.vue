<script setup lang="ts">
import { computed } from 'vue'
import type { RunInfo } from '../api/types'
import { RUN_PHASE_LABELS, RUN_PHASE_TONE, RUN_STATUS_LABELS, RUN_STATUS_TONE, RUN_TYPE_LABELS } from '../utils/labels'
import { formatDate, formatDateTime } from '../utils/format'
import StatusBadge from './StatusBadge.vue'

/** 运行信息卡：run ID、类型、阶段、状态、开始时间、已用时、结束时间、采集截止、报告链接 */
const props = defineProps<{ run: RunInfo; elapsedText: string }>()

const typeLabel = computed(() => RUN_TYPE_LABELS[props.run.type] ?? props.run.type)
const phaseLabel = computed(() => RUN_PHASE_LABELS[props.run.phase] ?? props.run.phase)
const phaseTone = computed(() => RUN_PHASE_TONE[props.run.phase] ?? 'neutral')
const statusLabel = computed(() => RUN_STATUS_LABELS[props.run.status] ?? props.run.status)
const statusTone = computed(() => RUN_STATUS_TONE[props.run.status] ?? 'neutral')
const reportPath = computed(() => (props.run.report_id ? `/reports/${encodeURIComponent(props.run.report_id)}` : ''))
</script>

<template>
  <section class="card runhead" aria-label="运行信息">
    <div class="spread runhead__top">
      <div class="row">
        <StatusBadge :label="typeLabel" tone="accent" />
        <StatusBadge :label="`阶段：${phaseLabel}`" :tone="phaseTone" />
        <StatusBadge :label="`运行${statusLabel}`" :tone="statusTone" />
        <StatusBadge v-if="run.is_partial === true" label="部分报告" tone="warning" />
      </div>
      <span class="small muted break">
        运行 ID <code class="mono runhead__id">{{ run.id }}</code>
      </span>
    </div>
    <dl class="kv runhead__kv">
      <dt>报告日期</dt>
      <dd>{{ formatDate(run.report_date) }}</dd>
      <dt>开始时间</dt>
      <dd class="num">{{ formatDateTime(run.started_at) }}</dd>
      <dt>已用时</dt>
      <dd class="num">{{ elapsedText }}</dd>
      <template v-if="run.finished_at">
        <dt>结束时间</dt>
        <dd class="num">{{ formatDateTime(run.finished_at) }}</dd>
      </template>
      <template v-if="run.collect_deadline">
        <dt>采集截止</dt>
        <dd class="num">{{ formatDateTime(run.collect_deadline) }}</dd>
      </template>
      <template v-if="reportPath">
        <dt>简报</dt>
        <dd><RouterLink :to="reportPath">查看本次简报 →</RouterLink></dd>
      </template>
    </dl>
    <slot />
  </section>
</template>

<style scoped>
.runhead {
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.runhead__top {
  align-items: flex-start;
}
.runhead__id {
  overflow-wrap: anywhere;
}
.runhead__kv {
  margin: 0;
}
</style>
