<script setup lang="ts">
import { computed } from 'vue'
import type { OfferView, ReportDetail } from '../api/types'
import { isFilterActive, matchesFilters, type OfferFilters } from '../utils/filters'
import EmptyState from './EmptyState.vue'
import OfferSection from './OfferSection.vue'

type SectionKey = keyof ReportDetail['sections']

interface SectionDef {
  key: SectionKey
  title: string
  description: string
}

interface SectionVm {
  index: number
  title: string
  description: string
  unverified: boolean
  all: OfferView[]
  shown: OfferView[]
  filteredOut: boolean
}

/** 固定顺序：① 重点可领 ② 新增/变更 ③ 即将过期 ④ 待验证（统计与异常由父组件排在后面） */
const SECTIONS: ReadonlyArray<SectionDef> = [
  { key: 'key', title: '今日重点可领福利', description: '已确认、时效与价值优先。领取前请核对适用条件与截止时间。' },
  { key: 'new_changed', title: '其他新增 / 变更福利', description: '今日新发现，或发生实质变更（额度、截止延长、资格变化、官方验证补齐等）的福利。' },
  { key: 'expiring', title: '即将过期', description: '近期截止的福利，请在截止前完成领取。' },
  { key: 'unverified', title: '待验证 / 冲突但有价值的情报', description: '尚未完成核验或存在字段冲突，仅供参考，不与已确认福利混淆。' },
]

const props = withDefaults(defineProps<{ report: ReportDetail; filters?: OfferFilters | null; snapshot?: boolean }>(), {
  filters: null,
  snapshot: false,
})

const filtering = computed(() => props.filters !== null && isFilterActive(props.filters))

const sections = computed<SectionVm[]>(() =>
  SECTIONS.map((def, i) => {
    const all: OfferView[] = props.report.sections[def.key] ?? []
    const filters = props.filters
    const shown = filtering.value && filters ? all.filter(offer => matchesFilters(offer, filters)) : all
    return {
      index: i + 1,
      title: def.title,
      description: def.description,
      unverified: def.key === 'unverified',
      all,
      shown,
      filteredOut: filtering.value && all.length > 0 && shown.length === 0,
    }
  }),
)

const totalShown = computed(() => sections.value.reduce((sum, s) => sum + s.shown.length, 0))
const totalAll = computed(() => sections.value.reduce((sum, s) => sum + s.all.length, 0))

const filteredEmptyText = computed(() => `今日简报共有 ${totalAll.value} 条福利，但没有匹配当前筛选条件的内容。`)

/** "今日暂无新增福利" 与 "采集覆盖不足" 使用不同措辞；覆盖缺口（gaps）由父页面展示 */
function emptyTitle(s: SectionVm): string {
  if (s.index === 1) return props.report.is_partial ? '今日暂无新增福利（采集覆盖不完整）' : '今日暂无新增福利'
  if (s.index === 2) return '暂无其他新增或变更'
  if (s.index === 3) return '暂无即将过期的福利'
  return '暂无待验证的情报'
}

function emptyDescription(s: SectionVm): string {
  if (s.index === 1) {
    return props.report.is_partial
      ? '本次简报为部分报告：部分消息来源未能完成检查，可能存在遗漏，不能据此认为今天没有新福利。覆盖缺口见页面顶部说明。'
      : '今天的采集中没有发现新的、可重点领取的福利。可以查看下方其他分区，或等待下一次采集更新。'
  }
  if (s.index === 2) return '今天没有发现其他新增或发生实质变更的福利。'
  if (s.index === 3) return '目前没有即将截止的福利。'
  return '今天没有需要额外提示的待验证或冲突情报。'
}
</script>

<template>
  <div class="rsections">
    <OfferSection
      v-for="s in sections"
      :key="s.index"
      :index="s.index"
      :title="s.title"
      :description="s.description"
      :offers="s.shown"
      :empty-title="emptyTitle(s)"
      :empty-description="emptyDescription(s)"
      :unverified="s.unverified"
      :snapshot="snapshot"
      :filtered-out="s.filteredOut"
      :total="s.all.length"
    />
    <EmptyState
      v-if="filtering && totalAll > 0 && totalShown === 0"
      title="没有符合筛选条件的福利"
      :description="filteredEmptyText"
    >
      <slot name="clear" />
    </EmptyState>
  </div>
</template>

<style scoped>
.rsections {
  display: flex;
  flex-direction: column;
  gap: 16px;
}
@media (min-width: 768px) {
  .rsections {
    gap: 24px;
  }
}
</style>
