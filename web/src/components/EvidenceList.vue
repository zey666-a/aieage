<script setup lang="ts">
import { computed } from 'vue'
import type { EvidenceView } from '../api/types'
import {
  CONSISTENCY_LABELS,
  CONSISTENCY_TONE,
  evidenceKindLabel,
  fetchMethodLabel,
  fieldLabel,
  type BadgeTone,
} from '../utils/labels'
import { displayUrl, formatDateTime, safeUrl, urlHost } from '../utils/format'
import StatusBadge from './StatusBadge.vue'

/**
 * 证据列表：每条可展开，显示来源名、官方性（及依据）、独立性（及同组提示）、一致性、
 * 支持/冲突字段、原文摘录、时间、原文链接，以及"搜索摘要 / 访问受限"标记。
 * 全部为文本插值；外链仅放行 http/https。
 */
interface EvidenceVm {
  e: EvidenceView
  href: string | null
  linkText: string
  name: string
  groupSize: number
  supports: string[]
  conflicts: string[]
  cites: string[]
  consistencyLabel: string
  consistencyTone: BadgeTone
}

const props = defineProps<{ evidence: EvidenceView[] }>()

const items = computed<EvidenceVm[]>(() => {
  const groupCounts = new Map<string, number>()
  for (const e of props.evidence) {
    groupCounts.set(e.independence_group, (groupCounts.get(e.independence_group) ?? 0) + 1)
  }
  return props.evidence.map(e => {
    const rawUrl = e.final_url ?? e.url
    return {
      e,
      href: safeUrl(e.final_url) ?? safeUrl(e.url),
      linkText: displayUrl(rawUrl, 72),
      name: e.source_name?.trim() || urlHost(rawUrl) || '未知来源',
      groupSize: groupCounts.get(e.independence_group) ?? 1,
      supports: e.supports.map(fieldLabel),
      conflicts: e.conflicts.map(fieldLabel),
      cites: e.cites.map(c => displayUrl(c, 48)),
      consistencyLabel: CONSISTENCY_LABELS[e.consistency] ?? e.consistency,
      consistencyTone: (CONSISTENCY_TONE[e.consistency] as BadgeTone | undefined) ?? 'muted',
    }
  })
})

const summary = computed(() => {
  const official = props.evidence.filter(e => e.is_official).length
  const independent = props.evidence.filter(e => e.is_independent).length
  const restricted = props.evidence.filter(e => e.restricted).length
  const snippets = props.evidence.filter(e => e.is_search_snippet).length
  return { total: props.evidence.length, official, independent, restricted, snippets }
})

function independenceLabel(item: EvidenceVm): string {
  return item.e.is_independent ? '独立来源' : `非独立 · 同组 ${item.groupSize} 条`
}
function independenceTitle(item: EvidenceVm): string {
  return item.e.is_independent
    ? '该证据与其它证据不属于同一传播组'
    : `与 ${item.groupSize} 条证据属于同一独立性分组（同一公告的传播不算多个独立来源）。分组：${item.e.independence_group}`
}
function officialTitle(e: EvidenceView): string {
  if (!e.is_official) return '主机不属于该产品的官方域名集合，聚合站 / 社区内容不算官方证据'
  return e.official_basis ? `官方性依据：${e.official_basis}` : '官方性依据：未提供'
}
</script>

<template>
  <div class="evlist">
    <p class="small muted evlist__summary">
      共 {{ summary.total }} 条证据 · 官方 {{ summary.official }} 条 · 独立 {{ summary.independent }} 条
      <template v-if="summary.restricted > 0"> · 访问受限 {{ summary.restricted }} 条</template>
      <template v-if="summary.snippets > 0"> · 仅搜索摘要 {{ summary.snippets }} 条</template>
    </p>
    <p v-if="items.length === 0" class="small muted">暂无证据记录。</p>
    <details v-for="(item, i) in items" :key="item.e.id" class="details ev">
      <summary>
        <span class="ev__no" aria-hidden="true">{{ i + 1 }}</span>
        <span class="ev__name break">{{ item.name }}</span>
        <span class="ev__badges">
          <StatusBadge :label="item.e.is_official ? '官方' : '非官方'" :tone="item.e.is_official ? 'success' : 'muted'" :title="officialTitle(item.e)" />
          <StatusBadge :label="independenceLabel(item)" :tone="item.e.is_independent ? 'success' : 'muted'" :title="independenceTitle(item)" />
          <StatusBadge :label="item.consistencyLabel" :tone="item.consistencyTone" title="该证据与其它证据在关键字段上的一致性" />
          <StatusBadge v-if="!item.e.participates_in_verification" label="未参与验证" tone="muted" title="该证据未参与本次关键字段验证" />
          <StatusBadge v-if="item.e.is_search_snippet" label="搜索摘要" tone="warning" title="仅来自搜索结果摘要，未取得原文全文" />
          <StatusBadge v-if="item.e.restricted" label="访问受限" tone="danger" title="验证码 / 登录墙 / 403 等受限页面，不计入已检查" />
        </span>
        <span class="ev__time small muted">抓取于 {{ formatDateTime(item.e.fetched_at) }}</span>
      </summary>
      <div class="details__body ev__body">
        <dl class="kv">
          <dt>来源</dt>
          <dd class="break">{{ item.name }}<span v-if="item.e.source_id" class="mono small muted"> · {{ item.e.source_id }}</span></dd>
          <dt>类型</dt>
          <dd>{{ evidenceKindLabel(item.e.kind) }} · {{ fetchMethodLabel(item.e.fetch_method) }} · {{ item.e.is_fulltext ? '全文' : '摘录' }}</dd>
          <template v-if="item.e.is_official">
            <dt>官方性依据</dt>
            <dd class="break">{{ item.e.official_basis || '未提供' }}</dd>
          </template>
          <dt>独立性</dt>
          <dd class="break">{{ independenceTitle(item) }}</dd>
          <template v-if="item.e.title">
            <dt>标题</dt>
            <dd class="break">{{ item.e.title }}</dd>
          </template>
          <template v-if="item.e.author">
            <dt>作者</dt>
            <dd class="break">{{ item.e.author }}</dd>
          </template>
          <template v-if="item.e.published_at">
            <dt>原文发布</dt>
            <dd>{{ formatDateTime(item.e.published_at) }}</dd>
          </template>
          <dt>抓取时间</dt>
          <dd>{{ formatDateTime(item.e.fetched_at) }}</dd>
          <template v-if="item.e.verified_at">
            <dt>核验时间</dt>
            <dd>{{ formatDateTime(item.e.verified_at) }}</dd>
          </template>
        </dl>

        <blockquote class="ev__excerpt break">{{ item.e.excerpt || '（无摘录）' }}</blockquote>

        <div class="ev__fields">
          <p v-if="item.supports.length > 0" class="break"><span class="chip chip--ok">支持字段</span>{{ item.supports.join('、') }}</p>
          <p v-if="item.conflicts.length > 0" class="break"><span class="chip chip--bad">冲突字段</span>{{ item.conflicts.join('、') }}</p>
          <p v-if="item.cites.length > 0" class="break"><span class="chip">引用</span>{{ item.cites.join('；') }}</p>
        </div>

        <p class="ev__link">
          <span class="ev__k">原文链接</span>
          <a v-if="item.href" :href="item.href" target="_blank" rel="noopener noreferrer nofollow" class="break">{{ item.linkText }}</a>
          <span v-else class="muted">链接缺失或不是有效的 http/https 地址</span>
        </p>
      </div>
    </details>
  </div>
</template>

<style scoped>
.evlist {
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.evlist__summary {
  margin: 0;
}
.ev > summary {
  width: 100%;
  box-sizing: border-box;
}
.ev__no {
  flex: none;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 22px;
  height: 22px;
  border-radius: 50%;
  background: var(--surface-3);
  color: var(--text-2);
  font-size: 12px;
  font-weight: 600;
}
.ev__name {
  flex: 1 1 140px;
  min-width: 0;
  font-weight: 600;
}
.ev__badges {
  display: inline-flex;
  flex-wrap: wrap;
  gap: 4px;
  flex: 2 1 auto;
}
.ev__time {
  flex: none;
  width: 100%;
  padding-left: 34px;
}
.ev__body {
  display: flex;
  flex-direction: column;
  gap: 10px;
  padding-top: 10px;
}
.ev__excerpt {
  margin: 0;
  padding: 10px 12px;
  border-left: 3px solid var(--accent-border);
  background: var(--surface-2);
  border-radius: 0 var(--radius-sm) var(--radius-sm) 0;
  color: var(--text-2);
  font-size: 14px;
}
.ev__fields {
  display: flex;
  flex-direction: column;
  gap: 6px;
  font-size: 14px;
}
.ev__fields .chip {
  margin-right: 6px;
}
.ev__link {
  font-size: 14px;
}
.ev__k {
  display: inline-block;
  min-width: 84px;
  color: var(--text-3);
  font-size: 13px;
}
</style>
