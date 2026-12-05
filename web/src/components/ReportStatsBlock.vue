<script setup lang="ts">
import { computed } from 'vue'
import type { ReportStats } from '../api/types'
import { TASK_KIND_LABELS } from '../utils/labels'
import { formatCost, formatDuration, formatNumber, formatPercent } from '../utils/format'
import StatTile from './StatTile.vue'

/**
 * 简报统计块（⑤ 采集与 Agent 统计）：消息源 → Agent → 福利 → 交叉验证 → 模型用量 → 工具。
 * Token / 成本为 null 时显示"未知"；calls_without_usage > 0 时明确标记"缺失"。
 */
const props = defineProps<{ stats: ReportStats }>()

interface KindRow {
  kind: string
  label: string
  total: number
  terminal: number
}
const agentKindRows = computed<KindRow[]>(() =>
  Object.entries(props.stats.agents?.by_kind ?? {})
    .map(([kind, v]) => ({ kind, label: TASK_KIND_LABELS[kind] ?? kind, total: v?.total ?? 0, terminal: v?.terminal ?? 0 }))
    .sort((a, b) => b.total - a.total || a.kind.localeCompare(b.kind)),
)

interface ModelRow {
  model: string
  calls: number
  promptTokens: number
  completionTokens: number
}
const modelRows = computed<ModelRow[]>(() =>
  Object.entries(props.stats.llm?.by_model ?? {})
    .map(([model, v]) => ({ model, calls: v?.calls ?? 0, promptTokens: v?.prompt_tokens ?? 0, completionTokens: v?.completion_tokens ?? 0 }))
    .sort((a, b) => b.calls - a.calls),
)

const llm = computed(() => props.stats.llm)
const hasMissingUsage = computed(() => llm.value.calls_without_usage > 0)
const costUnknown = computed(() => llm.value.cost_usd === null)

/** 交叉验证各项占"已进行验证数"的比例；分母为 0 时显示 — */
function shareOf(part: number): string {
  const performed = props.stats.verification.performed
  if (performed <= 0) return '—'
  return `${formatPercent(part / performed)}`
}
</script>

<template>
  <section class="card rstats" aria-label="采集与 Agent 统计">
    <div class="stat-group">
      <h2 class="stat-group__title">消息源 <span class="small muted">按唯一 Source ID 计数</span></h2>
      <div class="stat-grid">
        <StatTile label="候选" :value="stats.sources.candidates" />
        <StatTile label="已启用" :value="stats.sources.enabled" />
        <StatTile label="到期应检查" :value="stats.sources.due" />
        <StatTile label="实际尝试" :value="stats.sources.attempted" />
        <StatTile label="原始成功" :value="stats.sources.original_success" tone="success" />
        <StatTile label="替代恢复" :value="stats.sources.via_alternative" tone="success" />
        <StatTile label="部分完成" :value="stats.sources.partial" tone="warning" />
        <StatTile label="失败" :value="stats.sources.failed" tone="danger" />
        <StatTile label="强制终止" :value="stats.sources.terminated" tone="orange" />
        <StatTile label="延期" :value="stats.sources.deferred" tone="muted" />
        <StatTile label="未到期" :value="stats.sources.not_due" />
        <StatTile label="已禁用" :value="stats.sources.disabled" />
        <StatTile label="待验证" :value="stats.sources.pending_verification" />
      </div>
      <div class="stat-grid">
        <StatTile label="来源覆盖率" :value="formatPercent(stats.coverage_rate)" :tone="stats.coverage_rate === null ? 'unknown' : 'success'" sub="原始成功检查数 ÷ 到期来源数" />
        <StatTile label="替代渠道覆盖" :value="formatPercent(stats.alternative_rate)" :tone="stats.alternative_rate === null ? 'unknown' : 'success'" sub="单列，未到期与禁用另计" />
      </div>
    </div>

    <div class="stat-group">
      <h3 class="stat-group__title">子 Agent</h3>
      <div class="stat-grid">
        <StatTile label="基础逻辑 Agent" :value="stats.agents.base_logical" />
        <StatTile label="派生 / 专业任务" :value="stats.agents.derived_tasks" />
        <StatTile label="实际执行实例" :value="stats.agents.executed_instances" sub="与活跃 Worker 峰值分开统计" />
        <StatTile label="Worker 峰值" :value="stats.agents.worker_peak" />
      </div>
      <div v-if="agentKindRows.length > 0" class="table-wrap">
        <table class="table table--compact">
          <thead><tr><th>任务类型</th><th class="num">总数</th><th class="num">已终态</th></tr></thead>
          <tbody>
            <tr v-for="row in agentKindRows" :key="row.kind">
              <td>{{ row.label }}<span class="small muted mono"> {{ row.kind }}</span></td>
              <td class="num">{{ formatNumber(row.total) }}</td>
              <td class="num">{{ formatNumber(row.terminal) }}</td>
            </tr>
          </tbody>
        </table>
      </div>
    </div>

    <div class="stat-group">
      <h3 class="stat-group__title">福利发现</h3>
      <div class="stat-grid">
        <StatTile label="新增" :value="stats.offers.new" tone="accent" />
        <StatTile label="更新" :value="stats.offers.updated" tone="info" />
        <StatTile label="已确认" :value="stats.offers.confirmed" tone="success" />
        <StatTile label="待验证" :value="stats.offers.unverified" tone="warning" />
        <StatTile label="冲突" :value="stats.offers.conflicts" tone="danger" />
        <StatTile label="去重" :value="stats.offers.deduped" />
        <StatTile label="额外探索贡献" :value="stats.offers.from_exploration" />
        <StatTile label="新候选来源" :value="stats.offers.new_candidate_sources" />
      </div>
    </div>

    <div class="stat-group">
      <h3 class="stat-group__title">交叉验证 <span class="small muted">分母：已进行验证数 {{ formatNumber(stats.verification.performed) }}</span></h3>
      <div class="stat-grid">
        <StatTile label="已进行验证" :value="stats.verification.performed" />
        <StatTile label="官方确认" :value="stats.verification.official_confirmed" tone="success" :sub="`占已验证 ${shareOf(stats.verification.official_confirmed)}`" />
        <StatTile label="独立交叉验证" :value="stats.verification.independent_cross" tone="success" :sub="`占已验证 ${shareOf(stats.verification.independent_cross)}`" />
        <StatTile label="未找到官方证据" :value="stats.verification.no_official_found" tone="warning" :sub="`占已验证 ${shareOf(stats.verification.no_official_found)}`" />
      </div>
    </div>

    <div class="stat-group">
      <h3 class="stat-group__title">
        模型用量
        <span v-if="hasMissingUsage" class="chip chip--bad">缺失</span>
        <span class="small muted">来自模型服务实际返回的 usage</span>
      </h3>
      <p v-if="hasMissingUsage" class="small rstats__warn">
        有 {{ formatNumber(llm.calls_without_usage) }} 次模型调用没有拿到用量数据，下列 Token 合计偏小（未计入这些调用）。
      </p>
      <div class="stat-grid">
        <StatTile label="模型请求" :value="llm.calls" />
        <StatTile label="失败调用" :value="llm.failed_calls" :tone="llm.failed_calls > 0 ? 'danger' : 'neutral'" />
        <StatTile label="输入 Token" :value="formatNumber(llm.prompt_tokens)" :tone="llm.prompt_tokens === null ? 'unknown' : 'neutral'" :sub="llm.prompt_tokens === null ? '未知 / 缺失' : undefined" />
        <StatTile label="输出 Token" :value="formatNumber(llm.completion_tokens)" :tone="llm.completion_tokens === null ? 'unknown' : 'neutral'" :sub="llm.completion_tokens === null ? '未知 / 缺失' : undefined" />
        <StatTile label="缓存 Token" :value="formatNumber(llm.cached_tokens)" :tone="llm.cached_tokens === null ? 'unknown' : 'neutral'" :sub="llm.cached_tokens === null ? '未知 / 缺失' : undefined" />
        <StatTile label="推理 Token" :value="formatNumber(llm.reasoning_tokens)" :tone="llm.reasoning_tokens === null ? 'unknown' : 'neutral'" :sub="llm.reasoning_tokens === null ? '未知 / 缺失' : undefined" />
        <StatTile label="缺少用量的调用" :value="llm.calls_without_usage" :tone="hasMissingUsage ? 'warning' : 'neutral'" />
        <StatTile label="成本" :value="formatCost(llm.cost_usd)" :tone="costUnknown ? 'unknown' : 'neutral'" :sub="llm.cost_note ?? (costUnknown ? '未知 / 未提供' : undefined)" />
      </div>
      <div v-if="modelRows.length > 0" class="table-wrap">
        <table class="table table--compact">
          <thead><tr><th>模型</th><th class="num">调用</th><th class="num">输入 Token</th><th class="num">输出 Token</th></tr></thead>
          <tbody>
            <tr v-for="row in modelRows" :key="row.model">
              <td class="break">{{ row.model }}</td>
              <td class="num">{{ formatNumber(row.calls) }}</td>
              <td class="num">{{ formatNumber(row.promptTokens) }}</td>
              <td class="num">{{ formatNumber(row.completionTokens) }}</td>
            </tr>
          </tbody>
        </table>
      </div>
    </div>

    <div class="stat-group">
      <h3 class="stat-group__title">工具与运行</h3>
      <div class="stat-grid">
        <StatTile label="HTTP 调用" :value="stats.tools.http_calls" />
        <StatTile label="搜索调用" :value="stats.tools.search_calls" />
        <StatTile label="浏览器调用" :value="stats.tools.browser_calls" />
        <StatTile label="恢复尝试" :value="stats.tools.recovery_attempts" />
        <StatTile label="干预" :value="stats.tools.interventions" tone="orange" />
        <StatTile label="强制终止" :value="stats.tools.terminated" tone="orange" />
        <StatTile label="运行时长" :value="stats.tools.run_seconds === null ? '未知' : formatDuration(stats.tools.run_seconds)" :tone="stats.tools.run_seconds === null ? 'unknown' : 'neutral'" />
      </div>
    </div>
  </section>
</template>

<style scoped>
.rstats {
  display: flex;
  flex-direction: column;
  gap: 20px;
}
.rstats__warn {
  margin: 0;
  padding: 6px 10px;
  border-radius: var(--radius-xs);
  background: var(--warning-bg);
  color: var(--warning);
}
</style>
