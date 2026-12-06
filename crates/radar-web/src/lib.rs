//! Axum HTTP layer: public API, SSE progress, admin passphrase sessions,
//! mail settings, audit, and static SPA serving (design doc 06).

pub mod admin;
pub mod auth;
pub mod error;
pub mod public;

use std::sync::Arc;
use std::time::Instant;

use axum::routing::{get, patch, post};
use axum::Router;
use chrono::{DateTime, Utc};
use radar_core::clock;
use radar_mail::MailService;
use radar_runtime::Runtime;
use tokio::sync::Semaphore;
use tower_http::services::{ServeDir, ServeFile};
use tower_http::trace::TraceLayer;

pub struct AppState {
    pub rt: Arc<Runtime>,
    pub mail: Arc<MailService>,
    pub started_at: DateTime<Utc>,
    pub started_instant: Instant,
    pub sse_sem: Arc<Semaphore>,
}

impl AppState {
    pub fn new(rt: Arc<Runtime>, mail: Arc<MailService>) -> Arc<Self> {
        let sse_limit = rt.cfg.web.sse_max_connections.max(4) as usize;
        Arc::new(Self {
            rt,
            mail,
            started_at: clock::now(),
            started_instant: Instant::now(),
            sse_sem: Arc::new(Semaphore::new(sse_limit)),
        })
    }
}

pub fn router(state: Arc<AppState>) -> Router {
    let api_public = Router::new()
        .route("/status", get(public::status))
        .route("/health", get(public::health))
        .route("/runs/current", get(public::run_current))
        .route("/runs", get(public::runs_list))
        .route("/runs/{id}", get(public::run_detail))
        .route("/events", get(public::sse_events))
        .route("/reports", get(public::reports_list))
        .route("/reports/current", get(public::report_current))
        .route("/reports/{id}", get(public::report_detail))
        .route("/offers", get(public::offers_list))
        .route("/offers/{id}", get(public::offer_detail))
        .route("/sources", get(public::sources_list))
        .route("/sources/summary", get(public::sources_summary));

    let api_admin = Router::new()
        .route("/login", post(admin::login))
        .route("/session", get(admin::session))
        .route("/logout", post(admin::logout))
        .route("/mail/settings", get(admin::mail_settings_get).put(admin::mail_settings_put))
        .route("/mail/recipients", post(admin::recipient_create))
        .route("/mail/recipients/{id}", patch(admin::recipient_patch).delete(admin::recipient_delete))
        .route("/mail/test", post(admin::mail_test))
        .route("/mail/deliveries", get(admin::mail_deliveries))
        .route("/reports/{id}/resend", post(admin::report_resend))
        .route("/sources", get(admin::admin_sources_list).post(admin::admin_source_create))
        .route("/sources/import", post(admin::admin_sources_import))
        .route("/sources/validate", post(admin::admin_sources_validate))
        .route("/sources/{id}/enable", post(admin::admin_source_enable))
        .route("/sources/batch", post(admin::admin_sources_batch))
        .route("/sources/{id}/test", post(admin::admin_source_test))
        .route("/sources/{id}", patch(admin::admin_source_patch))
        .route("/runs", post(admin::admin_run_start))
        .route("/runs/{id}/cancel", post(admin::admin_run_cancel))
        .route("/tasks/{id}/log", get(admin::admin_task_log))
        .route("/config-changes", get(admin::admin_config_changes))
        .route("/config-changes/{id}/approve", post(admin::admin_config_approve))
        .route("/config-changes/{id}/rollback", post(admin::admin_config_rollback))
        .route("/audit", get(admin::admin_audit));

    let web_dir = &state.rt.cfg.web_dir;
    let index = web_dir.join("index.html");
    let spa = ServeDir::new(web_dir).not_found_service(ServeFile::new(index));

    Router::new()
        .nest("/api/public", api_public)
        .nest("/api/admin", api_admin)
        .fallback_service(spa)
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}
