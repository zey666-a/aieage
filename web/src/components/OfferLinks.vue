<script setup lang="ts">
import { computed } from 'vue'
import type { OfferLink } from '../api/types'
import { LINK_KIND_LABELS, LINK_KIND_NOTES, LINK_STATUS_LABELS } from '../utils/labels'
import { safeUrl } from '../utils/format'

/**
 * 福利链接：按用途分三组（领取入口 / 官方公告 / 原始来源），互不冒充。
 * 只放行 http/https 链接（safeUrl），其它协议或带凭据的 URL 以"链接无效"的纯文本显示。
 * 外链一律 target=_blank + rel="noopener noreferrer nofollow"。
 */
interface LinkVm {
  key: string
  href: string | null
  text: string
  markers: string[]
  title: string
}

interface LinkGroup {
  kind: OfferLink['kind']
  label: string
  note: string
  links: LinkVm[]
  hidden: number
}

const props = withDefaults(defineProps<{ links: OfferLink[]; compact?: boolean }>(), { compact: false })

const KIND_ORDER: OfferLink['kind'][] = ['claim', 'official', 'source']
const COMPACT_SOURCE_LIMIT = 2

function fallbackText(link: OfferLink): string {
  if (link.kind === 'source') return link.source_name?.trim() || '原始来源'
  return LINK_KIND_LABELS[link.kind]
}

function buildTitle(link: OfferLink): string {
  const parts: string[] = [LINK_KIND_NOTES[link.kind]]
  if (link.source_name) parts.push(`来源：${link.source_name}`)
  if (link.requires_login === true) parts.push('需要登录后领取')
  parts.push(`链接状态：${LINK_STATUS_LABELS[link.status] ?? link.status}`)
  if (link.note) parts.push(link.note)
  return parts.join(' · ')
}

function toVm(link: OfferLink, index: number): LinkVm {
  const href = safeUrl(link.url)
  const markers: string[] = []
  if (link.kind !== 'official' && link.is_official) markers.push('官方')
  if (link.requires_login === true) markers.push('需登录')
  if (link.status === 'blocked') markers.push('访问受限')
  else if (link.status === 'unreachable') markers.push('无法访问')
  else if (link.status === 'unchecked') markers.push('未检查')
  if (!href) markers.push('链接无效')
  return {
    key: `${link.kind}-${index}`,
    href,
    text: link.label?.trim() || fallbackText(link),
    markers,
    title: buildTitle(link),
  }
}

const groups = computed<LinkGroup[]>(() => {
  const buckets = new Map<OfferLink['kind'], LinkVm[]>()
  for (const kind of KIND_ORDER) buckets.set(kind, [])
  props.links.forEach((link, index) => {
    const list = buckets.get(link.kind)
    if (list) list.push(toVm(link, index))
  })
  const result: LinkGroup[] = []
  for (const kind of KIND_ORDER) {
    const all = buckets.get(kind) ?? []
    if (all.length === 0) continue
    const limit = props.compact && kind === 'source' ? COMPACT_SOURCE_LIMIT : all.length
    result.push({
      kind,
      label: LINK_KIND_LABELS[kind],
      note: LINK_KIND_NOTES[kind],
      links: all.slice(0, limit),
      hidden: all.length - limit,
    })
  }
  return result
})
</script>

<template>
  <div v-if="groups.length > 0" class="olinks">
    <div v-for="group in groups" :key="group.kind" class="olinks__group">
      <span class="olinks__kind" :title="group.note">{{ group.label }}</span>
      <template v-for="link in group.links" :key="link.key">
        <a
          v-if="link.href"
          class="link-chip"
          :class="{ 'link-chip--primary': group.kind === 'claim' }"
          :href="link.href"
          target="_blank"
          rel="noopener noreferrer nofollow"
          :title="link.title"
        >
          <span class="olinks__text">{{ link.text }}</span>
          <span v-if="link.markers.length > 0" class="link-chip__marker">（{{ link.markers.join(' · ') }}）</span>
        </a>
        <span v-else class="link-chip link-chip--invalid" :title="`链接地址无效，已停用。${link.title}`">
          <span class="olinks__text">{{ link.text }}</span>
          <span class="link-chip__marker">（链接无效）</span>
        </span>
      </template>
      <span v-if="group.hidden > 0" class="olinks__more small muted">+{{ group.hidden }} 个来源</span>
    </div>
  </div>
  <p v-else class="olinks__none small muted">暂无可用链接（领取入口、官方公告、原始来源均缺失）</p>
</template>

<style scoped>
.olinks {
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.olinks__group {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px 8px;
}
.olinks__kind {
  flex: none;
  min-width: 52px;
  font-size: 12px;
  color: var(--text-3);
}
.olinks__text {
  overflow-wrap: anywhere;
}
.olinks__more {
  flex: none;
}
.olinks__none {
  margin: 0;
}
@media (max-width: 480px) {
  .olinks__kind {
    flex-basis: 100%;
  }
}
</style>
