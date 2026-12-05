import { ref, type Ref } from 'vue'
import { errorMessage } from '../utils/errors'

/**
 * 一次异步操作的 loading / error 状态。run() 永不抛出：失败时记录错误文案并返回 undefined。
 */
export function useTask() {
  const loading: Ref<boolean> = ref(false)
  const error: Ref<string | null> = ref(null)

  async function run<T>(fn: () => Promise<T>): Promise<T | undefined> {
    loading.value = true
    error.value = null
    try {
      return await fn()
    } catch (err) {
      error.value = errorMessage(err)
      return undefined
    } finally {
      loading.value = false
    }
  }

  function reset(): void {
    loading.value = false
    error.value = null
  }

  return { loading, error, run, reset }
}
