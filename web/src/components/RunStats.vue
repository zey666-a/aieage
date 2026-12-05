<script setup lang="ts">
import { computed } from 'vue'
import type { AnomalyStats, BaseStats, DerivedStats, UsageStats } from '../api/types'
import { TASK_KIND_LABELS } from '../utils/labels'
import { formatNumber, formatPercent } from '../utils/format'
import ProgressBar from './ProgressBar.vue'
import StatTile from './StatTile.vue'

/**
 * 运行统计块（当前进度页与运行详情页共用）。
 * 基础进度 = 已进入终态的基础任务 T / 冻结分母 N，是处理进度而不是成功率；
 * 原始来源成功率、替代渠道覆盖单独展示；派生任务独立统计，不改变分母。
 */
const props = withDefaults(
  defineProps<{
    base: BaseStats
    derived: DerivedStats
    usage: UsageStats
    anomalies: AnomalyStats
    provisional?: { offers: number; clues: number; verifications_pending: number } | null
  }>(),
  { provisional: null },
)

const progressText = computed(() =>
  props.base.total > 0 ? `${formatNumber(props.base.terminal)} / ${formatNumber(props.base.total)}` : null,
)

interface KindRow {
  kind: string
  label: string
  total: number
  terminal: number
}
const derivedRows = computed<KindRow[]>(() =>
  Object.entries(props.derived?.by_kind ?? {})
    .map(([kind, v]) => ({ kind, label: TASK_KIND_LABELS[kind] ?? kind, total: v?.total ?? 0, terminal: v?.terminal ?? 0 }))
    .sort((a, b) => b.total - a.total || a.kind.localeCompare(b.kind)),
)

const promptUnknown = computed(() => props.usage.prompt_tokens === null)
const completionUnknown = computed(() => props.usage.completion_tokens === null)
const coverageUnknown = computed(() => props.base.coverage_rate === null)
const alternativeUnknown = computed(() => props.base.alternative_rate === null)
</script>

<template>
  <section class="card runstats" aria-label="运行统计">
    <div class="stat-group">
      <h2 class="stat-group__title">基础任务处理进度</h2>
      <ProgressBar
        :progress="base.progress"
        :total="base.total"
        large
        :text="progressText"
        label="已进入终态的基础任务 T / 冻结的到期来源 N"
      />
      <p class="small muted">
        这是<strong>处理进度</strong>，不是成功率：终态包括完成、部分、失败、终止、延期。分母 N 在运行开始时冻结，派生任务不会改变它。
      </p>
    </div>

    <div class="stat-group">
      <h3 class="stat-group__title">进行中</h3>
      <div class="stat-grid">
        <StatTile label="运行中" :value="base.running" tone="info" />
        <StatTile label="排队中" :value="base.queued" />
        <StatTile label="等待中" :value="base.waiting" />
        <StatTile label="恢复中" :value="base.recovering" tone="warning" />
        <StatTile label="审查中" :value="base.reviewing" />
        <StatTile label="已发起工具调用" :value="base.attempted" sub="实际发起过工具调用的基础任务" />
      </div>
    </div>

    <div class="stat-group">
      <h3 class="stat-group__title">终态明细 <span class="small muted">合计 T = {{ formatNumber(base.terminal) }}</span></h3>
      <div class="stat-grid">
        <StatTile label="完成 · 发现福利" :value="base.with_offers" tone="success" />
        <StatTile label="完成 · 无福利" :value="base.without_offers" />
        <StatTile label="经替代渠道完成" :value="base.via_alternative" tone="success" sub="原来源失败，经替代渠道完成检查" />
        <StatTile label="部分完成" :value="base.partial" tone="warning" />
        <StatTile label="失败" :value="base.failed" tone="danger" />
        <StatTile label="已终止" :value="base.terminated" tone="orange" sub="监督强制终止" />
        <StatTile label="延期" :value="base.deferred" tone="muted" sub="预算或时间不足，未执行" />
        <StatTile label="已进入终态 T" :value="base.terminal" />
      </div>
    </div>

    <div class="stat-group">
      <h3 class="stat-group__title">覆盖情况</h3>
      <div class="stat-grid">
        <StatTile
          label="原始来源成功率"
          :value="formatPercent(base.coverage_rate)"
          :tone="coverageUnknown ? 'unknown' : 'success'"
          :sub="coverageUnknown ? '服务端未提供' : '原始成功检查数 ÷ N'"
        />
        <StatTile
          label="替代渠道覆盖"
          :value="formatPercent(base.alternative_rate)"
          :tone="alternativeUnknown ? 'unknown' : 'success'"
          :sub="alternativeUnknown ? '服务端未提供' : '替代覆盖 ÷ N，单独列出'"
        />
        <StatTile label="未到期" :value="base.not_due" sub="不在本轮应执行集合内" />
        <StatTile label="已禁用" :value="base.disabled" />
        <StatTile label="待验证" :value="base.pending_verification" />
        <StatTile label="候选来源" :value="base.candidates" />
      </div>
    </div>

    <div class="stat-group">
      <h3 class="stat-group__title">
        派生任务
        <span class="small muted">已处理 {{ formatNumber(derived.terminal) }} / {{ formatNumber(derived.total) }}，独立于基础分母</span>
      </h3>
      <div class="stat-grid">
        <StatTile label="派生任务总数" :value="derived.total" />
        <StatTile label="已进入终态" :value="derived.terminal" />
        <StatTile label="预算不足延期" :value="derived.budget_deferred" tone="muted" />
      </div>
      <div v-if="derivedRows.length > 0" class="table-wrap">
        <table class="table table--compact">
          <thead>
            <tr><th>类型</th><th class="num">总数</th><th class="num">已终态</th></tr>
          </thead>
          <tbody>
            <tr v-for="row in derivedRows" :key="row.kind">
              <td>{{ row.label }}<span class="small muted mono"> {{ row.kind }}</span></td>
              <td class="num">{{ formatNumber(row.total) }}</td>
              <td class="num">{{ formatNumber(row.terminal) }}</td>
            </tr>
          </tbody>
        </table>
      </div>
      <p v-else class="small muted">尚无派生任务。</p>
    </div>

    <div v-if="provisional" class="stat-group">
      <h3 class="stat-group__title">暂定结果 <span class="chip chip--accent">临时</span></h3>
      <p class="small muted">运行中发现的福利是临时结果，最终简报以发布的持久化快照为准。</p>
      <div class="stat-grid">
        <StatTile label="已发现福利（暂定）" :value="provisional.offers" tone="accent" />
        <StatTile label="线索" :value="provisional.clues" />
        <StatTile label="待核验" :value="provisional.verifications_pending" tone="warning" />
      </div>
    </div>

    <div class="stat-group">
      <h3 class="stat-group__title">模型与工具用量 <span class="small muted">来自模型服务实际返回的 usage</span></h3>
      <div class="stat-grid">
        <StatTile label="模型调用" :value="usage.llm_calls" />
        <StatTile label="输入 Token" :value="formatNumber(usage.prompt_tokens)" :tone="promptUnknown ? 'unknown' : 'neutral'" :sub="promptUnknown ? '未知 / 缺失' : undefined" />
        <StatTile label="输出 Token" :value="formatNumber(usage.completion_tokens)" :tone="completionUnknown ? 'unknown' : 'neutral'" :sub="completionUnknown ? '未知 / 缺失' : undefined" />
        <StatTile
          label="缺少用量的调用"
          :value="usage.calls_without_usage"
          :tone="usage.calls_without_usage > 0 ? 'warning' : 'neutral'"
          sub="这些调用的 Token 消耗未知，合计偏小"
        />
        <StatTile label="搜索调用" :value="usage.search_calls" />
        <StatTile label="HTTP 调用" :value="usage.http_calls" />
        <StatTile label="浏览器调用" :value="usage.browser_calls" />
      </div>
    </div>

    <div class="stat-group">
      <h3 class="stat-group__title">异常与干预</h3>
      <div class="stat-grid">
        <StatTile label="纠偏 / 干预次数" :value="anomalies.interventions" tone="orange" />
        <StatTile label="恢复尝试" :value="anomalies.recovery_attempts" />
        <StatTile label="恢复成功" :value="anomalies.recovery_succeeded" tone="success" />
        <StatTile label="强制终止" :value="anomalies.terminated" tone="orange" />
      </div>
    </div>
  </section>
</template>

<style scoped>
.runstats {
  display: flex;
  flex-direction: column;
  gap: 20px;
}
</style>
