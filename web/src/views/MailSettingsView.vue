<script setup lang="ts">
import { onMounted, ref, shallowRef, watch } from 'vue'
import { getMailSettings, sendTestMail, updateMailSettings } from '../api'
import type { MailSettings } from '../api/types'
import { useAdminSession } from '../composables/useAdminSession'
import { useToast } from '../composables/useToast'
import { errorMessage } from '../utils/errors'
import PassphraseForm from '../components/PassphraseForm.vue'
import ToggleSwitch from '../components/ToggleSwitch.vue'
import RecipientsManager from '../components/mail/RecipientsManager.vue'
import DeliveriesTable from '../components/mail/DeliveriesTable.vue'

const { authenticated, csrfToken, notConfigured, sessionLost, checking, check, login, logout } = useAdminSession()
const toast = useToast()

const settings = shallowRef<MailSettings | null>(null)
const loading = ref(false)
const loginLoading = ref(false)
const loginError = ref<string | null>(null)
const testTo = ref('')
const sendingTest = ref(false)

async function loadSettings(): Promise<void> {
  if (!authenticated.value) {
    settings.value = null
    return
  }
  loading.value = true
  try {
    settings.value = await getMailSettings()
  } catch (e) {
    toast.error(errorMessage(e))
  } finally {
    loading.value = false
  }
}

async function onLogin(password: string): Promise<void> {
  loginLoading.value = true
  loginError.value = null
  try {
    await login(password)
    await loadSettings()
  } catch (e) {
    loginError.value = errorMessage(e)
  } finally {
    loginLoading.value = false
  }
}

async function onToggleEnabled(next: boolean): Promise<void> {
  if (!csrfToken.value) return
  try {
    settings.value = await updateMailSettings(csrfToken.value, { email_enabled: next })
    toast.success(next ? '已启用邮件推送' : '已停用邮件推送')
  } catch (e) {
    toast.error(errorMessage(e))
  }
}

async function onSendTest(): Promise<void> {
  if (!csrfToken.value) return
  sendingTest.value = true
  try {
    const res = await sendTestMail(csrfToken.value, testTo.value.trim() || undefined)
    if (res.status === 'sent') {
      toast.success(res.message)
    } else {
      toast.error(res.message)
    }
  } catch (e) {
    toast.error(errorMessage(e))
  } finally {
    sendingTest.value = false
  }
}

async function onLogout(): Promise<void> {
  await logout()
  settings.value = null
}

watch(authenticated, (ok) => {
  if (ok) void loadSettings()
  else settings.value = null
})

onMounted(async () => {
  await check()
  if (authenticated.value) await loadSettings()
})
</script>

<template>
  <main class="container page">
    <div class="page__head">
      <div>
        <h1 class="page__title">邮件设置</h1>
        <p class="page__sub">收件地址与投递记录属于受保护数据，需输入管理口令后才可查看与修改。</p>
      </div>
      <button v-if="authenticated" class="btn btn--ghost" type="button" @click="onLogout">退出登录</button>
    </div>

    <div v-if="notConfigured" class="card banner banner--warn">
      <strong>管理员认证未配置</strong>
      <p>请在服务端 <code>.env</code> 中配置 <code>ADMIN_PASSWORD_HASH</code> 与 <code>SESSION_SIGNING_KEY</code>。</p>
    </div>

    <section v-else-if="!authenticated" class="card panel">
      <p v-if="sessionLost" class="hint hint--warn">会话已过期或失效，请重新验证口令。</p>
      <PassphraseForm :loading="loginLoading || checking" :error-title="loginError" @submit="onLogin" />
    </section>

    <template v-else-if="settings">
      <section class="card panel stack">
        <div class="row-between">
          <div>
            <h2>邮件投递开关</h2>
            <p class="muted">关闭后简报仍正常发布到 Web，但不会发送电子邮件。</p>
          </div>
          <ToggleSwitch :model-value="settings.email_enabled" @update:model-value="onToggleEnabled" />
        </div>
      </section>

      <section class="card panel stack">
        <h2>收件人列表</h2>
        <RecipientsManager :items="settings.items" :initialized="settings.initialized" :csrf-token="csrfToken" @changed="loadSettings" />
      </section>

      <section class="card panel stack">
        <h2>发送测试邮件</h2>
        <form class="row-gap" @submit.prevent="onSendTest">
          <input v-model="testTo" class="input" type="email" placeholder="留空则发送给所有已启用的收件人" />
          <button class="btn btn--primary" type="submit" :disabled="sendingTest">
            {{ sendingTest ? '发送中…' : '发送测试邮件' }}
          </button>
        </form>
      </section>

      <section class="card panel stack">
        <h2>投递历史</h2>
        <DeliveriesTable />
      </section>
    </template>
  </main>
</template>

<style scoped>
.stack { display: flex; flex-direction: column; gap: 12px; }
.row-between { display: flex; align-items: center; justify-content: space-between; gap: 16px; flex-wrap: wrap; }
.row-gap { display: flex; gap: 10px; flex-wrap: wrap; }
.row-gap .input { flex: 1; min-width: 240px; }
</style>
