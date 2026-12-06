import { createRouter, createWebHistory } from 'vue-router'

import HomeView from '../views/HomeView.vue'
import OfferDetailView from '../views/OfferDetailView.vue'
import ReportsView from '../views/ReportsView.vue'
import ReportDetailView from '../views/ReportDetailView.vue'
import ProgressView from '../views/ProgressView.vue'
import RunDetailView from '../views/RunDetailView.vue'
import SourcesView from '../views/SourcesView.vue'
import AdminView from '../views/AdminView.vue'
import MailSettingsView from '../views/MailSettingsView.vue'

export const router = createRouter({
  history: createWebHistory(),
  routes: [
    { path: '/', name: 'home', component: HomeView },
    { path: '/offers/:id', name: 'offer-detail', component: OfferDetailView },
    { path: '/reports', name: 'reports', component: ReportsView },
    { path: '/reports/:id', name: 'report-detail', component: ReportDetailView },
    { path: '/progress', name: 'progress', component: ProgressView },
    { path: '/runs/:id', name: 'run-detail', component: RunDetailView },
    { path: '/sources', name: 'sources', component: SourcesView },
    { path: '/admin', name: 'admin', component: AdminView },
    { path: '/settings/mail', name: 'mail-settings', component: MailSettingsView },
  ],
  scrollBehavior() {
    return { top: 0 }
  },
})

export default router
