import type { ApiErrorBody } from './types'

/**
 * fetch 封装：
 *  - 成功：200 + JSON（或 204 无内容）→ 直接返回解析后的对象
 *  - 失败：{ error: { code, message, details? } } → 抛出 ApiError
 *  - 所有请求 credentials: 'same-origin'（管理会话 Cookie 为 HttpOnly，由浏览器自动携带）
 *  - 管理类非 GET 请求必须携带 X-CSRF-Token（取自 GET /api/admin/session），缺少时在客户端直接拒绝
 */
export type QueryValue = string | number | boolean | null | undefined
export type QueryParams = Record<string, QueryValue>

/** 管理会话失效（401 / csrf_failed）时由 client 派发，useAdminSession 监听后立即清空管理态 */
export const UNAUTHORIZED_EVENT = 'aiegg:unauthorized'

/** 唯一允许不带 CSRF 令牌的管理类非 GET 请求（未登录时服务端不下发 csrf_token） */
const LOGIN_PATH = '/api/admin/login'

const FALLBACK_ERRORS: Record<number, readonly [string, string]> = {
  400: ['validation_failed', '请求参数未通过校验'],
  401: ['unauthorized', '未登录或会话已失效'],
  403: ['forbidden', '没有权限执行此操作'],
  404: ['not_found', '请求的内容不存在'],
  405: ['method_not_allowed', '请求方法不被允许'],
  409: ['conflict', '操作与当前状态冲突'],
  422: ['llm_not_configured', '模型服务尚未配置'],
  429: ['rate_limited', '请求过于频繁，请稍后再试'],
  500: ['internal', '服务器内部错误'],
  502: ['bad_gateway', '上游服务不可用'],
  503: ['unavailable', '服务暂不可用'],
}

export class ApiError extends Error {
  /** HTTP 状态码；网络错误为 0 */
  readonly status: number
  readonly code: string
  readonly details: Record<string, unknown> | undefined

  constructor(status: number, code: string, message: string, details?: Record<string, unknown>) {
    super(message)
    this.name = 'ApiError'
    this.status = status
    this.code = code
    this.details = details
  }
}

export function isAbortError(err: unknown): boolean {
  return err instanceof DOMException && err.name === 'AbortError'
}

export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

/** 把查询参数拼成 query string；空值（undefined / null / ''）被忽略 */
export function buildQuery(params?: QueryParams): string {
  if (!params) return ''
  const sp = new URLSearchParams()
  for (const [key, value] of Object.entries(params)) {
    if (value === undefined || value === null || value === '') continue
    sp.set(key, String(value))
  }
  const s = sp.toString()
  return s ? `?${s}` : ''
}

function extractError(payload: unknown, status: number): { code: string; message: string; details?: Record<string, unknown> } {
  if (isRecord(payload) && isRecord(payload['error'])) {
    const body = payload['error'] as unknown as ApiErrorBody['error']
    if (typeof body.code === 'string' && body.code) {
      const details = isRecord(body.details) ? body.details : undefined
      return { code: body.code, message: body.message || `请求失败（HTTP ${status}）`, details }
    }
  }
  const fallback = FALLBACK_ERRORS[status] ?? ['http_error', '请求失败']
  return { code: fallback[0], message: fallback[1] }
}

async function parseBody(res: Response): Promise<unknown> {
  try {
    const text = await res.text()
    if (!text) return null
    return JSON.parse(text) as unknown
  } catch {
    return null
  }
}

function notifySessionInvalid(): void {
  if (typeof window !== 'undefined') window.dispatchEvent(new CustomEvent(UNAUTHORIZED_EVENT))
}

export interface RequestOptions {
  method?: 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE'
  body?: unknown
  csrfToken?: string | null
  signal?: AbortSignal
}

export async function request<T>(path: string, options: RequestOptions = {}): Promise<T> {
  const method = options.method ?? 'GET'
  const headers: Record<string, string> = { Accept: 'application/json' }
  if (options.body !== undefined) headers['Content-Type'] = 'application/json'

  if (method !== 'GET') {
    if (options.csrfToken) {
      headers['X-CSRF-Token'] = options.csrfToken
    } else if (path.startsWith('/api/admin/') && path !== LOGIN_PATH) {
      // 编程错误保护：没有令牌就不发出请求，避免被服务端以 csrf_failed 拒绝
      throw new ApiError(0, 'csrf_missing', '缺少安全令牌，请刷新页面或重新登录')
    }
  }

  let res: Response
  try {
    res = await fetch(path, {
      method,
      headers,
      body: options.body === undefined ? undefined : JSON.stringify(options.body),
      credentials: 'same-origin',
      cache: 'no-store',
      signal: options.signal,
    })
  } catch (err) {
    if (isAbortError(err)) throw err
    throw new ApiError(0, 'network_error', '无法连接到服务器，请检查网络或后端服务是否已启动')
  }

  const payload = res.status === 204 ? null : await parseBody(res)
  if (res.ok) return payload as T

  const { code, message, details } = extractError(payload, res.status)
  const isAdminCall = path.startsWith('/api/admin/') && path !== LOGIN_PATH
  if (isAdminCall && (res.status === 401 || (res.status === 403 && code === 'csrf_failed'))) {
    notifySessionInvalid()
  }
  throw new ApiError(res.status, code, message, details)
}

/** GET 请求；params 为查询参数 */
export function apiGet<T>(path: string, params?: QueryParams, signal?: AbortSignal): Promise<T> {
  return request<T>(path + buildQuery(params), { method: 'GET', signal })
}

/** 非 GET 请求；管理类接口必须传入 csrfToken */
export function apiSend<T>(
  path: string,
  options: { method: 'POST' | 'PUT' | 'PATCH' | 'DELETE'; body?: unknown; csrfToken?: string | null; signal?: AbortSignal },
): Promise<T> {
  return request<T>(path, { method: options.method, body: options.body, csrfToken: options.csrfToken, signal: options.signal })
}

