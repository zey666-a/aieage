<script setup lang="ts">
import { computed, ref, shallowRef, watch } from 'vue'
import { useRoute } from 'vue-router'
import { getOffer } from '../api'
import type { OfferDetail } from '../api/types'
import { ApiError } from '../api/client'
import { useClock } from '../composables/useClock'
import { ACTIVITY_STATUS_LABELS, ACTIVITY_STATUS_TONE, GRADE_DESCRIPTIONS, GRADE_LABELS, fieldLabel, type BadgeTone } from '../utils/labels'
import { errorMessage } from '../utils/errors'
import { formatDateTime, formatNumber, validityText, yesNoUnknown } from '../utils/format'
import EmptyState from '../components/EmptyState.vue'
import EvidenceList from '../components/EvidenceList.vue'
import GradeBadge from '../components/GradeBadge.vue'
import OfferLinks from '../components/OfferLinks.vue'
import StatusBadge from '../components/StatusBadge.vue'

/** 福利详情：全部结构化字段（未知显示"未确认"）、等级与理由、三类链接、证据、冲突、版本历史、当前状态提示 */
const route = useRoute()
const now = useClock(60_000)

const offer = shallowRef<OfferDetail | null>(null)
const loading = ref(true)
const error = ref<string | null>(null)
const notFound = ref(false)
let seq = 0

async function load(): Promise<void> {
  const id = String(route.params.id ?? '')
  const current = ++seq
  loading.value = true
  error.value = null
  notFound.value = false
  if (!id) {
    error.value = '缺少福利 ID'
    loading.value = false
    return
  }
  try {
    const result = await getOffer(id)
    if (current !== seq) return
    offer.value = result
  } catch (err) {
    if (current !== seq) return
    notFound.value = err instanceof ApiError && err.status === 404
    error.value = errorMessage(err)
  } finally {
    if (current === seq) loading.value = false
  }
}

watch(() => route.params.id, () => void load(), { immediate: true })

const o = computed(() => offer.value)

/** 字段在 unknown_fields 中 → "未确认"；否则显示值或给定兜底 */
function text(field: string, value: string | null | undefined, empty = '—'): string {
  const current = o.value
  if (!current) return empty
  return current.unknown_fields.includes(field) ? '未确认' : (value ?? empty)
}

const amountText = computed(() => {
  const current = o.value
  if (!current) return ''
  if (current.unknown_fields.includes('amount')) return '未确认'
  const unit = current.unknown_fields.includes('unit') ? '未确认' : (current.unit ?? '')
  if (current.amount === null && unit === '') return '—'
  return [current.amount === null ? '' : formatNumber(current.amount), unit].filter(Boolean).join(' ')
})

const validity = computed(() => validityText(o.value?.ends_at ?? null, now.value))
const unknownLabels = computed(() => (o.value?.unknown_fields ?? []).map(fieldLabel))
const changedLabels = computed(() => (o.value?.changed_fields ?? []).map(fieldLabel))
const statusTone = computed<BadgeTone>(() => ACTIVITY_STATUS_TONE[o.value?.activity_status ?? 'unknown'] ?? 'muted')
const statusLabel = computed(() => ACTIVITY_STATUS_LABELS[o.value?.activity_status ?? 'unknown'] ?? o.value?.activity_status ?? '状态未知')

const flags = computed(() => {
  const f = o.value?.flags
  const out: { label: string; tone: BadgeTone }[] = []
  if (!f) return out
  if (f.is_new) out.push({ label: '今日新增', tone: 'accent' })
  if (f.is_changed) out.push({ label: '今日变更', tone: 'info' })
  if (f.newly_confirmed) out.push({ label: '新获官方确认', tone: 'success' })
  if (f.is_expiring) out.push({ label: '即将过期', tone: 'warning' })
  return out
})

const versions = computed(() => [...(o.value?.versions ?? [])].sort((a, b) => b.version - a.version))
</script>

<template>
  <div class="container page">
    <nav class="small breadcrumb" aria-label="面包屑">
      <RouterLink to="/">首页</RouterLink>
      <span aria-hidden="true">/</span>
      <span class="muted">{{ o?.product ?? '福利详情' }}</span>
    </nav>

    <div v-if="loading" class="loading">正在加载福利详情…</div>

    <EmptyState v-else-if="!o" :title="notFound ? '未找到该福利' : '无法加载福利详情'" :description="error">
      <RouterLink to="/" class="btn">返回首页</RouterLink>
      <button class="btn btn--primary" type="button" @click="load">重试</button>
    </EmptyState>

    <template v-else>
      <div v-if="o.current_note" class="banner banner--warn" role="status">
        <span class="banner__body"><strong>当前状态提示：</strong>{{ o.current_note }}</span>
      </div>

      <section class="card od__head" aria-label="福利概况">
        <div class="row">
          <span v-if="o.category" class="chip">{{ o.category }}</span>
          <GradeBadge :grade="o.grade" :reason="o.grade_reason" />
          <StatusBadge :label="statusLabel" :tone="statusTone" />
          <StatusBadge v-for="flag in flags" :key="flag.label" :label="flag.label" :tone="flag.tone" />
        </div>
        <h1 class="page-title break">{{ o.title }}</h1>
        <p class="small muted break">
          {{ o.product }}<span v-if="o.product_version"> · {{ o.product_version }}</span>
          <span v-if="o.benefit_type"> · {{ o.benefit_type }}</span>
          · 版本 v{{ o.version }}
        </p>
        <p class="od__summary break">{{ o.summary }}</p>
      </section>

      <section class="card stack" aria-label="关键信息">
        <h2 class="card__title">关键信息</h2>
        <dl class="kv">
          <dt>奖励</dt>
          <dd><strong class="od__amount">{{ amountText }}</strong></dd>
          <dt>适用模型</dt>
          <dd class="break">{{ text('models', o.models.length > 0 ? o.models.join('、') : null) }}</dd>
          <dt>有效期</dt>
          <dd>
            <span class="od__validity" :class="`od__validity--${validity.tone}`">{{ validity.text }}</span>
            <span v-if="o.starts_at" class="small muted">· 开始 {{ text('starts_at', formatDateTime(o.starts_at)) }}</span>
            <span v-if="o.validity_after_claim || o.unknown_fields.includes('validity_after_claim')" class="small muted">
              · 领取后 {{ text('validity_after_claim', o.validity_after_claim) }} 内有效
            </span>
          </dd>
          <dt>适用条件</dt>
          <dd class="break">{{ text('conditions', o.conditions) }}</dd>
          <dt>地区</dt>
          <dd>{{ text('region', o.region) }}</dd>
          <dt>适用人群</dt>
          <dd class="break">{{ text('eligibility', o.eligibility) }}</dd>
          <dt>需绑卡</dt>
          <dd>{{ o.unknown_fields.includes('requires_card') ? '未确认' : yesNoUnknown(o.requires_card) }}</dd>
          <dt>需付费</dt>
          <dd>{{ o.unknown_fields.includes('is_paid') ? '未确认' : yesNoUnknown(o.is_paid) }}</dd>
          <dt>需实名</dt>
          <dd>{{ o.unknown_fields.includes('requires_real_name') ? '未确认' : yesNoUnknown(o.requires_real_name) }}</dd>
          <dt>需完成任务</dt>
          <dd class="break">{{ text('requires_tasks', o.requires_tasks, '无') }}</dd>
          <dt>领取方式</dt>
          <dd class="break">{{ text('claim_method', o.claim_method) }}</dd>
          <template v-if="o.redemption_code && !o.unknown_fields.includes('redemption_code')">
            <dt>兑换码</dt>
            <dd><code class="od__code break">{{ o.redemption_code }}</code></dd>
          </template>
        </dl>

        <div class="banner od__grade">
          <span class="banner__body">
            <strong>验证等级 {{ o.grade }} · {{ GRADE_LABELS[o.grade] }}。</strong>{{ GRADE_DESCRIPTIONS[o.grade] }}。
            <span class="break">判定理由：{{ o.grade_reason }}</span>
          </span>
        </div>

        <p v-if="unknownLabels.length > 0" class="small muted break">
          未确认字段：{{ unknownLabels.join('、') }}。系统不会用猜测填充这些信息。
        </p>
        <p v-if="changedLabels.length > 0" class="small text-2 break">本次实质变更：{{ changedLabels.join('、') }}</p>
      </section>

      <section class="card stack" aria-label="领取入口与来源链接">
        <h2 class="card__title">领取入口与来源链接</h2>
        <p class="small muted">
          链接分为领取入口、官方公告、原始来源三类，各自独立、互不冒充。系统仅验证公告与链接可达性，未实际领取；标注"需登录"的链接需要你自行登录完成领取。
        </p>
        <OfferLinks :links="o.links" />
      </section>

      <section class="card stack" aria-label="证据来源">
        <h2 class="card__title">证据来源</h2>
        <p class="small muted">
          证据 {{ o.evidence.length }} 条（记录计数 {{ o.evidence_count }}） · 独立来源 {{ o.independent_sources }} 个 ·
          {{ o.has_official ? '有官方证据' : '无官方证据' }} · 字段冲突 {{ o.conflicts_count }} 处
        </p>
        <EvidenceList :evidence="o.evidence" />
      </section>

      <section v-if="o.conflicts.length > 0" class="card stack" aria-label="字段冲突">
        <h2 class="card__title">字段冲突</h2>
        <div class="table-wrap">
          <table class="table table--compact">
            <thead>
              <tr><th>字段</th><th>官方取值</th><th>其他说法</th><th>处理</th><th>说明</th></tr>
            </thead>
            <tbody>
              <tr v-for="c in o.conflicts" :key="c.field">
                <td>{{ fieldLabel(c.field) }}</td>
                <td class="break">{{ c.official_value ?? '—' }}</td>
                <td>
                  <ul class="od__values">
                    <li v-for="(v, i) in c.other_values" :key="i" class="break">
                      {{ v.value }} <span class="small muted">（{{ v.evidence_ids.length }} 条证据）</span>
                    </li>
                  </ul>
                </td>
                <td>
                  <StatusBadge
                    :label="c.resolution === 'resolved_by_official' ? '以官方说明为准' : '未解决'"
                    :tone="c.resolution === 'resolved_by_official' ? 'success' : 'danger'"
                  />
                </td>
                <td class="break small muted">{{ c.note ?? '—' }}</td>
              </tr>
            </tbody>
          </table>
        </div>
      </section>

      <section class="card stack" aria-label="版本历史">
        <h2 class="card__title">版本历史</h2>
        <p v-if="versions.length === 0" class="small muted">暂无版本记录。</p>
        <ol class="od__versions">
          <li v-for="v in versions" :key="v.version" class="od__version">
            <div class="spread">
              <strong>v{{ v.version }}</strong>
              <span class="small muted num">{{ formatDateTime(v.changed_at) }}</span>
            </div>
            <p v-if="v.reason" class="small text-2 break">{{ v.reason }}</p>
            <ul v-if="v.changes.length > 0" class="od__changes">
              <li v-for="(change, i) in v.changes" :key="i" class="small break">
                <span class="od__field">{{ fieldLabel(change.field) }}</span>：{{ change.old ?? '（空）' }} → {{ change.new ?? '（空）' }}
              </li>
            </ul>
          </li>
        </ol>
      </section>

      <section class="card stack" aria-label="时间与简报记录">
        <h2 class="card__title">时间与简报记录</h2>
        <dl class="kv">
          <dt>首次发现</dt>
          <dd>{{ formatDateTime(o.first_seen_at) }}</dd>
          <dt>原文发布</dt>
          <dd>{{ text('published_at', o.published_at ? formatDateTime(o.published_at) : null) }}</dd>
          <dt>最近验证</dt>
          <dd>{{ o.last_verified_at ? formatDateTime(o.last_verified_at) : '尚未验证' }}</dd>
          <dt>活动标识</dt>
          <dd class="mono small break">{{ o.key }}</dd>
          <dt>出现在简报</dt>
          <dd>
            <span v-if="o.report_dates.length === 0">—</span>
            <span v-else class="row">
              <RouterLink v-for="date in o.report_dates" :key="date" :to="`/reports/${encodeURIComponent(date)}`" class="chip">{{ date }}</RouterLink>
            </span>
          </dd>
        </dl>
      </section>
    </template>
  </div>
</template>

<style scoped>
.breadcrumb {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
}
.od__head {
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.od__summary {
  font-size: 16px;
  color: var(--text-2);
}
.od__amount {
  font-size: 18px;
  color: var(--accent-strong);
}
.od__validity {
  font-weight: 600;
}
.od__validity--ok { color: var(--text); }
.od__validity--warn { color: var(--warning); }
.od__validity--ended { color: var(--text-3); }
.od__validity--muted { color: var(--text-3); font-weight: 400; }
.od__grade {
  color: var(--text-2);
}
.od__code {
  padding: 2px 8px;
  border-radius: var(--radius-xs);
  background: var(--surface-2);
  border: 1px solid var(--border);
}
.od__values {
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.od__versions {
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.od__version {
  padding: 10px 12px;
  border: 1px solid var(--border);
  border-radius: var(--radius-sm);
  background: var(--surface-2);
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.od__changes {
  display: flex;
  flex-direction: column;
  gap: 2px;
  margin-top: 4px;
}
.od__field {
  color: var(--text-3);
}
</style>
