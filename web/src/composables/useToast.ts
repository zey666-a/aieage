import { readonly, ref, type Ref } from 'vue'

export type ToastKind = 'success' | 'error' | 'info' | 'warning'

export interface Toast {
  id: number
  kind: ToastKind
  title: string
  message: string | null
}

const toasts: Ref<Toast[]> = ref([])
let seq = 0
const MAX_TOASTS = 4

function remove(id: number): void {
  toasts.value = toasts.value.filter(t => t.id !== id)
}

function push(kind: ToastKind, title: string, message: string | null = null, ttl = 5000): number {
  const id = ++seq
  toasts.value = [...toasts.value, { id, kind, title, message }].slice(-MAX_TOASTS)
  if (ttl > 0) {
    window.setTimeout(() => remove(id), kind === 'error' ? Math.max(ttl, 8000) : ttl)
  }
  return id
}

/** 极简 toast 存储：纯文本，不渲染 HTML */
export function useToast() {
  return {
    toasts: readonly(toasts) as Readonly<Ref<ReadonlyArray<Toast>>>,
    remove,
    push,
    success: (title: string, message: string | null = null) => push('success', title, message),
    error: (title: string, message: string | null = null) => push('error', title, message),
    info: (title: string, message: string | null = null) => push('info', title, message),
    warning: (title: string, message: string | null = null) => push('warning', title, message),
  }
}
