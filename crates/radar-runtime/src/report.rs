//! Immutable briefing generation (design doc 02 & 06 §1.4).
//!
//! Generates a deterministic snapshot, HTML, and plain text from the stored
//! offers, evidence, and run statistics. If the model digest fails, the
//! deterministic template still publishes.

use std::collections::HashMap;

use anyhow::Result;
use radar_core::clock;
use radar_core::ids::new_id;
use radar_db::models::{OfferRow, RunRow};
use radar_db::repo::{llm, offers, reports, runs, sources};
use serde::Serialize;
use serde_json::{json, Value};

use crate::context::Runtime;
use crate::progress::{self, AnomalyView, KindCount};

#[derive(Debug, Clone, Serialize)]
pub struct SourceStats {
    pub candidates: i64,
    pub enabled: i64,
    pub due: i64,
    pub attempted: i64,
    pub original_success: i64,
    pub via_alternative: i64,
    pub partial: i64,
    pub failed: i64,
    pub terminated: i64,
    pub deferred: i64,
    pub not_due: i64,
    pub disabled: i64,
    pub pending_verification: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReportStats {
    pub sources: SourceStats,
    pub coverage_rate: Option<f64>,
    pub alternative_rate: Option<f64>,
    pub agents: Value,
    pub offers: Value,
    pub verification: Value,
    pub llm: Value,
    pub tools: Value,
}

pub async fn generate_and_publish(rt: &Runtime, run: &RunRow, is_partial: bool) -> Result<String> {
    let now = clock::now();
    let now_sql = clock::fmt_sql(&now);
    let version = reports::report_next_version(&rt.db, &run.report_date).await?;
    let prev = if version > 1 {
        reports::report_by_date(&rt.db, &run.report_date).await?
    } else {
        None
    };

    let (all_offers, _) = offers::offers_list(&rt.db, &offers::OfferFilter::default(), 1, 200).await?;
    let active_offers: Vec<OfferRow> = all_offers
        .into_iter()
        .filter(|o| o.status != "retired" && o.activity_status != "ended")
        .collect();

    let mut key_section = Vec::new();
    let mut new_changed_section = Vec::new();
    let mut expiring_section = Vec::new();
    let mut unverified_section = Vec::new();

    for o in &active_offers {
        if o.is_new || o.is_changed {
            new_changed_section.push(o.clone());
        }
        if o.activity_status == "expiring" {
            expiring_section.push(o.clone());
        }
        if matches!(o.grade.as_str(), "S" | "A" | "B") {
            key_section.push(o.clone());
        } else {
            unverified_section.push(o.clone());
        }
    }

    let p = progress::build_run_progress(&rt.db, run).await?;
    let detail = progress::build_run_detail(&rt.db, run).await?;
    let llm_agg = llm::usage_run(&rt.db, &run.id).await.unwrap_or_default();
    let by_model_rows = llm::usage_by_model(&rt.db, &run.id).await.unwrap_or_default();
    let mut by_model = HashMap::new();
    for m in by_model_rows {
        by_model.insert(
            m.model,
            json!({ "calls": m.calls, "prompt_tokens": m.prompt_tokens, "completion_tokens": m.completion_tokens }),
        );
    }

    let all_sources = sources::list_all(&rt.db).await.unwrap_or_default();
    let mut src_counts: HashMap<String, i64> = HashMap::new();
    for s in all_sources {
        *src_counts.entry(s.lifecycle).or_insert(0) += 1;
    }
    let enabled_total = *src_counts.get("enabled").unwrap_or(&0) + *src_counts.get("degraded").unwrap_or(&0) + *src_counts.get("cooling").unwrap_or(&0);
    let source_stats = SourceStats {
        candidates: *src_counts.get("candidate").unwrap_or(&0),
        enabled: enabled_total,
        due: p.base.total,
        attempted: p.base.attempted,
        original_success: p.base.with_offers + p.base.without_offers,
        via_alternative: p.base.via_alternative,
        partial: p.base.partial,
        failed: p.base.failed,
        terminated: p.base.terminated,
        deferred: p.base.deferred,
        not_due: p.base.not_due,
        disabled: p.base.disabled,
        pending_verification: p.base.pending_verification,
    };

    let stats = ReportStats {
        sources: source_stats,
        coverage_rate: p.base.coverage_rate,
        alternative_rate: p.base.alternative_rate,
        agents: json!({
            "base_logical": p.base.total,
            "derived_tasks": p.derived.total,
            "by_kind": p.derived.by_kind,
            "executed_instances": p.base.attempted + p.derived.terminal,
            "worker_peak": rt.worker_peak(&run.id),
        }),
        offers: json!({
            "new": active_offers.iter().filter(|o| o.is_new).count(),
            "updated": active_offers.iter().filter(|o| o.is_changed).count(),
            "confirmed": active_offers.iter().filter(|o| matches!(o.grade.as_str(), "S" | "A" | "B")).count(),
            "unverified": unverified_section.len(),
            "conflicts": active_offers.iter().filter(|o| o.grade == "D").count(),
            "deduped": 0,
            "from_exploration": 0,
            "new_candidate_sources": 0,
        }),
        verification: json!({
            "performed": p.derived.by_kind.get("verify").map(|k: &KindCount| k.terminal).unwrap_or(0),
            "official_confirmed": active_offers.iter().filter(|o| matches!(o.grade.as_str(), "S" | "A")).count(),
            "independent_cross": active_offers.iter().filter(|o| matches!(o.grade.as_str(), "S" | "B")).count(),
            "no_official_found": unverified_section.len(),
        }),
        llm: json!({
            "calls": llm_agg.calls,
            "by_model": by_model,
            "prompt_tokens": llm_agg.prompt_tokens,
            "completion_tokens": llm_agg.completion_tokens,
            "cached_tokens": llm_agg.cached_tokens,
            "reasoning_tokens": llm_agg.reasoning_tokens,
            "calls_without_usage": llm_agg.calls_without_usage,
            "failed_calls": llm_agg.failed_calls,
            "cost_usd": llm_agg.cost_usd,
            "cost_note": if llm_agg.cost_is_estimate { Some("estimated from configured prices") } else { None::<&str> },
        }),
        tools: json!({
            "http_calls": p.usage.http_calls,
            "search_calls": p.usage.search_calls,
            "browser_calls": p.usage.browser_calls,
            "recovery_attempts": p.anomalies.recovery_attempts,
            "interventions": p.anomalies.interventions,
            "terminated": p.anomalies.terminated,
            "run_seconds": p.run.as_ref().map(|r| r.elapsed_seconds),
        }),
    };

    let offer_views = |list: &[OfferRow]| -> Vec<Value> {
        list.iter().map(|o| offer_to_view(o)).collect()
    };

    let digest = format!(
        "{} 日报：共汇总 {} 条有效福利（重点 {} 条，新增/变更 {} 条，即将到期 {} 条，待核实 {} 条）。基础来源完成 {}/{}。",
        run.report_date,
        active_offers.len(),
        key_section.len(),
        new_changed_section.len(),
        expiring_section.len(),
        unverified_section.len(),
        p.base.terminal,
        p.base.total
    );

    let snapshot = json!({
        "counts": {
            "key": key_section.len(),
            "new_changed": new_changed_section.len(),
            "expiring": expiring_section.len(),
            "unverified": unverified_section.len(),
        },
        "stats": stats,
        "digest": digest,
        "gaps": detail.gaps,
        "sections": {
            "key": offer_views(&key_section),
            "new_changed": offer_views(&new_changed_section),
            "expiring": offer_views(&expiring_section),
            "unverified": offer_views(&unverified_section),
        },
        "anomaly_list": detail.anomaly_list,
    });

    let report_id = new_id("rep");
    let base_url = rt.cfg.public_base_url.as_deref().map(|s| s.trim_end_matches('/'));
    let html = render_html(&run.report_date, version, &report_id, base_url, &digest, &key_section, &new_changed_section, &expiring_section, &unverified_section, &detail.anomaly_list);
    let text = render_text(&run.report_date, version, &report_id, base_url, &digest, &key_section, &new_changed_section, &expiring_section, &unverified_section);
    let content_hash = radar_core::ids::short_key(&[&html, &text]);

    let mut offer_links: Vec<(String, i64, &'static str, i64)> = Vec::new();
    for (sec_name, list) in [
        ("key", &key_section),
        ("new_changed", &new_changed_section),
        ("expiring", &expiring_section),
        ("unverified", &unverified_section),
    ] {
        for (idx, o) in list.iter().enumerate() {
            offer_links.push((o.id.clone(), o.version, sec_name, idx as i64));
        }
    }
    let offer_refs: Vec<(&str, i64, &str, i64)> = offer_links.iter().map(|(id, v, s, p)| (id.as_str(), *v, *s, *p)).collect();

    reports::report_insert(
        &rt.db,
        &reports::NewReport {
            id: &report_id,
            run_id: Some(&run.id),
            report_date: &run.report_date,
            version,
            generated_at: &now_sql,
            data_cutoff: &now_sql,
            published_at: &now_sql,
            is_partial,
            supersedes_id: prev.as_ref().map(|r| r.id.as_str()),
            snapshot: &snapshot.to_string(),
            html: &html,
            text: &text,
            content_hash: &content_hash,
            offers: &offer_refs,
        },
    )
    .await
    .map_err(|e| anyhow::anyhow!("{e}"))?;

    let _ = runs::run_set_stage(&rt.db, &run.id, "report_generated_at", &now_sql).await;
    rt.bus.notify("report", Some(&run.id));
    Ok(report_id)
}

pub fn offer_to_view(o: &OfferRow) -> Value {
    json!({
        "id": o.id,
        "key": o.offer_key,
        "version": o.version,
        "product": o.product,
        "product_version": o.data.product_version,
        "category": o.category,
        "benefit_type": o.benefit_type,
        "title": o.data.title,
        "summary": o.data.summary,
        "amount": o.data.amount,
        "unit": o.data.unit,
        "models": o.data.models,
        "conditions": o.data.conditions,
        "region": o.data.region,
        "eligibility": o.data.eligibility,
        "requires_card": o.data.requires_card,
        "is_paid": o.data.is_paid,
        "requires_real_name": o.data.requires_real_name,
        "requires_tasks": o.data.requires_tasks,
        "claim_method": o.data.claim_method,
        "redemption_code": o.data.redemption_code,
        "starts_at": o.starts_at,
        "ends_at": o.ends_at,
        "validity_after_claim": o.data.validity_after_claim,
        "published_at": o.published_at,
        "first_seen_at": o.first_seen_at,
        "last_verified_at": o.last_verified_at,
        "activity_status": o.activity_status,
        "grade": o.grade,
        "grade_reason": o.grade_reason.as_deref().unwrap_or(""),
        "flags": {
            "is_new": o.is_new,
            "is_changed": o.is_changed,
            "is_expiring": o.activity_status == "expiring",
            "newly_confirmed": o.newly_confirmed,
        },
        "links": o.data.links,
        "unknown_fields": o.data.unknown_fields,
        "evidence_count": 0,
        "independent_sources": 0,
        "has_official": matches!(o.grade.as_str(), "S" | "A"),
        "conflicts_count": 0,
        "changed_fields": o.changed_fields.0,
    })
}

fn esc(s: &str) -> String {
    html_escape::encode_text(s).into_owned()
}

fn render_html(
    date: &str,
    version: i64,
    report_id: &str,
    base_url: Option<&str>,
    digest: &str,
    key: &[OfferRow],
    new_changed: &[OfferRow],
    expiring: &[OfferRow],
    unverified: &[OfferRow],
    anomalies: &[AnomalyView],
) -> String {
    let mut h = String::with_capacity(4096);
    h.push_str("<!DOCTYPE html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><title>AI 鸡蛋雷达简报</title></head><body>");
    h.push_str(&format!("<h1>AI 鸡蛋雷达 · {} (v{})</h1>", esc(date), version));
    h.push_str(&format!("<p>{}</p>", esc(digest)));
    if let Some(base) = base_url {
        let rep_url = format!("{base}/reports/{report_id}");
        h.push_str(&format!(
            "<p><a href=\"{}\" target=\"_blank\" rel=\"noopener\">在网页中查看完整简报</a> · <a href=\"{}/\" target=\"_blank\" rel=\"noopener\">打开今日鸡蛋首页</a></p>",
            esc(&rep_url),
            esc(base)
        ));
    }

    for (title, list) in [
        ("重点福利", key),
        ("新增与变更", new_changed),
        ("即将到期", expiring),
        ("待核实 / 冲突", unverified),
    ] {
        h.push_str(&format!("<h2>{} ({})</h2>", esc(title), list.len()));
        if list.is_empty() {
            h.push_str("<p>暂无</p>");
        } else {
            h.push_str("<ul>");
            for o in list {
                let link_html = match base_url {
                    Some(base) => format!(" — <a href=\"{}/offers/{}\" target=\"_blank\" rel=\"noopener\">查看详情</a>", esc(base), esc(&o.id)),
                    None => String::new(),
                };
                h.push_str(&format!(
                    "<li><strong>[{}] {} · {}</strong> — {}{}</li>",
                    esc(&o.grade),
                    esc(&o.product),
                    esc(&o.data.title),
                    esc(&o.data.summary),
                    link_html
                ));
            }
            h.push_str("</ul>");
        }
    }

    if !anomalies.is_empty() {
        h.push_str(&format!("<h2>异常与恢复记录 ({})</h2><ul>", anomalies.len()));
        for a in anomalies.iter().take(20) {
            h.push_str(&format!("<li>[{}] {} — {}</li>", esc(&a.category), esc(&a.message), esc(&a.outcome)));
        }
        h.push_str("</ul>");
    }
    h.push_str("</body></html>");
    h
}

fn render_text(
    date: &str,
    version: i64,
    report_id: &str,
    base_url: Option<&str>,
    digest: &str,
    key: &[OfferRow],
    new_changed: &[OfferRow],
    expiring: &[OfferRow],
    unverified: &[OfferRow],
) -> String {
    let mut t = format!("AI 鸡蛋雷达 · {date} (v{version})\n{digest}\n");
    if let Some(base) = base_url {
        t.push_str(&format!("网页完整简报: {base}/reports/{report_id}\n今日鸡蛋首页: {base}/\n"));
    }
    t.push('\n');
    for (title, list) in [
        ("重点福利", key),
        ("新增与变更", new_changed),
        ("即将到期", expiring),
        ("待核实 / 冲突", unverified),
    ] {
        t.push_str(&format!("== {title} ({}) ==\n", list.len()));
        for o in list {
            let detail = match base_url {
                Some(base) => format!(" ({base}/offers/{})", o.id),
                None => String::new(),
            };
            t.push_str(&format!("- [{}] {} · {}: {}{detail}\n", o.grade, o.product, o.data.title, o.data.summary));
        }
        t.push('\n');
    }
    t
}
