/**
 * 首页筛选（分类 / 等级 / 状态 / 关键字 / 新更新）。
 * "今日简报"模式在报告快照上做客户端筛选；"全部有效福利"模式把同样的条件转成
 * GET /api/public/offers 的查询参数（契约 §1.5）。
 */
import type { ActivityStatus, Grade, OfferFilter, OfferView } from '../api/types'
import type { OfferListParams } from '../api'

export type NewUpdatedFilter = 'all' | 'new' | 'changed'

export interface OfferFilters {
  category: string
  grade: Grade | ''
  status: ActivityStatus | ''
  q: string
  newUpdated: NewUpdatedFilter
}

export const EMPTY_FILTERS: Readonly<OfferFilters> = { category: '', grade: '', status: '', q: '', newUpdated: 'all' }

export const GRADE_OPTIONS: ReadonlyArray<{ value: Grade | ''; label: string }> = [
  { value: '', label: '全部等级' },
  { value: 'S', label: 'S 级' },
  { value: 'A', label: 'A 级' },
  { value: 'B', label: 'B 级' },
  { value: 'C', label: 'C 级' },
  { value: 'D', label: 'D 级' },
]

export const STATUS_OPTIONS_REPORT: ReadonlyArray<{ value: ActivityStatus | ''; label: string }> = [
  { value: '', label: '全部状态' },
  { value: 'active', label: '有效' },
  { value: 'expiring', label: '即将过期' },
  { value: 'unknown', label: '状态未知' },
]

export const STATUS_OPTIONS_ALL: ReadonlyArray<{ value: ActivityStatus | ''; label: string }> = [
  ...STATUS_OPTIONS_REPORT,
  { value: 'ended', label: '已结束' },
]

export const NEW_UPDATED_OPTIONS: ReadonlyArray<{ value: NewUpdatedFilter; label: string }> = [
  { value: 'all', label: '新增与更新' },
  { value: 'new', label: '仅今日新增' },
  { value: 'changed', label: '仅今日变更' },
]

export function isFilterActive(f: OfferFilters): boolean {
  return f.category !== '' || f.grade !== '' || f.status !== '' || f.q.trim() !== '' || f.newUpdated !== 'all'
}

export function normalizeKeyword(q: string): string {
  return q.trim().toLowerCase()
}

export function matchesFilters(offer: OfferView, f: OfferFilters): boolean {
  if (f.category !== '' && offer.category !== f.category) return false
  if (f.grade !== '' && offer.grade !== f.grade) return false
  if (f.status !== '' && offer.activity_status !== f.status) return false
  if (f.newUpdated === 'new' && !offer.flags.is_new) return false
  if (f.newUpdated === 'changed' && !offer.flags.is_changed) return false
  const q = normalizeKeyword(f.q)
  if (q !== '') {
    const hay = [offer.title, offer.summary, offer.product, offer.product_version ?? '', offer.category ?? '', offer.benefit_type, ...offer.models]
      .join('\n')
      .toLowerCase()
    if (!hay.includes(q)) return false
  }
  return true
}

/** 筛选条件 → /api/public/offers 查询参数（契约 §1.5） */
export function toOfferQuery(f: OfferFilters, page: number, pageSize: number): OfferListParams {
  const filter: OfferFilter = f.newUpdated === 'new' ? 'new' : f.newUpdated === 'changed' ? 'changed' : 'all'
  return {
    filter,
    category: f.category,
    grade: f.grade === '' ? undefined : f.grade,
    status: f.status === '' ? undefined : f.status,
    q: normalizeKeyword(f.q),
    page,
    page_size: pageSize,
  }
}

/** 从一批福利里收集去重排序后的分类选项 */
export function categoryOptions(groups: ReadonlyArray<ReadonlyArray<OfferView>>): Array<{ value: string; label: string }> {
  const set = new Set<string>()
  for (const group of groups) {
    for (const offer of group) {
      const c = offer.category?.trim()
      if (c) set.add(c)
    }
  }
  return [{ value: '', label: '全部分类' }, ...Array.from(set).sort((a, b) => a.localeCompare(b, 'zh-CN')).map(c => ({ value: c, label: c }))]
}
