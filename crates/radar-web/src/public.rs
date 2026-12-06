//! Public read-only API and SSE stream (design doc 06 §1).
//! Never exposes recipient addresses, secrets, or admin sessions.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{Path, Query, State};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::Json;
use futures::stream::Stream;
use radar_core::clock;
use radar_db::models::{OfferRow, ReportRow};
use radar_db::repo::{offers, reports, runs, sources};
use radar_runtime::progress;
use radar_runtime::report::offer_to_view;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;
use url::Url;

use crate::error::ApiError;
use crate::AppState;

#[derive(Deserialize)]
pub struct PageQuery {
    pub page: Option<i64>,
    pub page_size: Option<i64>,
}

#[derive(Deserialize)]
pub struct OfferQuery {
    pub filter: Option<String>,
    pub category: Option<String>,
    pub grade: Option<String>,
    pub status: Option<String>,
    pub q: Option<String>,
    pub page: Option<i64>,
    pub page_size: Option<i64>,
}

#[derive(Deserialize)]
pub struct SourceQuery {
    pub category: Option<String>,
    pub lifecycle: Option<String>,
    pub q: Option<String>,
    pub page: Option<i64>,
    pub page_size: Option<i64>,
}

pub async fn status(State(st): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    let caps = &st.rt.cfg.capabilities;
    let active = runs::run_active(&st.rt.db).await?;
    let latest_rep = reports::report_latest(&st.rt.db).await?;
    let uptime = st.started_instant.elapsed().as_secs();

    Ok(Json(json!({
        "app": {
            "name": "AI 鸡蛋雷达",
            "version": env!("CARGO_PKG_VERSION"),
            "env": st.rt.cfg.app_env,
            "timezone": st.rt.cfg.timezone.to_string(),
            "started_at": clock::fmt_sql(&st.started_at),
            "uptime_seconds": uptime,
        },
        "capabilities": caps,
        "scheduler": {
            "enabled": st.rt.cfg.scheduler.enabled,
            "collection_cron": st.rt.cfg.scheduler.collection_cron,
            "report_cron": st.rt.cfg.scheduler.report_cron,
            "next_collection_at": st.rt.cfg.collection_schedule.upcoming(st.rt.cfg.timezone).next().map(|d| clock::fmt_sql(&d.with_timezone(&chrono::Utc))),
            "next_report_at": st.rt.cfg.report_schedule.upcoming(st.rt.cfg.timezone).next().map(|d| clock::fmt_sql(&d.with_timezone(&chrono::Utc))),
        },
        "active_run_id": active.map(|r| r.id),
        "latest_report_id": latest_rep.map(|r| r.id),
    })))
}

pub async fn health(State(st): State<Arc<AppState>>) -> Json<Value> {
    let db_ok = sqlx::query("SELECT 1").execute(st.rt.db.pool()).await.is_ok();
    Json(json!({
        "ok": db_ok,
        "version": env!("CARGO_PKG_VERSION"),
        "db_ok": db_ok,
        "uptime_seconds": st.started_instant.elapsed().as_secs(),
    }))
}

pub async fn run_current(State(st): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    let run = match runs::run_active(&st.rt.db).await? {
        Some(r) => Some(r),
        None => runs::run_list(&st.rt.db, 1, 1).await?.0.into_iter().next(),
    };
    let Some(r) = run else {
        return Ok(Json(Value::Null));
    };
    let p = progress::build_run_progress(&st.rt.db, &r).await?;
    Ok(Json(serde_json::to_value(p).map_err(ApiError::internal)?))
}

pub async fn runs_list(State(st): State<Arc<AppState>>, Query(q): Query<PageQuery>) -> Result<Json<Value>, ApiError> {
    let page = q.page.unwrap_or(1).max(1);
    let page_size = q.page_size.unwrap_or(50).clamp(1, 200);
    let (rows, total) = runs::run_list(&st.rt.db, page, page_size).await?;
    let mut items = Vec::with_capacity(rows.len());
    for r in rows {
        let p = progress::build_run_progress(&st.rt.db, &r).await?;
        items.push(progress::build_run_summary(
            &r,
            p.base.terminal,
            p.base.with_offers,
            p.base.via_alternative,
            p.base.failed,
            p.base.terminated,
            p.base.deferred,
        ));
    }
    Ok(Json(json!({ "items": items, "total": total, "page": page, "page_size": page_size })))
}

pub async fn run_detail(State(st): State<Arc<AppState>>, Path(id): Path<String>) -> Result<Json<Value>, ApiError> {
    let r = runs::run_get(&st.rt.db, &id).await?.ok_or_else(|| ApiError::not_found("run not found"))?;
    let detail = progress::build_run_detail(&st.rt.db, &r).await?;
    Ok(Json(serde_json::to_value(detail).map_err(ApiError::internal)?))
}

pub async fn sse_events(State(st): State<Arc<AppState>>) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let _permit = st
        .sse_sem
        .clone()
        .try_acquire_owned()
        .map_err(|_| ApiError::new(axum::http::StatusCode::TOO_MANY_REQUESTS, "rate_limited", "SSE 连接数达到上限"))?;
    let rx = st.rt.bus.subscribe();
    let st_clone = Arc::clone(&st);

    let stream = BroadcastStream::new(rx).then(move |msg| {
        let st_inner = Arc::clone(&st_clone);
        async move {
            let Ok(notice) = msg else { return None };
            let ev_name = match notice.kind {
                "report" => "report",
                "status" => "status",
                _ => "progress",
            };
            if ev_name == "report" {
                if let Ok(Some(rep)) = reports::report_latest(&st_inner.rt.db).await {
                    let summary = report_summary_json(&rep);
                    return Some(Ok(Event::default().event("report").data(summary.to_string())));
                }
            } else if let Ok(Some(r)) = runs::run_active(&st_inner.rt.db).await {
                if let Ok(p) = progress::build_run_progress(&st_inner.rt.db, &r).await {
                    if let Ok(s) = serde_json::to_string(&p) {
                        return Some(Ok(Event::default().event("progress").data(s)));
                    }
                }
            }
            None
        }
    })
    .filter_map(|x| x);

    let held = stream.map(move |item| {
        let _keep = &_permit;
        let _ = Instant::now();
        item
    });

    Ok(Sse::new(held).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)).text("ping")))
}

fn report_summary_json(rep: &ReportRow) -> Value {
    let snap: Value = serde_json::from_str(&rep.snapshot).unwrap_or_else(|_| json!({}));
    json!({
        "id": rep.id,
        "run_id": rep.run_id,
        "report_date": rep.report_date,
        "version": rep.version,
        "generated_at": rep.generated_at,
        "data_cutoff": rep.data_cutoff,
        "published_at": rep.published_at,
        "is_partial": rep.is_partial,
        "counts": snap.get("counts").cloned().unwrap_or_else(|| json!({ "key": 0, "new_changed": 0, "expiring": 0, "unverified": 0 })),
        "stats": snap.get("stats").cloned().unwrap_or_else(|| json!({})),
    })
}

fn report_detail_json(rep: &ReportRow) -> Value {
    let snap: Value = serde_json::from_str(&rep.snapshot).unwrap_or_else(|_| json!({}));
    let mut base = report_summary_json(rep);
    base["supersedes_id"] = json!(rep.supersedes_id);
    base["web_url"] = json!(format!("/reports/{}", rep.id));
    base["digest"] = snap.get("digest").cloned().unwrap_or(Value::Null);
    base["gaps"] = snap.get("gaps").cloned().unwrap_or_else(|| json!([]));
    base["sections"] = snap.get("sections").cloned().unwrap_or_else(|| json!({ "key": [], "new_changed": [], "expiring": [], "unverified": [] }));
    base["anomaly_list"] = snap.get("anomaly_list").cloned().unwrap_or_else(|| json!([]));
    base
}

pub async fn reports_list(State(st): State<Arc<AppState>>, Query(q): Query<PageQuery>) -> Result<Json<Value>, ApiError> {
    let page = q.page.unwrap_or(1).max(1);
    let page_size = q.page_size.unwrap_or(50).clamp(1, 200);
    let (rows, total) = reports::report_list(&st.rt.db, page, page_size).await?;
    let items: Vec<Value> = rows.iter().map(report_summary_json).collect();
    Ok(Json(json!({ "items": items, "total": total, "page": page, "page_size": page_size })))
}

pub async fn report_current(State(st): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    let Some(rep) = reports::report_latest(&st.rt.db).await? else {
        return Ok(Json(Value::Null));
    };
    Ok(Json(report_detail_json(&rep)))
}

pub async fn report_detail(State(st): State<Arc<AppState>>, Path(id): Path<String>) -> Result<Json<Value>, ApiError> {
    let rep = reports::report_by_id_or_date(&st.rt.db, &id)
        .await?
        .ok_or_else(|| ApiError::not_found("report not found"))?;
    Ok(Json(report_detail_json(&rep)))
}

pub async fn offers_list(State(st): State<Arc<AppState>>, Query(q): Query<OfferQuery>) -> Result<Json<Value>, ApiError> {
    let page = q.page.unwrap_or(1).max(1);
    let page_size = q.page_size.unwrap_or(50).clamp(1, 200);
    let filter = offers::OfferFilter {
        activity: q.status.as_deref(),
        category: q.category.as_deref(),
        grade: q.grade.as_deref(),
        q: q.q.as_deref(),
        new_changed_in_run: None,
        unverified_only: q.filter.as_deref() == Some("unverified"),
    };
    let (rows, total) = offers::offers_list(&st.rt.db, &filter, page, page_size).await?;
    let items: Vec<Value> = rows.iter().map(offer_to_view).collect();
    Ok(Json(json!({ "items": items, "total": total, "page": page, "page_size": page_size })))
}

pub async fn offer_detail(State(st): State<Arc<AppState>>, Path(id): Path<String>) -> Result<Json<Value>, ApiError> {
    let offer: OfferRow = offers::offer_get(&st.rt.db, &id)
        .await?
        .ok_or_else(|| ApiError::not_found("offer not found"))?;
    let mut view = offer_to_view(&offer);
    let evs = offers::offer_evidence_full(&st.rt.db, &offer.id).await?;
    let conflicts = offers::conflicts_list(&st.rt.db, &offer.id).await?;
    let versions = offers::offer_versions(&st.rt.db, &offer.id).await?;
    let report_dates = reports::offer_report_dates(&st.rt.db, &offer.id).await.unwrap_or_default();

    let evidence_views: Vec<Value> = evs
        .into_iter()
        .map(|(link, ev)| {
            json!({
                "id": ev.id,
                "url": ev.url,
                "final_url": ev.final_url,
                "source_id": ev.source_id,
                "source_name": Value::Null,
                "fetch_method": ev.fetch_method,
                "fetched_at": ev.fetched_at,
                "title": ev.title,
                "author": ev.author,
                "published_at": ev.published_at,
                "excerpt": ev.excerpt.unwrap_or_default(),
                "kind": ev.kind,
                "is_fulltext": ev.is_fulltext,
                "is_search_snippet": ev.search_snippet,
                "restricted": ev.restricted,
                "is_official": link.is_official,
                "official_basis": link.official_basis,
                "independence_group": link.independence_group.unwrap_or_default(),
                "is_independent": link.is_independent,
                "consistency": link.consistency,
                "participates_in_verification": link.participates,
                "supports": link.supports.0,
                "conflicts": link.conflicts.0,
                "cites": link.cites.0,
                "verified_at": link.verified_at,
            })
        })
        .collect();

    let version_views: Vec<Value> = versions
        .into_iter()
        .map(|v| {
            json!({
                "version": v.version,
                "changed_at": v.changed_at,
                "reason": v.reason,
                "changes": v.changes.0,
            })
        })
        .collect();

    let conflict_views: Vec<Value> = conflicts
        .into_iter()
        .map(|c| {
            json!({
                "field": c.field,
                "official_value": c.official_value,
                "other_values": c.other_values.0,
                "resolution": c.resolution,
                "note": c.note,
            })
        })
        .collect();

    view["evidence"] = json!(evidence_views);
    view["conflicts"] = json!(conflict_views);
    view["versions"] = json!(version_views);
    view["report_dates"] = json!(report_dates);
    view["current_note"] = if offer.activity_status == "ended" {
        json!("该活动当前已结束")
    } else {
        Value::Null
    };
    Ok(Json(view))
}

pub async fn sources_list(State(st): State<Arc<AppState>>, Query(q): Query<SourceQuery>) -> Result<Json<Value>, ApiError> {
    let page = q.page.unwrap_or(1).max(1);
    let page_size = q.page_size.unwrap_or(50).clamp(1, 200);
    let needle = q.q.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_lowercase);
    let all: Vec<_> = sources::list_all(&st.rt.db)
        .await?
        .into_iter()
        .filter(|s| q.category.as_deref().is_none_or(|c| s.category == c))
        .filter(|s| q.lifecycle.as_deref().is_none_or(|l| s.lifecycle == l))
        .filter(|s| {
            needle.as_ref().is_none_or(|n| {
                s.name.to_lowercase().contains(n) || s.product.as_deref().is_some_and(|p| p.to_lowercase().contains(n))
            })
        })
        .collect();
    let total = all.len() as i64;
    let start = ((page - 1) * page_size) as usize;
    let items: Vec<Value> = all
        .into_iter()
        .skip(start)
        .take(page_size as usize)
        .map(|s| {
            let is_account = matches!(s.category.as_str(), "wechat" | "xiaohongshu") || s.account_handle.is_some();
            let host = if is_account {
                None
            } else {
                s.target_url.as_deref().and_then(|u| Url::parse(u).ok()).and_then(|u| u.host_str().map(str::to_string))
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
            })
        })
        .collect();
    Ok(Json(json!({ "items": items, "total": total, "page": page, "page_size": page_size })))
}

pub async fn sources_summary(State(st): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    let all = sources::list_all(&st.rt.db).await?;
    let mut by_category: HashMap<String, [i64; 5]> = HashMap::new();
    let (mut candidates, mut enabled, mut ready, mut due_today, mut verified_usable) = (0i64, 0i64, 0i64, 0i64, 0i64);
    let now_sql = st.rt.now_sql();

    for s in all {
        let e = by_category.entry(s.category.clone()).or_insert([0; 5]);
        e[0] += 1; // total
        if s.enabled {
            e[1] += 1;
            enabled += 1;
            if s.next_due_at.as_deref().is_none_or(|d| d <= now_sql.as_str()) {
                due_today += 1;
            }
        }
        if s.lifecycle == "ready" {
            e[2] += 1;
            ready += 1;
        } else if s.lifecycle == "candidate" {
            e[3] += 1;
            candidates += 1;
        } else if s.lifecycle == "unavailable" {
            e[4] += 1;
        }
        if s.verification_status == "verified" {
            verified_usable += 1;
        }
    }

    let cats: HashMap<String, Value> = by_category
        .into_iter()
        .map(|(k, v)| (k, json!({ "total": v[0], "enabled": v[1], "ready": v[2], "candidates": v[3], "unavailable": v[4] })))
        .collect();

    Ok(Json(json!({
        "by_category": cats,
        "totals": {
            "candidates": candidates,
            "enabled": enabled,
            "ready": ready,
            "due_today": due_today,
            "verified_usable": verified_usable,
        }
    })))
}
