import { computed, ref, type ComputedRef, type Ref } from 'vue'
import { adminLogin, adminLogout, getAdminSession } from '../api'
import type { AdminSession } from '../api/types'
import { ApiError, UNAUTHORIZED_EVENT } from '../api/client'
import { errorMessage } from '../utils/errors'

/**
 * 管理会话（口令登录）：全应用共享一个实例，/admin 与 /settings/mail 共用。
 *
 * 隐私与安全规则：
 *  - 口令只作为 login(password) 的参数立即发送给服务端，不写入任何 ref / storage / 日志；
 *  - 会话 Cookie 为 HttpOnly，前端拿不到；非 GET 管理请求携带 csrf_token（X-CSRF-Token）；
 *  - 服务端返回 401 / csrf_failed 时立即回到未登录态（fail closed），
 *    页面必须据此清空已加载的收件人等隐私数据；
 *  - 503 admin_auth_not_configured：服务端未配置管理口令，全部管理功能不可用，公开阅读不受影响。
 */
const ANON: Readonly<AdminSession> = Object.freeze({ authenticated: false, expires_at: null, csrf_token: null })

const session: Ref<AdminSession> = ref<AdminSession>({ ...ANON })
const loaded = ref(false)
const checking = ref(false)
const notConfigured = ref(false)
const loadError = ref<string | null>(null)
/** 会话在操作过程中失效（401 / csrf_failed），用于提示"会话已过期，请重新输入口令" */
const sessionLost = ref(false)

function clear(reason: 'expired' | 'logout'): void {
  session.value = { ...ANON }
  sessionLost.value = reason === 'expired'
}

function apply(next: AdminSession): void {
  // 服务端可能返回 null 字段：统一归一化，避免把 undefined 当成"已登录"
  const authenticated = next?.authenticated === true
  session.value = {
    authenticated,
    expires_at: authenticated ? (next.expires_at ?? null) : null,
    csrf_token: authenticated ? (next.csrf_token ?? null) : null,
  }
  if (authenticated) sessionLost.value = false
}

if (typeof window !== 'undefined') {
  window.addEventListener(UNAUTHORIZED_EVENT, () => clear('expired'))
}

export function useAdminSession() {
  const authenticated: ComputedRef<boolean> = computed(() => session.value.authenticated === true)
  const csrfToken: ComputedRef<string | null> = computed(() => (session.value.authenticated ? session.value.csrf_token : null))
  const expiresLabel: ComputedRef<string> = computed(() => session.value.expires_at ?? '')

  /** 向服务端确认会话状态（刷新页面、登录后、失效后调用）。永不抛出。 */
  async function check(): Promise<void> {
    checking.value = true
    try {
      apply(await getAdminSession())
      notConfigured.value = false
      loadError.value = null
    } catch (err) {
      // fail closed：任何失败都视为未登录
      session.value = { ...ANON }
      if (err instanceof ApiError && err.code === 'admin_auth_not_configured') {
        notConfigured.value = true
        loadError.value = null
      } else {
        loadError.value = errorMessage(err)
      }
    } finally {
      checking.value = false
      loaded.value = true
    }
  }

  /**
   * 口令登录。失败时抛出 ApiError（401 口令错误 / 429 locked / 503 未配置 / 网络错误），
   * 由调用方展示文案。调用后不保留口令。
   */
  async function login(password: string): Promise<void> {
    await adminLogin(password)
    await check()
    if (!authenticated.value) {
      throw new ApiError(401, 'unauthorized', '登录未成功，请重试')
    }
  }

  /** 退出登录（携带 CSRF）；无论服务端是否成功都回到未登录态 */
  async function logout(): Promise<void> {
    const token = session.value.csrf_token
    try {
      if (session.value.authenticated) await adminLogout(token)
    } finally {
      clear('logout')
    }
  }

  /** 仅在页面内存中标记"已确认过期提示已看过" */
  function acknowledgeLost(): void {
    sessionLost.value = false
  }

  return {
    authenticated,
    csrfToken,
    expiresLabel,
    loaded: computed(() => loaded.value),
    checking: computed(() => checking.value),
    notConfigured: computed(() => notConfigured.value),
    loadError: computed(() => loadError.value),
    sessionLost: computed(() => sessionLost.value),
    check,
    login,
    logout,
    acknowledgeLost,
  }
}
