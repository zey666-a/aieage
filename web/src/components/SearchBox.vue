<script setup lang="ts">
import { onBeforeUnmount, ref, watch } from 'vue'

/** 带防抖的搜索框：输入停止 debounce 毫秒后才通知父组件 */
const props = withDefaults(
  defineProps<{ modelValue: string; label?: string; placeholder?: string; debounce?: number }>(),
  { label: '关键字', placeholder: '输入关键字', debounce: 300 },
)
const emit = defineEmits<{ (e: 'update:modelValue', value: string): void }>()

const inner = ref(props.modelValue)
let timer: ReturnType<typeof setTimeout> | null = null

watch(inner, value => {
  if (timer !== null) clearTimeout(timer)
  timer = setTimeout(() => {
    timer = null
    if (value !== props.modelValue) emit('update:modelValue', value)
  }, props.debounce)
})

// 父组件"清除筛选"时同步回输入框
watch(
  () => props.modelValue,
  value => {
    if (value !== inner.value) inner.value = value
  },
)

onBeforeUnmount(() => {
  if (timer !== null) clearTimeout(timer)
})
</script>

<template>
  <label class="control control--search">
    <span class="control__label">{{ label }}</span>
    <input v-model="inner" class="input" type="search" :placeholder="placeholder" autocomplete="off" />
  </label>
</template>
