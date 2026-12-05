<script setup lang="ts">
import { computed } from 'vue'
import type { ActivityStatus, OfferView } from '../api/types'
import { ACTIVITY_STATUS_LABELS, ACTIVITY_STATUS_TONE, FIELD_LABELS, type BadgeTone } from '../utils/labels'
import { fieldList, formatDateTime, formatNumber, validityText } from '../utils/format'
import { useClock } from '../composables/useClock'
import GradeBadge from './GradeBadge.vue'
import StatusBadge from './StatusBadge.vue'
import OfferLinks from './OfferLinks.vue'

/**
 * 福利卡片。所有文本均来自 API（不可信），只用文本插值渲染。
 * snapshot=true 表示卡片来自历史简报快照：内容是当日状态，链接指向实时详情。
 */
const props = withDefaults(
  defineProps<{ offer: OfferView; unverified?: boolean; snapshot?: boolean }>(),
  { unverified: false, snapshot: false },
)
const now = useClock(30_000)

const detailPath = computed(() => `/offers/${encodeURIComponent(props.offer.id)}`)

const productInitial = computed(() => {
  const chars = Array.from(props.offer.product.trim())
  return chars[0] ?? '·'
})

const amountText = computed(() => {
  const amount = props.offer.amount
  const unit = props.offer.unit?.trim() ?? ''
  if (amount === null && unit === '') return ''
  const numberPart = amount === null ? '' : formatNumber(amount, '')
  return [numberPart, unit].filter(Boolean).join(' ')
})

const models = computed(() => fieldList(props.offer.models, 4))

const validity = computed(() => validityText(props.offer.ends_at, now.value))

const startsText = computed(() => (props.offer.starts_at ? formatDateTime(props.offer.starts_at) : ''))

const conditionTags = computed(() => {
  const o = props.offer
  const tags: string[] = []
  if (o.requires_card === true) tags.push('需绑卡')
  if (o.is_paid === true) tags.push('需付费')
  if (o.requires_real_name === true) tags.push('需实名')
  if (o.requires_tasks) tags.push(`需完成任务：${o.requires_tasks}`)
  return tags
})

interface Flag {
  label: string
  tone: BadgeTone
}
const flags = computed<Flag[]>(() => {
  const f = props.offer.flags ?? { is_new: false, is_changed: false, is_expiring: false, newly_confirmed: false }
  const out: Flag[] = []
  if (f.is_new) out.push({ label: '今日新增', tone: 'accent' })
  if (f.is_changed) out.push({ label: '今日变更', tone: 'info' })
  if (f.newly_confirmed) out.push({ label: '新获官方确认', tone: 'success' })
  return out
})

const changedLabels = computed(() => props.offer.changed_fields.map(f => FIELD_LABELS[f] ?? f))

const unknownLabels = computed(() => props.offer.unknown_fields.map(f => FIELD_LABELS[f] ?? f))

const metaParts = computed(() => {
  const o = props.offer
  const parts: string[] = [`${o.evidence_count} 条证据`]
  parts.push(`${o.independent_sources} 个独立来源`)
  parts.push(o.has_official ? '有官方证据' : '无官方证据')
  if (o.conflicts_count > 0) parts.push(`${o.conflicts_count} 处字段冲突`)
  if (o.benefit_type) parts.push(o.benefit_type)
  return parts
})

const statusTone = computed<BadgeTone>(() => ACTIVITY_STATUS_TONE[props.offer.activity_status as ActivityStatus] ?? 'muted')
const statusLabel = computed(() => ACTIVITY_STATUS_LABELS[props.offer.activity_status as ActivityStatus] ?? props.offer.activity_status)
</script>

<template>
  <article
    class="offer"
    :class="{ 'offer--unverified': unverified, 'offer--ended': offer.activity_status === 'ended' }"
  >
    <p v-if="unverified" class="offer__unverified">待验证情报 · 尚未完成核验，仅供参考，请勿与已确认福利混淆</p>

    <header class="offer__head">
      <div class="offer__product">
        <span class="offer__avatar" aria-hidden="true">{{ productInitial }}</span>
        <span class="offer__product-name break">{{ offer.product }}<span v-if="offer.product_version" class="offer__version">{{ offer.product_version }}</span></span>
      </div>
      <div class="offer__badges">
        <span v-if="offer.category" class="chip">{{ offer.category }}</span>
        <GradeBadge :grade="offer.grade" :reason="offer.grade_reason" compact />
        <StatusBadge :label="statusLabel" :tone="statusTone" />
      </div>
    </header>

    <h3 class="offer__title">
      <RouterLink :to="detailPath" class="offer__title-link break">{{ offer.title }}</RouterLink>
    </h3>
    <div v-if="flags.length > 0" class="offer__flags">
      <StatusBadge v-for="flag in flags" :key="flag.label" :label="flag.label" :tone="flag.tone" />
    </div>
    <p class="offer__summary break">{{ offer.summary }}</p>

    <div class="offer__facts">
      <div v-if="amountText" class="offer__amount">
        <span class="offer__k">奖励</span>
        <strong class="offer__amount-value num">{{ amountText }}</strong>
      </div>
      <div v-if="models.shown.length > 0" class="offer__line">
        <span class="offer__k">模型</span>
        <ul class="offer__tags">
          <li v-for="model in models.shown" :key="model" class="chip break">{{ model }}</li>
          <li v-if="models.more > 0" class="chip">+{{ models.more }}</li>
        </ul>
      </div>
      <p class="offer__line">
        <span class="offer__k">有效期</span>
        <span class="offer__validity" :class="`offer__validity--${validity.tone}`">{{ validity.text }}</span>
        <span v-if="startsText" class="muted">· 开始 {{ startsText }}</span>
        <span v-if="offer.validity_after_claim" class="muted">· 领取后 {{ offer.validity_after_claim }} 内有效</span>
      </p>
      <p v-if="offer.conditions" class="offer__line break"><span class="offer__k">条件</span>{{ offer.conditions }}</p>
      <p v-if="offer.eligibility || offer.region" class="offer__line break">
        <span class="offer__k">适用</span>{{ [offer.region, offer.eligibility].filter(Boolean).join(' · ') }}
      </p>
      <ul v-if="conditionTags.length > 0" class="offer__tags">
        <li v-for="tag in conditionTags" :key="tag" class="chip break">{{ tag }}</li>
      </ul>
      <p v-if="offer.claim_method" class="offer__line break"><span class="offer__k">领取</span>{{ offer.claim_method }}</p>
    </div>

    <OfferLinks :links="offer.links" compact />

    <p v-if="changedLabels.length > 0" class="offer__note small muted">本次变更：{{ changedLabels.join('、') }}</p>
    <p v-if="unknownLabels.length > 0" class="offer__note small muted">未确认：{{ unknownLabels.join('、') }}</p>

    <footer class="offer__foot">
      <span class="offer__meta small muted break">{{ metaParts.join(' · ') }}</span>
      <RouterLink :to="detailPath" class="offer__more">{{ snapshot ? '查看证据与当前状态 →' : '查看详情 →' }}</RouterLink>
    </footer>
  </article>
</template>

<style scoped>
.offer {
  position: relative;
  border: 1px solid var(--border);
  border-radius: var(--radius);
  background: var(--surface);
  padding: 14px 16px 12px;
  display: flex;
  flex-direction: column;
  gap: 8px;
  transition: border-color 0.15s, box-shadow 0.15s;
}
.offer:hover {
  border-color: var(--accent-border);
  box-shadow: var(--shadow);
}
.offer--unverified {
  border-style: dashed;
  border-color: var(--warning-border);
}
.offer--ended {
  opacity: 0.82;
}
.offer__unverified {
  margin: -2px 0 2px;
  padding: 4px 10px;
  border-radius: var(--radius-xs);
  background: var(--warning-bg);
  color: var(--warning);
  font-size: 13px;
  font-weight: 600;
}
.offer__head {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 6px 12px;
}
.offer__product {
  display: inline-flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
  font-weight: 600;
}
.offer__avatar {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 30px;
  height: 30px;
  border-radius: 50%;
  background: linear-gradient(160deg, var(--accent-soft), var(--accent-border));
  color: var(--accent-strong);
  font-size: 14px;
  font-weight: 700;
  flex: none;
}
.offer__product-name {
  overflow-wrap: anywhere;
}
.offer__version {
  margin-left: 6px;
  color: var(--text-3);
  font-weight: 400;
  font-size: 13px;
}
.offer__badges {
  display: inline-flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px;
}
.offer__title {
  font-size: 17px;
  line-height: 1.45;
}
.offer__title-link {
  color: var(--text);
}
.offer__title-link:hover {
  color: var(--accent-strong);
}
.offer__flags {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}
.offer__summary {
  color: var(--text-2);
  font-size: 14px;
  overflow-wrap: anywhere;
}
.offer__facts {
  display: flex;
  flex-direction: column;
  gap: 6px;
  font-size: 14px;
}
.offer__k {
  flex: none;
  min-width: 40px;
  color: var(--text-3);
  font-size: 13px;
  margin-right: 6px;
}
.offer__amount {
  display: flex;
  align-items: baseline;
  gap: 4px;
}
.offer__amount-value {
  font-size: 18px;
  color: var(--accent-strong);
  overflow-wrap: anywhere;
}
.offer__line {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 4px 6px;
}
.offer__validity {
  font-weight: 600;
}
.offer__validity--ok { color: var(--text); }
.offer__validity--warn { color: var(--warning); }
.offer__validity--ended { color: var(--text-3); }
.offer__validity--muted { color: var(--text-3); font-weight: 400; }
.offer__tags {
  display: inline-flex;
  flex-wrap: wrap;
  gap: 4px;
}
.offer__note {
  margin: 0;
}
.offer__foot {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 4px 12px;
  padding-top: 8px;
  border-top: 1px dashed var(--border);
}
.offer__meta {
  flex: 1 1 200px;
  min-width: 0;
}
.offer__more {
  flex: none;
  font-size: 14px;
  font-weight: 600;
  white-space: nowrap;
}
</style>
