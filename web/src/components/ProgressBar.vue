<script setup lang="ts">
import { computed } from 'vue'

/**
 * 诚实的进度条：宽度严格等于服务端给出的 progress（0..1）。
 * total === 0 时不显示 100%，而是显示"无可运行来源/配置待验证"的空轨道。
 */
const props = withDefaults(
  defineProps<{
    progress: number
    total: number
    label?: string
    text?: string | null
    emptyText?: string
    thin?: boolean
    large?: boolean
    showMeta?: boolean
  }>(),
  {
    label: '',
    text: null,
    emptyText: '无可运行来源/配置待验证',
    thin: false,
    large: false,
    showMeta: true,
  },
)

const isEmpty = computed(() => !(props.total > 0))

const widthPct = computed(() => {
  if (isEmpty.value) return 0
  const p = props.progress
  if (!Number.isFinite(p)) return 0
  return Math.min(100, Math.max(0, p * 100))
})

const rightText = computed(() => {
  if (isEmpty.value) return props.emptyText
  return props.text ?? `${Math.round(widthPct.value)}%`
})
</script>

<template>
  <div class="progress" :class="{ 'progress--thin': thin, 'progress--large': large }">
    <div
      v-if="isEmpty"
      class="progress__track progress__track--empty"
      role="img"
      :aria-label="emptyText"
    ></div>
    <div
      v-else
      class="progress__track"
      role="progressbar"
      aria-valuemin="0"
      aria-valuemax="100"
      :aria-valuenow="Math.round(widthPct)"
      :aria-label="label || '进度'"
    >
      <div class="progress__fill" :style="{ width: `${widthPct}%` }"></div>
    </div>
    <div v-if="showMeta" class="progress__meta">
      <span v-if="label" class="progress__label">{{ label }}</span>
      <span v-if="isEmpty" class="progress__empty">{{ rightText }}</span>
      <span v-else class="progress__text num">{{ rightText }}</span>
    </div>
  </div>
</template>
