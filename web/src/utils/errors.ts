import { ApiError } from '../api/client'
import { detailLines } from './format'

/** 把任意错误转成适合直接展示的中文文案（只做文本，不含 HTML） */
export function errorMessage(err: unknown): string {
  if (err instanceof ApiError) {
    switch (err.code) {
      case 'network_error':
        return err.message
      case 'locked':
        return '口令错误次数过多，登录已暂时锁定，请稍后再试'
      case 'rate_limited':
        return '请求过于频繁，请稍后再试'
      case 'run_active':
        return '已有运行正在进行，请等待其结束或先中断'
      case 'llm_not_configured':
        return '模型（LLM）尚未配置，无法启动采集。请在服务器 .env 中配置后再试'
      case 'admin_auth_not_configured':
        return '服务器尚未配置管理口令，管理功能暂不可用'
      case 'csrf_failed':
        return '安全校验失败，请重新登录后再试'
      case 'csrf_missing':
        return err.message
      case 'not_found':
        return err.message || '请求的内容不存在'
      case 'forbidden':
        return err.message || '没有权限执行此操作'
      case 'internal':
        return '服务器内部错误，请稍后再试'
      default:
        return err.message || `请求失败（HTTP ${err.status}）`
    }
  }
  if (err instanceof Error && err.message) return err.message
  return '发生未知错误'
}

/** 登录场景下的错误文案（401 = 口令错误） */
export function loginErrorMessage(err: unknown): { title: string; lines: string[] } {
  if (err instanceof ApiError) {
    if (err.status === 401) return { title: '口令错误，请重新输入', lines: [] }
    if (err.code === 'locked') return { title: '口令错误次数过多，登录已暂时锁定', lines: ['请等待一段时间后再试。'] }
    if (err.code === 'admin_auth_not_configured') {
      return { title: '服务器尚未配置管理口令', lines: ['需要部署者在服务器端（后端可执行文件同目录的 .env）设置管理口令后重启服务。', '在此期间公开阅读（福利、简报、进度、消息源）不受影响。'] }
    }
    if (err.code === 'rate_limited') return { title: '请求过于频繁，请稍后再试', lines: [] }
    if (err.code === 'network_error') return { title: err.message, lines: [] }
    return { title: err.message || `登录失败（HTTP ${err.status}）`, lines: detailLines(err.details) }
  }
  return { title: errorMessage(err), lines: [] }
}

export function errorLines(err: unknown): string[] {
  if (err instanceof ApiError) return detailLines(err.details)
  return []
}
