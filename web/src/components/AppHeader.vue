<script setup lang="ts">
import { ref } from 'vue'
import { RouterLink, useRoute } from 'vue-router'

const route = useRoute()
const menuOpen = ref(false)

function isActive(prefix: string): boolean {
  if (prefix === '/') return route.path === '/'
  return route.path === prefix || route.path.startsWith(`${prefix}/`)
}
function closeMenu(): void {
  menuOpen.value = false
}
</script>

<template>
  <header class="header">
    <div class="container header__inner">
      <RouterLink to="/" class="brand" @click="closeMenu">
        <span class="brand__logo-wrap"><img class="brand__logo" src="/logo.png" alt="AI 鸡蛋雷达 Logo" width="36" height="36" /></span>
        <span class="brand__text">
          <strong class="brand__name">AI 鸡蛋雷达</strong>
          <small class="brand__tag">每日 AI 免费福利雷达</small>
        </span>
      </RouterLink>

      <button
        class="header__toggle"
        type="button"
        :aria-expanded="menuOpen"
        aria-controls="main-nav"
        @click="menuOpen = !menuOpen"
      >
        <span class="sr-only">{{ menuOpen ? '收起菜单' : '展开菜单' }}</span>
        <span class="header__bars" aria-hidden="true"></span>
      </button>

      <nav id="main-nav" class="nav" :class="{ 'nav--open': menuOpen }" aria-label="主导航">
        <RouterLink class="nav__link" :class="{ 'is-active': isActive('/') }" to="/" @click="closeMenu">首页</RouterLink>
        <RouterLink class="nav__link" :class="{ 'is-active': isActive('/reports') }" to="/reports" @click="closeMenu">历史简报</RouterLink>
        <RouterLink class="nav__link" :class="{ 'is-active': isActive('/progress') || isActive('/runs') }" to="/progress" @click="closeMenu">采集进度</RouterLink>
        <RouterLink class="nav__link" :class="{ 'is-active': isActive('/sources') }" to="/sources" @click="closeMenu">消息源</RouterLink>
        <RouterLink class="nav__link" :class="{ 'is-active': isActive('/settings') }" to="/settings/mail" @click="closeMenu">邮件设置</RouterLink>
      </nav>
    </div>
  </header>
</template>

<style scoped>
.header {
  position: sticky;
  top: 0;
  z-index: 20;
  background: color-mix(in srgb, var(--surface) 88%, transparent);
  backdrop-filter: blur(10px);
  -webkit-backdrop-filter: blur(10px);
  border-bottom: 1px solid var(--border);
}
.header__inner {
  display: flex;
  align-items: center;
  gap: 12px 20px;
  min-height: var(--header-h);
  flex-wrap: wrap;
}
.brand {
  display: inline-flex;
  align-items: center;
  gap: 10px;
  text-decoration: none;
  color: var(--text);
  padding: 8px 0;
  margin-right: auto;
}
.brand:hover {
  text-decoration: none;
  color: var(--text);
}
.brand__logo-wrap {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 40px;
  height: 40px;
  border-radius: 50%;
  background: linear-gradient(160deg, #fffaf0, var(--accent-soft));
  border: 1px solid var(--accent-border);
  box-shadow: 0 2px 8px rgba(229, 137, 43, 0.22);
  flex: none;
}
.brand__logo {
  width: 30px;
  height: 30px;
  object-fit: contain;
}
.brand__text {
  display: flex;
  flex-direction: column;
  line-height: 1.2;
}
.brand__name {
  font-size: 17px;
  letter-spacing: 0.2px;
}
.brand__tag {
  color: var(--text-3);
  font-size: 12px;
}
.nav {
  display: flex;
  align-items: center;
  gap: 2px;
  overflow-x: auto;
  -webkit-overflow-scrolling: touch;
  scrollbar-width: none;
}
.nav::-webkit-scrollbar {
  display: none;
}
.nav__link {
  padding: 6px 12px;
  border-radius: 999px;
  color: var(--text-2);
  font-size: 14px;
  white-space: nowrap;
}
.nav__link:hover {
  background: var(--surface-2);
  color: var(--text);
  text-decoration: none;
}
.nav__link.is-active {
  background: var(--accent-soft);
  color: var(--accent-strong);
  font-weight: 600;
}
.header__toggle {
  display: none;
  width: 40px;
  height: 40px;
  border: 1px solid var(--border);
  border-radius: var(--radius-sm);
  background: var(--surface);
  cursor: pointer;
  position: relative;
}
.header__bars,
.header__bars::before,
.header__bars::after {
  position: absolute;
  left: 10px;
  width: 18px;
  height: 2px;
  background: var(--text-2);
  border-radius: 2px;
  content: '';
  transition: transform 0.15s;
}
.header__bars {
  top: 19px;
}
.header__bars::before {
  top: -6px;
}
.header__bars::after {
  top: 6px;
}
.header__toggle[aria-expanded='true'] .header__bars {
  transform: rotate(45deg);
}
.header__toggle[aria-expanded='true'] .header__bars::before {
  transform: rotate(-90deg) translateX(-6px);
}
.header__toggle[aria-expanded='true'] .header__bars::after {
  opacity: 0;
}
@media (max-width: 767px) {
  .header__inner {
    flex-wrap: nowrap;
  }
  .brand__tag {
    display: none;
  }
  .header__toggle {
    display: inline-block;
  }
  .nav {
    display: none;
    order: 3;
    flex-basis: 100%;
    flex-direction: column;
    align-items: stretch;
    padding: 4px 0 10px;
    gap: 4px;
  }
  .nav--open {
    display: flex;
  }
  .nav__link {
    padding: 10px 12px;
    border-radius: var(--radius-sm);
    font-size: 15px;
  }
}
</style>
