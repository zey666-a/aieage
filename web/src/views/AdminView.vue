<script setup lang="ts">
import { computed, onMounted, ref, shallowRef, watch } from 'vue'
import {
  approveConfigChange,
  batchSources,
  cancelRun,
  importSources,
  listAdminSources,
  listAudit,
  listConfigChanges,
  rollbackConfigChange,
  setSourceEnabled,
  startRun,
  testSource,
  validateSources,
} from '../api'
import type { AdminSource, AuditEntry, ConfigChange } from '../api/types'
import { useAdminSession } from '../composables/useAdminSession'
import { useToast } from '../composables/useToast'
import { errorMessage } from '../utils/errors'
import { formatDateTime } from '../utils/format'
import PassphraseForm from '../components/PassphraseForm.vue'
import StatusBadge from '../components/StatusBadge.vue'
import ToggleSwitch from '../components/ToggleSwitch.vue'

const { authenticated, csrfToken, notConfigured, sessionLost, checking, check, login, logout } = useAdminSession()
const toast = useToast()

const tab = ref<'sources' | 'changes' | 'audit'>('sources')
const loginLoading = ref(false)
const loginError = ref<string | null>(null)
const sources = shallowRef<AdminSource[]>([])
const changes = shallowRef<ConfigChange[]>([])
const audits = shallowRef<AuditEntry[]>([])
const busy = ref(false)
const activeRunId = ref<string | null>(null)
const catFilter = ref('')
const keyword = ref('')

const filteredSources = computed(() => {
  const q = keyword.value.trim().toLowerCase()
  return sources.value.filter((s) => {
    if (catFilter.value && s.category !== catFilter.value) return false
    if (q && !s.name.toLowerCase().includes(q) && !s.id.toLowerCase().includes(q) && !(s.product ?? '').toLowerCase().includes(q)) return false
    return true
  })
})

const categories = computed(() => Array.from(new Set(sources.value.map((s) => s.category))).sort())

async function onBatch(ids: string[] | 'all_ready' | 'all', action: 'enable' | 'disable'): Promise<void> {
  if (!csrfToken.value) return
  busy.value = true
  try {
    const res = await batchSources(csrfToken.value, { ids, action })
    toast.success(`批量操作完成：已更新 ${res.updated} 个来源`)
    await loadAll()
  } catch (e) {
    toast.error(errorMessage(e))
  } finally {
    busy.value = false
  }
}

async function loadAll(): Promise<void> {
  if (!authenticated.value) return
  try {
    const [s, c, a] = await Promise.all([listAdminSources(), listConfigChanges(), listAudit({ page: 1, page_size: 50 })])
    sources.value = s
    changes.value = c
    audits.value = a.items
  } catch (e) {
    toast.error(errorMessage(e))
  }
}

async function onLogin(password: string): Promise<void> {
  loginLoading.value = true
  loginError.value = null
  try {
    await login(password)
    await loadAll()
  } catch (e) {
    loginError.value = errorMessage(e)
  } finally {
    loginLoading.value = false
  }
}

async function onStartRun(sendMail: boolean): Promise<void> {
  if (!csrfToken.value) return
  busy.value = true
  try {
    const res = await startRun(csrfToken.value, { send_mail: sendMail })
    activeRunId.value = res.run_id
    toast.success(`已启动采集运行 ${res.run_id}`)
  } catch (e) {
    toast.error(errorMessage(e))
  } finally {
    busy.value = false
  }
}

async function onCancelRun(): Promise<void> {
  if (!csrfToken.value || !activeRunId.value) return
  try {
    await cancelRun(csrfToken.value, activeRunId.value)
    toast.success('已发送中断指令')
  } catch (e) {
    toast.error(errorMessage(e))
  }
}

async function onImportSeed(): Promise<void> {
  if (!csrfToken.value) return
  busy.value = true
  try {
    const res = await importSources(csrfToken.value, { format: 'seed' })
    toast.success(`导入完成：新增 ${res.inserted}，更新 ${res.updated}，跳过 ${res.skipped}`)
    await loadAll()
  } catch (e) {
    toast.error(errorMessage(e))
  } finally {
    busy.value = false
  }
}

async function onValidateAll(): Promise<void> {
  if (!csrfToken.value) return
  try {
    const res = await validateSources(csrfToken.value, { mode: 'agent' })
    toast.success(`已触发候选验证任务 ${res.run_id}`)
  } catch (e) {
    toast.error(errorMessage(e))
  }
}

async function onToggleSource(src: AdminSource, enabled: boolean): Promise<void> {
  if (!csrfToken.value) return
  try {
    await setSourceEnabled(csrfToken.value, src.id, enabled)
    toast.success(`${src.name} 已${enabled ? '启用' : '停用'}`)
    await loadAll()
  } catch (e) {
    toast.error(errorMessage(e))
  }
}

async function onTestSource(src: AdminSource): Promise<void> {
  if (!csrfToken.value) return
  try {
    const res = await testSource(csrfToken.value, src.id)
    if (res.ok) toast.success(`${src.name} 可达 (${res.http_status ?? '-'}, ${res.ms}ms)`)
    else toast.error(`${src.name} 测试失败: ${res.note}`)
  } catch (e) {
    toast.error(errorMessage(e))
  }
}

async function onApproveChange(id: string): Promise<void> {
  if (!csrfToken.value) return
  try {
    await approveConfigChange(csrfToken.value, id)
    toast.success('已批准并应用变更')
    await loadAll()
  } catch (e) {
    toast.error(errorMessage(e))
  }
}

async function onRollbackChange(id: string): Promise<void> {
  if (!csrfToken.value) return
  try {
    await rollbackConfigChange(csrfToken.value, id)
    toast.success('已回滚变更')
    await loadAll()
  } catch (e) {
    toast.error(errorMessage(e))
  }
}

watch(authenticated, (ok) => {
  if (ok) void loadAll()
  else {
    sources.value = []
    changes.value = []
    audits.value = []
  }
})

onMounted(async () => {
  await check()
  if (authenticated.value) await loadAll()
})
</script>

<template>
  <main class="container page">
    <div class="page__head">
      <div>
        <h1 class="page__title">管理控制台</h1>
        <p class="page__sub">来源管理、运行控制、配置变更审批与审计日志。</p>
      </div>
      <button v-if="authenticated" class="btn btn--ghost" type="button" @click="logout">退出登录</button>
    </div>

    <div v-if="notConfigured" class="card banner banner--warn">
      <strong>管理员认证未配置</strong>
      <p>请在服务端 <code>.env</code> 中配置 <code>ADMIN_PASSWORD_HASH</code> 与 <code>SESSION_SIGNING_KEY</code>。</p>
    </div>

    <section v-else-if="!authenticated" class="card panel">
      <p v-if="sessionLost" class="hint hint--warn">会话已过期，请重新输入管理口令。</p>
      <PassphraseForm :loading="loginLoading || checking" :error-title="loginError" @submit="onLogin" />
    </section>

    <template v-else>
      <section class="card panel row-gap">
        <button class="btn btn--primary" type="button" :disabled="busy" @click="onStartRun(false)">立即采集（不发邮件）</button>
        <button class="btn" type="button" :disabled="busy" @click="onStartRun(true)">立即采集并发送简报</button>
        <button v-if="activeRunId" class="btn btn--danger" type="button" @click="onCancelRun">中断当前运行</button>
        <button class="btn" type="button" :disabled="busy" @click="onImportSeed">导入 300 候选种子</button>
        <button class="btn" type="button" :disabled="busy" @click="onValidateAll">批量验证候选来源</button>
      </section>

      <div class="tabs">
        <button class="tab" :class="{ 'is-active': tab === 'sources' }" type="button" @click="tab = 'sources'">来源管理 ({{ sources.length }})</button>
        <button class="tab" :class="{ 'is-active': tab === 'changes' }" type="button" @click="tab = 'changes'">配置变更 ({{ changes.length }})</button>
        <button class="tab" :class="{ 'is-active': tab === 'audit' }" type="button" @click="tab = 'audit'">审计日志 ({{ audits.length }})</button>
      </div>

      <section v-if="tab === 'sources'" class="card panel table-wrap">
        <div class="row-gap" style="margin-bottom: 12px;">
          <input v-model="keyword" class="input" type="search" placeholder="筛选 ID / 名称 / 产品" style="max-width: 220px;" />
          <select v-model="catFilter" class="input" style="max-width: 160px;">
            <option value="">全部分类</option>
            <option v-for="c in categories" :key="c" :value="c">{{ c }}</option>
          </select>
          <button class="btn btn--primary btn--sm" type="button" :disabled="busy" @click="onBatch('all_ready', 'enable')">一键启用已验证 (ready)</button>
          <button class="btn btn--sm" type="button" :disabled="busy || !filteredSources.length" @click="onBatch(filteredSources.map((s) => s.id), 'enable')">
            一键启用当前筛选 ({{ filteredSources.length }})
          </button>
          <button class="btn btn--sm" type="button" :disabled="busy" @click="onBatch('all', 'enable')">一键启用全部</button>
          <button class="btn btn--sm" type="button" :disabled="busy" @click="onBatch('all', 'disable')">一键停用全部</button>
        </div>
        <table class="table">
          <thead>
            <tr><th>ID</th><th>名称</th><th>分类</th><th>适配器</th><th>状态</th><th>启用</th><th>操作</th></tr>
          </thead>
          <tbody>
            <tr v-for="s in filteredSources" :key="s.id">
              <td><code>{{ s.id }}</code></td>
              <td>{{ s.name }}</td>
              <td>{{ s.category }}</td>
              <td>{{ s.adapter }}</td>
              <td><StatusBadge :label="s.lifecycle" /></td>
              <td><ToggleSwitch :model-value="s.enabled" @update:model-value="(v: boolean) => onToggleSource(s, v)" /></td>
              <td><button class="btn btn--sm" type="button" @click="onTestSource(s)">测试连通</button></td>
            </tr>
          </tbody>
        </table>
      </section>

      <section v-else-if="tab === 'changes'" class="card panel table-wrap">
        <table class="table">
          <thead>
            <tr><th>目标</th><th>字段</th><th>新值</th><th>理由</th><th>状态</th><th>操作</th></tr>
          </thead>
          <tbody>
            <tr v-for="c in changes" :key="c.id">
              <td><code>{{ c.target_id }}</code></td>
              <td>{{ c.field }}</td>
              <td><code>{{ c.new_value }}</code></td>
              <td>{{ c.reason }}</td>
              <td><StatusBadge :label="c.status" /></td>
              <td class="row-gap">
                <button v-if="c.status === 'proposal'" class="btn btn--sm btn--primary" type="button" @click="onApproveChange(c.id)">批准</button>
                <button v-if="c.status === 'applied'" class="btn btn--sm" type="button" @click="onRollbackChange(c.id)">回滚</button>
              </td>
            </tr>
          </tbody>
        </table>
      </section>

      <section v-else class="card panel table-wrap">
        <table class="table">
          <thead>
            <tr><th>时间</th><th>操作者</th><th>动作</th><th>目标</th><th>详情</th></tr>
          </thead>
          <tbody>
            <tr v-for="a in audits" :key="a.id">
              <td>{{ formatDateTime(a.created_at) }}</td>
              <td>{{ a.actor }}</td>
              <td>{{ a.action }}</td>
              <td>{{ a.target ?? '-' }}</td>
              <td>{{ a.detail ?? '-' }}</td>
            </tr>
          </tbody>
        </table>
      </section>
    </template>
  </main>
</template>

<style scoped>
.row-gap { display: flex; gap: 10px; flex-wrap: wrap; align-items: center; }
.tabs { display: flex; gap: 8px; margin: 16px 0 8px; }
.tab { padding: 8px 14px; border: 1px solid var(--border); background: var(--surface); border-radius: var(--radius); cursor: pointer; }
.tab.is-active { background: var(--accent); color: #fff; border-color: var(--accent); }
.table-wrap { overflow-x: auto; }
.table { width: 100%; border-collapse: collapse; font-size: 0.9rem; }
.table th, .table td { padding: 8px 10px; border-bottom: 1px solid var(--border); text-align: left; }
</style>
