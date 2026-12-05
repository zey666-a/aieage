<script setup lang="ts">
import type { Grade } from '../api/types'
import { GRADE_DESCRIPTIONS, GRADE_LABELS } from '../utils/labels'

/**
 * 验证等级徽章：S 深绿 / A 绿 / B 蓝 / C 琥珀 / D 红。
 * 悬停 / 聚焦显示等级说明与服务端给出的 grade_reason（原生 title 提示，纯文本）。
 */
const props = withDefaults(defineProps<{ grade: Grade; reason?: string | null; compact?: boolean }>(), {
  reason: null,
  compact: false,
})

function tooltip(grade: Grade, reason: string | null): string {
  const base = `验证等级 ${grade}：${GRADE_LABELS[grade]}。${GRADE_DESCRIPTIONS[grade]}`
  const extra = reason?.trim()
  return extra ? `${base}\n判定理由：${extra}` : base
}
</script>

<template>
  <span
    class="grade"
    :class="[`grade--${grade}`, { 'grade--compact': compact }]"
    tabindex="0"
    :title="tooltip(grade, props.reason)"
    :aria-label="`验证等级 ${grade}：${GRADE_LABELS[grade]}`"
  >
    <span class="grade__letter" aria-hidden="true">{{ grade }}</span>
    <span v-if="!compact" class="grade__text">{{ GRADE_LABELS[grade] }}</span>
  </span>
</template>
