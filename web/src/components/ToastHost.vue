<script setup lang="ts">
import { useToast, type ToastKind } from '../composables/useToast'

const { toasts, remove } = useToast()

const KIND_LABEL: Record<ToastKind, string> = {
  success: '成功',
  error: '出错',
  info: '提示',
  warning: '注意',
}

function kindOf(kind: ToastKind): string {
  return KIND_LABEL[kind] ?? kind
}
</script>

<template>
  <div class="toasts" aria-live="polite" aria-atomic="false">
    <TransitionGroup name="toast">
      <div v-for="toast in toasts" :key="toast.id" class="toast" :class="`toast--${toast.kind}`" role="status">
        <span class="toast__mark" aria-hidden="true">{{ kindOf(toast.kind) }}</span>
        <div class="toast__body">
          <div class="toast__title">{{ toast.title }}</div>
          <div v-if="toast.message" class="toast__msg break">{{ toast.message }}</div>
        </div>
        <button class="toast__close" type="button" aria-label="关闭提示" @click="remove(toast.id)">×</button>
      </div>
    </TransitionGroup>
  </div>
</template>

<style scoped>
.toasts {
  position: fixed;
  right: 12px;
  bottom: 12px;
  z-index: 100;
  display: flex;
  flex-direction: column;
  gap: 8px;
  width: min(380px, calc(100vw - 24px));
  pointer-events: none;
}
.toast {
  pointer-events: auto;
  display: flex;
  align-items: flex-start;
  gap: 10px;
  padding: 10px 12px;
  border-radius: var(--radius-sm);
  background: var(--surface);
  border: 1px solid var(--border);
  border-left-width: 4px;
  box-shadow: var(--shadow);
  font-size: 14px;
}
.toast--success { border-left-color: var(--success); }
.toast--error { border-left-color: var(--danger); }
.toast--warning { border-left-color: var(--warning); }
.toast--info { border-left-color: var(--info); }
.toast__mark {
  flex: none;
  font-size: 12px;
  font-weight: 600;
  padding: 0 6px;
  border-radius: 4px;
  line-height: 20px;
  margin-top: 1px;
  background: var(--surface-2);
  color: var(--text-2);
}
.toast--success .toast__mark { background: var(--success-bg); color: var(--success); }
.toast--error .toast__mark { background: var(--danger-bg); color: var(--danger); }
.toast--warning .toast__mark { background: var(--warning-bg); color: var(--warning); }
.toast--info .toast__mark { background: var(--info-bg); color: var(--info); }
.toast__body {
  flex: 1 1 auto;
  min-width: 0;
}
.toast__title {
  font-weight: 600;
}
.toast__msg {
  color: var(--text-2);
  font-size: 13px;
  margin-top: 2px;
}
.toast__close {
  flex: none;
  border: none;
  background: transparent;
  color: var(--text-3);
  font-size: 18px;
  line-height: 1;
  cursor: pointer;
  padding: 0 2px;
}
.toast-enter-active,
.toast-leave-active {
  transition: opacity 0.18s, transform 0.18s;
}
.toast-enter-from,
.toast-leave-to {
  opacity: 0;
  transform: translateY(8px);
}
</style>
