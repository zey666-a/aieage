<script setup lang="ts">
import { ref } from 'vue'

/**
 * 口令输入表单（管理页与邮件设置页共用）。
 * 口令只保存在本组件的临时 ref 中：提交时立即取出并清空，不写入任何 storage。
 */
withDefaults(
  defineProps<{
    loading: boolean
    errorTitle?: string | null
    errorLines?: string[]
    submitLabel?: string
    autocomplete?: string
  }>(),
  { errorTitle: null, errorLines: () => [], submitLabel: '验证口令', autocomplete: 'current-password' },
)
const emit = defineEmits<{ (e: 'submit', password: string): void }>()

const password = ref('')
const show = ref(false)

function onSubmit(): void {
  const value = password.value
  password.value = ''
  if (value) emit('submit', value)
}
</script>

<template>
  <form class="pass" novalidate @submit.prevent="onSubmit">
    <label class="control">
      <span class="control__label">管理口令</span>
      <span class="pass__row">
        <input
          v-model="password"
          class="input"
          :type="show ? 'text' : 'password'"
          :autocomplete="autocomplete"
          autocapitalize="off"
          spellcheck="false"
          required
          :disabled="loading"
        />
        <button type="button" class="btn" :aria-pressed="show" :disabled="loading" @click="show = !show">
          {{ show ? '隐藏' : '显示' }}
        </button>
      </span>
    </label>
    <p v-if="errorTitle" class="field-error break" role="alert">{{ errorTitle }}</p>
    <ul v-if="errorLines.length > 0" class="pass__lines small text-2">
      <li v-for="(line, i) in errorLines" :key="i" class="break">{{ line }}</li>
    </ul>
    <button class="btn btn--primary pass__submit" type="submit" :disabled="loading || password === ''">
      {{ loading ? '验证中…' : submitLabel }}
    </button>
  </form>
</template>

<style scoped>
.pass {
  display: flex;
  flex-direction: column;
  gap: 12px;
  max-width: 420px;
}
.pass__row {
  display: flex;
  gap: 8px;
}
.pass__row .input {
  flex: 1 1 auto;
}
.pass__lines {
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.pass__submit {
  align-self: flex-start;
}
</style>
