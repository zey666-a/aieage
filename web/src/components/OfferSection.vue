<script setup lang="ts">
import { computed } from 'vue'
import type { OfferView } from '../api/types'
import EmptyState from './EmptyState.vue'
import OfferCard from './OfferCard.vue'

/**
 * 简报的一个分区：固定顺序 ① 重点可领 ② 新增/变更 ③ 即将过期 ④ 待验证。
 * 区分三种空：本身为空（文案因报告是否完整而不同）、被筛选条件过滤为空。
 */
const props = withDefaults(
  defineProps<{
    index: number
    title: string
    description?: string
    offers: OfferView[]
    emptyTitle: string
    emptyDescription?: string
    unverified?: boolean
    snapshot?: boolean
    /** 分区原本有内容，但筛选后为空 */
    filteredOut?: boolean
    /** 分区原始数量（筛选前） */
    total?: number
  }>(),
  { description: '', emptyDescription: '', unverified: false, snapshot: false, filteredOut: false, total: 0 },
)

const countText = computed(() => {
  if (props.filteredOut) return `0 / ${props.total} 条（筛选后）`
  return `${props.offers.length} 条`
})

const emptyTitle = computed(() => (props.filteredOut ? '没有符合筛选条件的福利' : props.emptyTitle))
const emptyDescription = computed(() => (props.filteredOut ? '调整或清除筛选条件后可查看本分区的全部内容。' : props.emptyDescription))
</script>

<template>
  <section class="section" :aria-labelledby="`offer-section-${index}`">
    <div class="section__head">
      <span class="section__index" aria-hidden="true">{{ index }}</span>
      <h2 class="section__title" :id="`offer-section-${index}`">{{ title }}</h2>
      <span class="section__count">{{ countText }}</span>
      <p v-if="description" class="section__desc">{{ description }}</p>
    </div>
    <div class="section__body">
      <OfferCard
        v-for="offer in offers"
        :key="offer.id"
        :offer="offer"
        :unverified="unverified"
        :snapshot="snapshot"
      />
      <EmptyState v-if="offers.length === 0" :title="emptyTitle" :description="emptyDescription" compact />
    </div>
  </section>
</template>
