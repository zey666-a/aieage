<script setup lang="ts">
import { computed } from 'vue'

const props = defineProps<{ page: number; pageSize: number; total: number }>()
const emit = defineEmits<{ (e: 'change', page: number): void }>()

const pageCount = computed(() => Math.max(1, Math.ceil(props.total / Math.max(1, props.pageSize))))

const rangeText = computed(() => {
  if (props.total <= 0) return '共 0 条'
  const size = Math.max(1, props.pageSize)
  const start = (props.page - 1) * size + 1
  const end = Math.min(props.total, props.page * size)
  return `第 ${start}–${end} 条，共 ${props.total} 条`
})

function go(page: number): void {
  const next = Math.min(pageCount.value, Math.max(1, page))
  if (next !== props.page) emit('change', next)
}
</script>

<template>
  <nav v-if="total > 0" class="pager" aria-label="分页">
    <span class="pager__range">{{ rangeText }}</span>
    <div class="pager__btns">
      <button class="btn btn--ghost btn--sm" type="button" :disabled="page <= 1" @click="go(page - 1)">上一页</button>
      <span class="pager__page">{{ page }} / {{ pageCount }}</span>
      <button class="btn btn--ghost btn--sm" type="button" :disabled="page >= pageCount" @click="go(page + 1)">下一页</button>
    </div>
  </nav>
</template>
