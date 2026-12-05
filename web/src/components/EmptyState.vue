<script setup lang="ts">
defineProps<{ title: string; description?: string | null; compact?: boolean }>()
</script>

<template>
  <div class="empty" :class="{ 'empty--compact': compact }" role="status">
    <div class="empty__icon" aria-hidden="true"></div>
    <p class="empty__title">{{ title }}</p>
    <p v-if="description" class="empty__desc">{{ description }}</p>
    <div v-if="$slots.default" class="empty__actions">
      <slot />
    </div>
  </div>
</template>
