<script setup lang="ts">
import type { BadgeTone } from '../utils/labels'

/** 通用状态徽章：中性 / 成功 / 警告 / 危险 / 信息 / 灰 / 橙 */
withDefaults(defineProps<{ label: string; tone?: BadgeTone; title?: string | null }>(), {
  tone: 'neutral',
  title: null,
})
</script>

<template>
  <span class="badge" :class="`badge--${tone}`" :title="title ?? undefined">{{ label }}</span>
</template>
