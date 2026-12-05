<script setup lang="ts" generic="T extends string">
import type { SelectOption } from '../utils/ui'

/** 下拉筛选（受控单选，泛型保证 v-model 的取值类型）；用 :value + change 而不是 v-model */
defineProps<{ modelValue: T; label: string; options: ReadonlyArray<SelectOption>; disabled?: boolean }>()
const emit = defineEmits<{ (e: 'update:modelValue', value: T): void }>()

function onChange(event: Event): void {
  const target = event.target
  if (target instanceof HTMLSelectElement) emit('update:modelValue', target.value as T)
}
</script>

<template>
  <label class="control">
    <span class="control__label">{{ label }}</span>
    <select class="input" :value="modelValue" :disabled="disabled" @change="onChange">
      <option v-for="option in options" :key="option.value" :value="option.value">{{ option.label }}</option>
    </select>
  </label>
</template>
