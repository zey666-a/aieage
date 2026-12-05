<script setup lang="ts">
import { nextTick } from 'vue'

/**
 * 开关。用 :checked + change（受控），每次切换后把 DOM 状态同步回 modelValue：
 * 父组件乐观更新或等待服务端结果都不会出现"界面已切换但请求失败"的假状态。
 */
const props = withDefaults(defineProps<{ modelValue: boolean; label?: string; disabled?: boolean; title?: string | null }>(), {
  label: '',
  disabled: false,
  title: null,
})
const emit = defineEmits<{ (e: 'update:modelValue', value: boolean): void }>()

async function onChange(event: Event): Promise<void> {
  const target = event.target
  if (!(target instanceof HTMLInputElement)) return
  emit('update:modelValue', target.checked)
  await nextTick()
  // 父组件未采纳这次切换（请求失败 / 被禁用）时，恢复为受控值
  if (target.checked !== props.modelValue) target.checked = props.modelValue
}
</script>

<template>
  <label class="switch" :title="title ?? undefined">
    <input type="checkbox" :checked="modelValue" :disabled="disabled" @change="onChange" />
    <span class="switch__track" aria-hidden="true"><span class="switch__thumb"></span></span>
    <span v-if="label" class="switch__label">{{ label }}</span>
  </label>
</template>
