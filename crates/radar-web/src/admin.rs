//! Protected admin endpoints (design doc 06 §2).
//! Every endpoint except `login` and `session` requires a valid admin session;
//! every non-GET endpoint except `login` requires `X-CSRF-Token`.

use std::sync::Arc;
use std::time::Instant;

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::IntoResponse;
use axum::Json;
use radar_core::clock;
use radar_core::config::CapabilityState;
use radar_core::ids::new_id;
use radar_db::models::SourceRow;
use radar_db::repo::learning::{self, change_status};
use radar_db::repo::mail::{self, delivery_status, NewDelivery};
use radar_db::repo::{admin as db_admin, llm, ops, reports, runs, sources};
use radar_runtime::{run, validate};
use radar_tools::net::RequestOptions;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::{self, AuthenticatedAdmin};
use crate::error::ApiError;
use crate::AppState;

async fn guard(st: &AppState, headers: &HeaderMap, check_csrf: bool) -> Result<AuthenticatedAdmin, ApiError> {
    auth::require_admin(&st.rt.db, st.rt.cfg.admin.as_ref(), headers, check_csrf).await
}

#[derive(Deserialize)]
pub struct LoginReq {
    pub password: String,
}

pub async fn login(State(st): State<Arc<AppState>>, headers: HeaderMap, Json(body): Json<LoginReq>) -> Result<impl IntoResponse, ApiError> {
    let admin_cfg = st
        .rt
        .cfg
        .admin
        .as_ref()
        .ok_or_else(|| ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "admin_auth_not_configured", "管理员认证未配置"))?;

    let ip = auth::client_ip(&headers);
    let now = clock::now();
    let now_sql = clock::fmt_sql(&now);
    let since = clock::fmt_sql(&(now - chrono::Duration::minutes(st.rt.cfg.web.login_lockout_minutes as i64)));
    let failures = db_admin::login_failures_since(&st.rt.db, &ip, &since).await?;
    if failures >= st.rt.cfg.web.login_max_failures as i64 {
        return Err(ApiError::new(StatusCode::TOO_MANY_REQUESTS, "locked", "登录失败次数过多，请稍后再试"));
    }

    if !auth::verify_password(admin_cfg.password_hash.expose(), &body.password) {
        let _ = db_admin::login_record(&st.rt.db, &ip, false, &now_sql).await;
        let _ = db_admin::audit(&st.rt.db, "anonymous", "admin_login_failed", None, None, Some(&ip)).await;
        return Err(ApiError::unauthorized("口令错误"));
    }

    let _ = db_admin::login_record(&st.rt.db, &ip, true, &now_sql).await;
    let sid = new_id("sess");
    let raw_token = format!("{}{}", new_id("tok"), uuid::Uuid::new_v4().simple());
    let ttl_secs = admin_cfg.session_ttl_minutes.max(5) * 60;
    let expires_at = clock::fmt_sql(&(now + chrono::Duration::seconds(ttl_secs as i64)));
    let ua = headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok());
    db_admin::session_create(&st.rt.db, &sid, &auth::token_hash(&raw_token), &expires_at, Some(&ip), ua).await?;
    let _ = db_admin::audit(&st.rt.db, "admin", "admin_login", Some(&sid), None, Some(&ip)).await;

    let cookie_val = auth::sign_cookie(admin_cfg, &sid, &raw_token);
    let set_cookie = auth::set_cookie_header(&cookie_val, ttl_secs, admin_cfg.cookie_secure);
    Ok((
        StatusCode::NO_CONTENT,
        [(header::SET_COOKIE, HeaderValue::from_str(&set_cookie).map_err(ApiError::internal)?)],
    ))
}

pub async fn session(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Json<Value> {
    match guard(&st, &headers, false).await {
        Ok(auth) => Json(json!({
            "authenticated": true,
            "expires_at": auth.expires_at,
            "csrf_token": auth.csrf_token,
        })),
        Err(_) => Json(json!({
            "authenticated": false,
            "expires_at": Value::Null,
            "csrf_token": Value::Null,
        })),
    }
}

pub async fn logout(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Result<impl IntoResponse, ApiError> {
    let auth = guard(&st, &headers, true).await?;
    db_admin::session_revoke(&st.rt.db, &auth.session_id).await?;
    let secure = st.rt.cfg.admin.as_ref().is_some_and(|a| a.cookie_secure);
    let clear = auth::clear_cookie_header(secure);
    Ok((
        StatusCode::NO_CONTENT,
        [(header::SET_COOKIE, HeaderValue::from_str(&clear).map_err(ApiError::internal)?)],
    ))
}

// ---------------------------------------------------------------------------
// Mail settings & deliveries
// ---------------------------------------------------------------------------

pub async fn mail_settings_get(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    guard(&st, &headers, false).await?;
    let enabled = ops::get_setting(&st.rt.db, ops::setting_keys::EMAIL_ENABLED).await?.as_deref() != Some("false");
    let initialized = ops::get_setting(&st.rt.db, ops::setting_keys::MAIL_INITIALIZED).await?.as_deref() == Some("1");
    let items = mail::recipients_list(&st.rt.db).await?;
    Ok(Json(json!({ "email_enabled": enabled, "initialized": initialized, "items": items })))
}

#[derive(Deserialize)]
pub struct MailSettingsPut {
    pub email_enabled: bool,
}

pub async fn mail_settings_put(State(st): State<Arc<AppState>>, headers: HeaderMap, Json(body): Json<MailSettingsPut>) -> Result<Json<Value>, ApiError> {
    guard(&st, &headers, true).await?;
    ops::set_setting(&st.rt.db, ops::setting_keys::EMAIL_ENABLED, if body.email_enabled { "true" } else { "false" }).await?;
    ops::set_setting(&st.rt.db, ops::setting_keys::MAIL_INITIALIZED, "1").await?;
    let ip = auth::client_ip(&headers);
    let _ = db_admin::audit(&st.rt.db, "admin", "mail_settings_update", None, Some(&format!("enabled={}", body.email_enabled)), Some(&ip)).await;
    mail_settings_get(State(st), headers).await
}

#[derive(Deserialize)]
pub struct RecipientCreate {
    pub email: String,
    pub enabled: Option<bool>,
}

pub async fn recipient_create(State(st): State<Arc<AppState>>, headers: HeaderMap, Json(body): Json<RecipientCreate>) -> Result<Json<Value>, ApiError> {
    guard(&st, &headers, true).await?;
    let email = body.email.trim();
    if !email.contains('@') || !email.contains('.') || email.len() > 254 {
        return Err(ApiError::bad_request("无效的邮箱地址"));
    }
    let row = mail::recipient_insert(&st.rt.db, &new_id("rcp"), email, body.enabled.unwrap_or(true))
        .await
        .map_err(|e| ApiError::conflict("conflict", e.to_string()))?;
    ops::set_setting(&st.rt.db, ops::setting_keys::MAIL_INITIALIZED, "1").await?;
    let ip = auth::client_ip(&headers);
    let _ = db_admin::audit(&st.rt.db, "admin", "recipient_add", Some(&row.id), None, Some(&ip)).await;
    Ok(Json(serde_json::to_value(row).map_err(ApiError::internal)?))
}

#[derive(Deserialize)]
pub struct RecipientPatch {
    pub email: Option<String>,
    pub enabled: Option<bool>,
}

pub async fn recipient_patch(State(st): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>, Json(body): Json<RecipientPatch>) -> Result<Json<Value>, ApiError> {
    guard(&st, &headers, true).await?;
    if let Some(ref e) = body.email {
        let e = e.trim();
        if !e.contains('@') || !e.contains('.') || e.len() > 254 {
            return Err(ApiError::bad_request("无效的邮箱地址"));
        }
    }
    let row = mail::recipient_update(&st.rt.db, &id, body.email.as_deref().map(str::trim), body.enabled)
        .await
        .map_err(|_| ApiError::not_found("recipient not found"))?;
    Ok(Json(serde_json::to_value(row).map_err(ApiError::internal)?))
}

pub async fn recipient_delete(State(st): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>) -> Result<StatusCode, ApiError> {
    guard(&st, &headers, true).await?;
    if !mail::recipient_delete(&st.rt.db, &id).await? {
        return Err(ApiError::not_found("recipient not found"));
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct MailTestReq {
    pub to: Option<String>,
}

pub async fn mail_test(State(st): State<Arc<AppState>>, headers: HeaderMap, Json(body): Json<MailTestReq>) -> Result<Json<Value>, ApiError> {
    guard(&st, &headers, true).await?;
    if !st.mail.is_configured() {
        return Ok(Json(json!({ "status": "not_configured", "message": "SMTP 未配置", "delivery_id": Value::Null })));
    }
    let targets: Vec<String> = match body.to.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(addr) => vec![addr.to_string()],
        None => mail::recipients_list_enabled(&st.rt.db).await?.into_iter().map(|r| r.email).collect(),
    };
    if targets.is_empty() {
        return Err(ApiError::bad_request("没有可用的收件人"));
    }
    let mut sent = 0;
    let mut last_err = None;
    for to in &targets {
        match st.mail.send_test(to).await {
            Ok(()) => sent += 1,
            Err(e) => last_err = Some(e.to_string()),
        }
    }
    if sent == targets.len() {
        Ok(Json(json!({ "status": "sent", "message": format!("已发送测试邮件至 {sent} 个收件地址"), "delivery_id": Value::Null })))
    } else {
        Ok(Json(json!({ "status": "failed", "message": last_err.unwrap_or_else(|| "发送失败".into()), "delivery_id": Value::Null })))
    }
}

#[derive(Deserialize)]
pub struct DeliveriesQuery {
    pub report_id: Option<String>,
    pub page: Option<i64>,
    pub page_size: Option<i64>,
}

pub async fn mail_deliveries(State(st): State<Arc<AppState>>, headers: HeaderMap, Query(q): Query<DeliveriesQuery>) -> Result<Json<Value>, ApiError> {
    guard(&st, &headers, false).await?;
    let page = q.page.unwrap_or(1).max(1);
    let page_size = q.page_size.unwrap_or(50).clamp(1, 200);
    let (items, total) = match q.report_id.as_deref().filter(|s| !s.is_empty()) {
        Some(rid) => mail::deliveries_for_report(&st.rt.db, rid, page, page_size).await?,
        None => mail::deliveries_list(&st.rt.db, page, page_size).await?,
    };
    Ok(Json(json!({ "items": items, "total": total, "page": page, "page_size": page_size })))
}

#[derive(Deserialize)]
pub struct ResendReq {
    pub recipient_ids: Option<Vec<String>>,
}

pub async fn report_resend(State(st): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>, Json(body): Json<ResendReq>) -> Result<Json<Value>, ApiError> {
    guard(&st, &headers, true).await?;
    let rep = reports::report_get(&st.rt.db, &id).await?.ok_or_else(|| ApiError::not_found("report not found"))?;
    let recipients = mail::recipients_list_enabled(&st.rt.db).await?;
    let filter_ids = body.recipient_ids.unwrap_or_default();
    let now_sql = st.rt.now_sql();
    let mut created = 0;
    let mut tx = st.rt.db.write().await?;
    for r in recipients {
        if !filter_ids.is_empty() && !filter_ids.contains(&r.id) {
            continue;
        }
        if mail::delivery_insert(
            &mut tx,
            &NewDelivery {
                kind: "report_resend",
                report_id: Some(&rep.id),
                recipient_id: Some(&r.id),
                recipient_email: &r.email,
                status: delivery_status::PENDING,
                skip_reason: None,
                next_attempt_at: Some(&now_sql),
            },
        )
        .await?
        {
            created += 1;
        }
    }
    tx.commit().await?;
    Ok(Json(json!({ "created": created })))
}

// ---------------------------------------------------------------------------
// Sources
// ---------------------------------------------------------------------------

fn admin_source_json(s: &SourceRow) -> Value {
    let is_account = matches!(s.category.as_str(), "wechat" | "xiaohongshu") || s.account_handle.is_some();
    let host = if is_account {
        None
    } else {
        s.target_url.as_deref().and_then(|u| url::Url::parse(u).ok()).and_then(|u| u.host_str().map(str::to_string))
    };
    json!({
        "id": s.id,
        "name": s.name,
        "category": s.category,
        "region": s.region,
        "priority": s.priority,
        "lifecycle": s.lifecycle,
        "health": s.health,
        "enabled": s.enabled,
        "verification_status": s.verification_status,
        "verification_note": s.verification_note,
        "check_interval_hours": s.check_interval_hours,
        "last_success_at": s.last_success_at,
        "last_failure_at": s.last_failure_at,
        "last_error_category": s.last_error_category,
        "product": s.product,
        "host": host,
        "is_account_target": is_account,
        "target_url": s.target_url,
        "account_handle": s.account_handle,
        "adapter": s.adapter,
        "monitor_scope": s.monitor_scope,
        "official_domains": s.official_domains.0,
        "strategies": s.strategies.0,
        "config_version": s.config_version,
        "user_modified": s.user_modified,
        "consecutive_failures": s.consecutive_failures,
        "next_due_at": s.next_due_at,
        "created_at": s.created_at,
        "updated_at": s.updated_at,
    })
}

pub async fn admin_sources_list(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    guard(&st, &headers, false).await?;
    let all = sources::list_all(&st.rt.db).await?;
    let items: Vec<Value> = all.iter().map(admin_source_json).collect();
    Ok(Json(json!(items)))
}

#[derive(Deserialize)]
pub struct ImportReq {
    pub format: String,
    pub content: Option<String>,
}

pub async fn admin_sources_import(State(st): State<Arc<AppState>>, headers: HeaderMap, Json(body): Json<ImportReq>) -> Result<Json<Value>, ApiError> {
    guard(&st, &headers, true).await?;
    let stats = match body.format.as_str() {
        "seed" => sources::import_seed(&st.rt.db).await?,
        "json" => {
            let raw = body.content.as_deref().ok_or_else(|| ApiError::bad_request("missing content"))?;
            let entries: Vec<sources::SeedEntry> = serde_json::from_str(raw).map_err(|e| ApiError::bad_request(e.to_string()))?;
            sources::import_entries(&st.rt.db, entries, "admin").await?
        }
        _ => return Err(ApiError::bad_request("format must be 'seed' or 'json'")),
    };
    Ok(Json(json!({ "inserted": stats.inserted, "updated": stats.updated, "skipped": stats.skipped })))
}

#[derive(Deserialize)]
pub struct ValidateReq {
    pub ids: Option<Vec<String>>,
    pub mode: Option<String>,
}

pub async fn admin_sources_validate(State(st): State<Arc<AppState>>, headers: HeaderMap, Json(body): Json<ValidateReq>) -> Result<Json<Value>, ApiError> {
    guard(&st, &headers, true).await?;
    let ids = body.ids.unwrap_or_default();
    let rt_bg = Arc::clone(&st.rt);
    tokio::spawn(async move {
        let _ = validate::validate_sources(&rt_bg, &ids, false).await;
    });
    Ok(Json(json!({ "run_id": new_id("val") })))
}

#[derive(Deserialize)]
pub struct EnableReq {
    pub enabled: bool,
}

pub async fn admin_source_enable(State(st): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>, Json(body): Json<EnableReq>) -> Result<Json<Value>, ApiError> {
    guard(&st, &headers, true).await?;
    let row = sources::set_enabled(&st.rt.db, &id, body.enabled)
        .await?
        .ok_or_else(|| ApiError::not_found("source not found"))?;
    Ok(Json(admin_source_json(&row)))
}

#[derive(Deserialize)]
pub struct BatchReq {
    pub ids: Value,
    pub action: String,
}

pub async fn admin_sources_batch(State(st): State<Arc<AppState>>, headers: HeaderMap, Json(body): Json<BatchReq>) -> Result<Json<Value>, ApiError> {
    guard(&st, &headers, true).await?;
    let enable = match body.action.as_str() {
        "enable" => true,
        "disable" => false,
        _ => return Err(ApiError::bad_request("action must be enable or disable")),
    };
    let target_ids: Vec<String> = match body.ids.as_str() {
        Some("all_ready") => sources::list_all(&st.rt.db)
            .await?
            .into_iter()
            .filter(|s| s.lifecycle == "ready")
            .map(|s| s.id)
            .collect(),
        Some("all") => sources::list_all(&st.rt.db)
            .await?
            .into_iter()
            .filter(|s| s.lifecycle != "retired")
            .map(|s| s.id)
            .collect(),
        _ => serde_json::from_value(body.ids).map_err(|e| ApiError::bad_request(e.to_string()))?,
    };
    let mut updated = 0;
    for id in target_ids {
        if sources::set_enabled(&st.rt.db, &id, enable).await?.is_some() {
            updated += 1;
        }
    }
    let ip = auth::client_ip(&headers);
    let _ = db_admin::audit(
        &st.rt.db,
        "admin",
        if enable { "source_batch_enable" } else { "source_batch_disable" },
        None,
        Some(&format!("updated={updated}")),
        Some(&ip),
    )
    .await;
    Ok(Json(json!({ "updated": updated })))
}

pub async fn admin_source_test(State(st): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>) -> Result<Json<Value>, ApiError> {
    guard(&st, &headers, true).await?;
    let src = sources::get(&st.rt.db, &id).await?.ok_or_else(|| ApiError::not_found("source not found"))?;
    let Some(url) = src.target_url.as_deref() else {
        return Ok(Json(json!({ "ok": false, "http_status": Value::Null, "kind": Value::Null, "note": "无 target_url", "ms": 0 })));
    };
    let started = Instant::now();
    match st.rt.services.http.get(url, &RequestOptions::default(), &tokio_util::sync::CancellationToken::new()).await {
        Ok(resp) => Ok(Json(json!({
            "ok": resp.status < 400,
            "http_status": resp.status,
            "kind": resp.content_type,
            "note": format!("body {} bytes", resp.body.len()),
            "ms": started.elapsed().as_millis(),
        }))),
        Err(e) => Ok(Json(json!({
            "ok": false,
            "http_status": Value::Null,
            "kind": e.category,
            "note": e.message,
            "ms": started.elapsed().as_millis(),
        }))),
    }
}

pub async fn admin_source_patch(State(st): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>, Json(body): Json<Value>) -> Result<Json<Value>, ApiError> {
    guard(&st, &headers, true).await?;
    let updated = sources::update_config(&st.rt.db, &id, &body, "admin", Some("admin patch"), None)
        .await
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    Ok(Json(admin_source_json(&updated)))
}

#[derive(Deserialize)]
pub struct CreateSourceReq {
    pub name: String,
    pub category: String,
    pub adapter: String,
    pub target_url: Option<String>,
    pub product: Option<String>,
    pub priority: Option<String>,
    pub monitor_scope: Option<String>,
}

pub async fn admin_source_create(State(st): State<Arc<AppState>>, headers: HeaderMap, Json(body): Json<CreateSourceReq>) -> Result<Json<Value>, ApiError> {
    guard(&st, &headers, true).await?;
    let row = sources::insert(
        &st.rt.db,
        sources::NewSource {
            id: new_id("src"),
            name: body.name,
            category: body.category,
            adapter: body.adapter,
            target_url: body.target_url,
            account_handle: None,
            product: body.product,
            region: None,
            priority: body.priority.unwrap_or_else(|| "P1".into()),
            monitor_scope: body.monitor_scope,
            official_domains: Vec::new(),
            origin: "admin".into(),
            user_modified: true,
            verification_note: None,
        },
    )
    .await?;
    Ok(Json(admin_source_json(&row)))
}

// ---------------------------------------------------------------------------
// Runs, Tasks, Config Changes, Audit
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct StartRunReq {
    pub send_mail: Option<bool>,
}

pub async fn admin_run_start(State(st): State<Arc<AppState>>, headers: HeaderMap, Json(body): Json<StartRunReq>) -> Result<Json<Value>, ApiError> {
    guard(&st, &headers, true).await?;
    if st.rt.cfg.capabilities.get("llm").is_none_or(|c| c.state != CapabilityState::Ok) {
        return Err(ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "llm_not_configured", "LLM 未配置"));
    }
    if runs::run_active(&st.rt.db).await?.is_some() {
        return Err(ApiError::conflict("run_active", "已有正在执行的运行"));
    }
    let run_id = run::start_run(&st.rt, runs::run_type::MANUAL, body.send_mail.unwrap_or(false)).await?;
    let ip = auth::client_ip(&headers);
    let _ = db_admin::audit(&st.rt.db, "admin", "run_start", Some(&run_id), None, Some(&ip)).await;
    Ok(Json(json!({ "run_id": run_id })))
}

pub async fn admin_run_cancel(State(st): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>) -> Result<Json<Value>, ApiError> {
    guard(&st, &headers, true).await?;
    let ok = run::cancel_run(&st.rt, &id).await?;
    let ip = auth::client_ip(&headers);
    let _ = db_admin::audit(&st.rt.db, "admin", "run_cancel", Some(&id), None, Some(&ip)).await;
    Ok(Json(json!({ "ok": ok })))
}

pub async fn admin_task_log(State(st): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>) -> Result<Json<Value>, ApiError> {
    guard(&st, &headers, false).await?;
    let tool_calls = runs::tool_calls_task(&st.rt.db, &id, None).await?;
    let llm_calls = llm::list_task(&st.rt.db, &id).await?;
    let interventions = runs::interventions_task(&st.rt.db, &id).await?;
    let recovery_attempts = runs::recoveries_task(&st.rt.db, &id).await?;
    Ok(Json(json!({
        "tool_calls": tool_calls,
        "llm_calls": llm_calls,
        "interventions": interventions,
        "recovery_attempts": recovery_attempts,
    })))
}

pub async fn admin_config_changes(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    guard(&st, &headers, false).await?;
    let items = learning::change_list(&st.rt.db, None, 200).await?;
    Ok(Json(json!(items)))
}

pub async fn admin_config_approve(State(st): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>) -> Result<Json<Value>, ApiError> {
    guard(&st, &headers, true).await?;
    let chg = learning::change_get(&st.rt.db, &id).await?.ok_or_else(|| ApiError::not_found("config change not found"))?;
    if chg.target_type == "source" {
        let val: Value = serde_json::from_str(&chg.new_value).unwrap_or_else(|_| Value::String(chg.new_value.clone()));
        let mut patch = serde_json::Map::new();
        patch.insert(chg.field.clone(), val);
        let updated = sources::update_config(&st.rt.db, &chg.target_id, &Value::Object(patch), "admin", Some(&chg.reason), Some(&id))
            .await
            .map_err(|e| ApiError::bad_request(e.to_string()))?;
        learning::change_set_status(&st.rt.db, &id, change_status::APPLIED, Some("approved by admin"), Some(updated.config_version), Some("admin")).await?;
    }
    let fresh = learning::change_get(&st.rt.db, &id).await?.unwrap();
    Ok(Json(serde_json::to_value(fresh).map_err(ApiError::internal)?))
}

pub async fn admin_config_rollback(State(st): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>) -> Result<Json<Value>, ApiError> {
    guard(&st, &headers, true).await?;
    let chg = learning::change_get(&st.rt.db, &id).await?.ok_or_else(|| ApiError::not_found("config change not found"))?;
    if chg.target_type == "source" {
        if let Some(v) = chg.version {
            if v > 1 {
                let _ = sources::rollback_to_version(&st.rt.db, &chg.target_id, v - 1, "admin").await;
            }
        }
        learning::change_set_status(&st.rt.db, &id, change_status::ROLLED_BACK, None, None, Some("admin")).await?;
    }
    let fresh = learning::change_get(&st.rt.db, &id).await?.unwrap();
    Ok(Json(serde_json::to_value(fresh).map_err(ApiError::internal)?))
}

#[derive(Deserialize)]
pub struct AuditQuery {
    pub page: Option<i64>,
    pub page_size: Option<i64>,
}

pub async fn admin_audit(State(st): State<Arc<AppState>>, headers: HeaderMap, Query(q): Query<AuditQuery>) -> Result<Json<Value>, ApiError> {
    guard(&st, &headers, false).await?;
    let page = q.page.unwrap_or(1).max(1);
    let page_size = q.page_size.unwrap_or(50).clamp(1, 200);
    let (items, total) = db_admin::audit_list(&st.rt.db, page, page_size).await?;
    Ok(Json(json!({ "items": items, "total": total, "page": page, "page_size": page_size })))
}
