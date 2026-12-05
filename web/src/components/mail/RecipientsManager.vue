<script setup lang="ts">
import { computed, onBeforeUnmount, ref, shallowRef, watch } from 'vue'
import { addRecipient, deleteRecipient, updateRecipient } from '../../api'
import type { Recipient } from '../../api/types'
import { UNAUTHORIZED_EVENT } from '../../api/client'
import { useToast } from '../../composables/useToast'
import { errorMessage, errorLines } from '../../utils/errors'
import { formatDateTime } from '../../utils/format'
import StatusBadge from '../StatusBadge.vue'
import ToggleSwitch from '../ToggleSwitch.vue'

/**
 * 收件人管理（仅在服务端确认会话有效后由父组件挂载）。
 * 组件卸载（会话失效）时，所有含邮箱地址的内存状态随组件一起销毁。
 */
const props = defineProps<{ items: Recipient[]; initialized: boolean; csrfToken: string | null }>()
const emit = defineEmits<{ (e: 'changed'): void }>()
const toast = useToast()

const EMAIL_RE = /^[^\s@]+@[^\s@]+\.[^\s@]+$/

const newEmail = ref('')
const adding = ref(false)
const addError = ref<string | null>(null)

const editingId = ref<string | null>(null)
const editEmail = ref('')
const editError = ref<string | null>(null)

const removingId = ref<string | null>(null)

/** 进行中的操作（按收件人 ID） */
const pending = ref<Record<string, boolean>>({})
function setPending(id: string, value: boolean): void {
  const next = { ...pending.value }
  if (value) next[id] = true
  else delete next[id]
  pending.value = next
}
function isPending(id: string): boolean {
  return pending.value[id] === true
}

/** 开关的本地乐观状态；父组件重新加载后以服务端数据为准 */
const enabledOverride = ref<Record<string, boolean>>({})
watch(
  () => props.items,
  () => {
    enabledOverride.value = {}
  },
)
function isEnabled(recipient: Recipient): boolean {
  return enabledOverride.value[recipient.id] ?? recipient.enabled
}

async function onAdd(): Promise<void> {
  const email = newEmail.value.trim()
  addError.value = null
  if (!EMAIL_RE.test(email)) {
    addError.value = '请输入有效的邮箱地址'
    return
  }
  adding.value = true
  try {
    await addRecipient(props.csrfToken, { email })
    newEmail.value = ''
    toast.success('已添加收件地址', `${email} 此后创建的投递会发送到该地址。`)
    emit('changed')
  } catch (err) {
    addError.value = errorMessage(err)
  } finally {
    adding.value = false
  }
}

async function onToggle(recipient: Recipient, next: boolean): Promise<void> {
  enabledOverride.value = { ...enabledOverride.value, [recipient.id]: next }
  setPending(recipient.id, true)
  try {
    await updateRecipient(props.csrfToken, recipient.id, { enabled: next })
    toast.success(next ? '已启用收件地址' : '已停用收件地址', recipient.email)
    emit('changed')
  } catch (err) {
    const rest = { ...enabledOverride.value }
    delete rest[recipient.id]
    enabledOverride.value = rest
    toast.error('修改失败', errorMessage(err))
  } finally {
    setPending(recipient.id, false)
  }
}

function startEdit(recipient: Recipient): void {
  editingId.value = recipient.id
  editEmail.value = recipient.email
  editError.value = null
}

function cancelEdit(): void {
  editingId.value = null
  editEmail.value = ''
  editError.value = null
}

async function onSaveEdit(recipient: Recipient): Promise<void> {
  const email = editEmail.value.trim()
  editError.value = null
  if (!EMAIL_RE.test(email)) {
    editError.value = '请输入有效的邮箱地址'
    return
  }
  setPending(recipient.id, true)
  try {
    await updateRecipient(props.csrfToken, recipient.id, { email })
    cancelEdit()
    toast.success('已更新收件地址', email)
    emit('changed')
  } catch (err) {
    editError.value = [errorMessage(err), ...errorLines(err)].join('；')
  } finally {
    setPending(recipient.id, false)
  }
}

function askRemove(recipient: Recipient): void {
  removingId.value = recipient.id
}

async function confirmRemove(recipient: Recipient): Promise<void> {
  setPending(recipient.id, true)
  try {
    await deleteRecipient(props.csrfToken, recipient.id)
    removingId.value = null
    toast.success('已删除收件地址', recipient.email)
    emit('changed')
  } catch (err) {
    toast.error('删除失败', errorMessage(err))
  } finally {
    setPending(recipient.id, false)
  }
}

// 会话失效（401）时立即丢弃内存中的地址
function onUnauthorized(): void {
  newEmail.value = ''
  editEmail.value = ''
  cancelEdit()
  removingId.value = null
}
if (typeof window !== 'undefined') {
  window.addEventListener(UNAUTHORIZED_EVENT, onUnauthorized)
  onBeforeUnmount(() => window.removeEventListener(UNAUTHORIZED_EVENT, onUnauthorized))
}

const enabledCount = computed(() => props.items.filter(r => r.enabled).length)
</script>

<template>
  <section class="card stack" aria-label="收件地址">
    <div class="spread">
      <h2 class="card__title rcpt__title">收件地址</h2>
      <span class="small muted">共 {{ items.length }} 个 · 已启用 {{ enabledCount }} 个</span>
    </div>

    <p v-if="!initialized" class="banner banner--info">
      <span class="banner__body">收件设置尚未初始化：服务器还没有导入任何收件人。添加第一个地址后即可接收简报邮件。</span>
    </p>

    <ul v-if="items.length > 0" class="rcpt__list">
      <li v-for="r in items" :key="r.id" class="rcpt">
        <template v-if="editingId === r.id">
          <form class="rcpt__edit" @submit.prevent="onSaveEdit(r)">
            <label class="control grow">
              <span class="control__label">新的邮箱地址</span>
              <input v-model="editEmail" class="input" type="email" autocomplete="off" spellcheck="false" />
            </label>
            <div class="row">
              <button class="btn btn--primary btn--sm" type="submit" :disabled="isPending(r.id)">保存</button>
              <button class="btn btn--sm" type="button" @click="cancelEdit">取消</button>
            </div>
          </form>
          <p v-if="editError" class="field-error break" role="alert">{{ editError }}</p>
        </template>
        <template v-else>
          <div class="rcpt__main break">{{ r.email }}</div>
          <div class="row">
            <ToggleSwitch
              :model-value="isEnabled(r)"
              :label="isEnabled(r) ? '已启用' : '已停用'"
              :disabled="isPending(r.id)"
              @update:model-value="onToggle(r, $event)"
            />
            <button class="btn btn--ghost btn--sm" type="button" :disabled="isPending(r.id)" @click="startEdit(r)">编辑</button>
            <button class="btn btn--danger btn--sm" type="button" :disabled="isPending(r.id)" @click="askRemove(r)">删除</button>
          </div>
          <div class="rcpt__meta small muted">创建于 {{ formatDateTime(r.created_at) }} · 更新于 {{ formatDateTime(r.updated_at) }}</div>
        </template>

        <div v-if="removingId === r.id" class="banner banner--danger rcpt__confirm" role="alert">
          <span class="banner__body break">确认删除 {{ r.email }}？此后的投递将不再发送到该地址，已有的发送记录不受影响。</span>
          <button class="btn btn--danger btn--sm" type="button" :disabled="isPending(r.id)" @click="confirmRemove(r)">确认删除</button>
          <button class="btn btn--sm" type="button" @click="removingId = null">取消</button>
        </div>
      </li>
    </ul>
    <p v-else class="small muted">还没有收件地址。</p>

    <form class="rcpt__add" @submit.prevent="onAdd">
      <label class="control grow">
        <span class="control__label">新增收件地址</span>
        <input v-model="newEmail" class="input" type="email" placeholder="name@example.com" autocomplete="off" spellcheck="false" />
      </label>
      <button class="btn btn--primary" type="submit" :disabled="adding">{{ adding ? '添加中…' : '添加' }}</button>
    </form>
    <p v-if="addError" class="field-error break" role="alert">{{ addError }}</p>
    <p class="small muted">新增、修改、停用或删除收件地址，仅对此后创建的投递生效。</p>
  </section>
</template>

<style scoped>
.rcpt__title {
  margin-bottom: 0;
}
.rcpt__list {
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.rcpt {
  display: grid;
  grid-template-columns: minmax(0, 1fr) auto;
  gap: 4px 12px;
  align-items: center;
  padding: 10px 12px;
  border: 1px solid var(--border);
  border-radius: var(--radius-sm);
  background: var(--surface-2);
}
.rcpt__main {
  font-weight: 600;
  overflow-wrap: anywhere;
}
.rcpt__meta {
  grid-column: 1 / -1;
}
.rcpt__edit {
  display: flex;
  flex-wrap: wrap;
  gap: 8px 12px;
  align-items: flex-end;
  grid-column: 1 / -1;
}
.rcpt__confirm {
  grid-column: 1 / -1;
}
.rcpt__add {
  display: flex;
  flex-wrap: wrap;
  gap: 8px 12px;
  align-items: flex-end;
}
@media (max-width: 600px) {
  .rcpt {
    grid-template-columns: minmax(0, 1fr);
  }
}
</style>
