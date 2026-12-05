<script setup lang="ts">
import type { BadgeTone } from '../utils/labels'

/** 统计卡片：value 为 null 时显示"未知"，并弱化显示 */
const props = withDefaults(
  defineProps<{
    label: string
    value: string | number | null
    sub?: string | null
    tone?: BadgeTone | 'unknown'
    title?: string | null
  }>(),
  { sub: null, tone: 'neutral', title: null },
)
</script>

<template>
  <div class="stat" :class="`stat--${props.tone}`" :title="props.title ?? undefined">
    <div class="stat__value">{{ props.value ?? '未知' }}</div>
    <div class="stat__label">{{ props.label }}</div>
    <div v-if="props.sub" class="stat__sub">{{ props.sub }}</div>
  </div>
</template>
