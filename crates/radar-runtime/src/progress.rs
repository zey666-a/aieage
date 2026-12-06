//! Live run progress and run detail views computed from database truth
//! (design doc 06 §1.2).

use std::collections::HashMap;

use anyhow::Result;
use radar_core::clock;
use radar_db::models::RunRow;
use radar_db::repo::{events, llm, offers, runs, sources};
use radar_db::Db;
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct RunHeader {
    pub id: String,
    #[serde(rename = "type")]
    pub run_type: String,
    pub report_date: String,
    pub phase: String,
    pub status: String,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub elapsed_seconds: i64,
    pub collect_deadline: Option<String>,
    pub report_id: Option<String>,
    pub is_partial: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct BaseStats {
    pub total: i64,
    pub terminal: i64,
    pub progress: f64,
    pub queued: i64,
    pub running: i64,
    pub waiting: i64,
    pub recovering: i64,
    pub reviewing: i64,
    pub with_offers: i64,
    pub without_offers: i64,
    pub via_alternative: i64,
    pub partial: i64,
    pub failed: i64,
    pub terminated: i64,
    pub deferred: i64,
    pub attempted: i64,
    pub coverage_rate: Option<f64>,
    pub alternative_rate: Option<f64>,
    pub not_due: i64,
    pub disabled: i64,
    pub pending_verification: i64,
    pub candidates: i64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct KindCount {
    pub total: i64,
    pub terminal: i64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct DerivedStats {
    pub total: i64,
    pub terminal: i64,
    pub by_kind: HashMap<String, KindCount>,
    pub budget_deferred: i64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct UsageStats {
    pub llm_calls: i64,
    pub prompt_tokens: Option<i64>,
    pub completion_tokens: Option<i64>,
    pub calls_without_usage: i64,
    pub search_calls: i64,
    pub http_calls: i64,
    pub browser_calls: i64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct AnomalyStats {
    pub interventions: i64,
    pub recovery_attempts: i64,
    pub recovery_succeeded: i64,
    pub terminated: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct AgentView {
    pub task_id: String,
    pub kind: String,
    pub source_id: Option<String>,
    pub name: String,
    pub status: String,
    pub action: Option<String>,
    pub started_at: Option<String>,
    pub elapsed_seconds: Option<i64>,
    pub last_update_at: Option<String>,
    pub steps: i64,
    pub clues: i64,
    pub candidates: i64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ProvisionalStats {
    pub offers: i64,
    pub clues: i64,
    pub verifications_pending: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct RunProgress {
    pub run: Option<RunHeader>,
    pub base: BaseStats,
    pub derived: DerivedStats,
    pub provisional: ProvisionalStats,
    pub usage: UsageStats,
    pub anomalies: AnomalyStats,
    pub agents: Vec<AgentView>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct AnomalyView {
    pub id: String,
    pub source_id: Option<String>,
    pub source_name: Option<String>,
    pub category: String,
    pub url: Option<String>,
    pub message: String,
    pub attempts: i64,
    pub recovered: bool,
    pub outcome: String,
    pub task_status: String,
    pub at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct MailStatusView {
    pub status: String,
    pub scheduled_at: Option<String>,
    pub last_attempt_at: Option<String>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RunDetail {
    pub id: String,
    #[serde(rename = "type")]
    pub run_type: String,
    pub report_date: String,
    pub phase: String,
    pub status: String,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub base_total: i64,
    pub base_terminal: i64,
    pub with_offers: i64,
    pub via_alternative: i64,
    pub failed: i64,
    pub terminated: i64,
    pub deferred: i64,
    pub report_id: Option<String>,
    pub is_partial: Option<bool>,
    pub base: BaseStats,
    pub derived: DerivedStats,
    pub usage: UsageStats,
    pub anomalies: AnomalyStats,
    pub anomaly_list: Vec<AnomalyView>,
    pub gaps: Vec<String>,
    pub mail: MailStatusView,
    pub stages: serde_json::Value,
}

#[derive(Debug, Clone, Serialize)]
pub struct RunSummary {
    pub id: String,
    #[serde(rename = "type")]
    pub run_type: String,
    pub report_date: String,
    pub phase: String,
    pub status: String,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub base_total: i64,
    pub base_terminal: i64,
    pub with_offers: i64,
    pub via_alternative: i64,
    pub failed: i64,
    pub terminated: i64,
    pub deferred: i64,
    pub report_id: Option<String>,
    pub is_partial: Option<bool>,
}

pub async fn build_run_progress(db: &Db, run: &RunRow) -> Result<RunProgress> {
    let now = clock::now();
    let now_sql = clock::fmt_sql(&now);
    let started = clock::parse_sql(&run.started_at).unwrap_or(now);
    let end = run.finished_at.as_deref().and_then(clock::parse_sql).unwrap_or(now);
    let elapsed_seconds = (end - started).num_seconds().max(0);

    let tasks = runs::tasks_list(db, &run.id, None, None).await?;
    let mut base = BaseStats { total: run.base_total, ..Default::default() };
    let mut derived = DerivedStats::default();

    let mut agents = Vec::new();
    for t in &tasks {
        let is_term = runs::task_status::is_terminal(&t.status);
        if t.kind == runs::task_kind::SOURCE_BASE {
            if is_term {
                base.terminal += 1;
            }
            match t.status.as_str() {
                "queued" => base.queued += 1,
                "running" => base.running += 1,
                "waiting" => base.waiting += 1,
                "recovering" => base.recovering += 1,
                "reviewing" => base.reviewing += 1,
                "completed_with_offers" => base.with_offers += 1,
                "completed_without_offers" => base.without_offers += 1,
                "completed_via_alternative" => base.via_alternative += 1,
                "partial" => base.partial += 1,
                "failed" => base.failed += 1,
                "terminated" => base.terminated += 1,
                "deferred" => base.deferred += 1,
                _ => {}
            }
            let steps = t.counters.get("steps").and_then(|v| v.as_i64()).unwrap_or(0);
            if steps > 0 || is_term {
                base.attempted += 1;
            }
        } else {
            derived.total += 1;
            if is_term {
                derived.terminal += 1;
            }
            let e = derived.by_kind.entry(t.kind.clone()).or_default();
            e.total += 1;
            if is_term {
                e.terminal += 1;
            }
            if t.status == "deferred" {
                derived.budget_deferred += 1;
            }
        }

        let t_started = t.started_at.as_deref().and_then(clock::parse_sql);
        let t_end = t.ended_at.as_deref().and_then(clock::parse_sql).unwrap_or(now);
        let t_elapsed = t_started.map(|s| (t_end - s).num_seconds().max(0));
        agents.push(AgentView {
            task_id: t.id.clone(),
            kind: t.kind.clone(),
            source_id: t.source_id.clone(),
            name: t.label.clone(),
            status: t.status.clone(),
            action: t.terminal_reason.clone(),
            started_at: t.started_at.clone(),
            elapsed_seconds: t_elapsed,
            last_update_at: Some(t.updated_at.clone()),
            steps: t.counters.get("steps").and_then(|v| v.as_i64()).unwrap_or(0),
            clues: 0,
            candidates: t.result.get("stored_offers").and_then(|v| v.as_array()).map(|a| a.len() as i64).unwrap_or(0),
        });
    }

    if base.total > 0 {
        base.progress = (base.terminal as f64 / base.total as f64).clamp(0.0, 1.0);
        base.coverage_rate = Some((base.with_offers + base.without_offers) as f64 / base.total as f64);
        base.alternative_rate = Some(base.via_alternative as f64 / base.total as f64);
    }

    let all_sources = sources::list_all(db).await.unwrap_or_default();
    let mut source_counts: HashMap<String, i64> = HashMap::new();
    for s in all_sources {
        *source_counts.entry(s.lifecycle).or_insert(0) += 1;
    }
    base.candidates = *source_counts.get("candidate").unwrap_or(&0);
    base.disabled = *source_counts.get("disabled").unwrap_or(&0);
    base.pending_verification = *source_counts.get("pending_verification").unwrap_or(&0);
    let enabled_total = *source_counts.get("enabled").unwrap_or(&0) + *source_counts.get("degraded").unwrap_or(&0) + *source_counts.get("cooling").unwrap_or(&0);
    base.not_due = (enabled_total - base.total).max(0);

    let llm_agg = llm::usage_run(db, &run.id).await.unwrap_or_default();
    let usage = UsageStats {
        llm_calls: llm_agg.calls,
        prompt_tokens: llm_agg.prompt_tokens,
        completion_tokens: llm_agg.completion_tokens,
        calls_without_usage: llm_agg.calls_without_usage,
        search_calls: runs::tool_calls_count(db, &run.id, Some("web_search")).await.unwrap_or(0),
        http_calls: runs::tool_calls_count(db, &run.id, Some("fetch_url")).await.unwrap_or(0)
            + runs::tool_calls_count(db, &run.id, Some("read_feed")).await.unwrap_or(0),
        browser_calls: runs::tool_calls_count(db, &run.id, Some("render_page")).await.unwrap_or(0),
    };

    let interventions = runs::interventions_run(db, &run.id).await.unwrap_or_default();
    let recoveries = runs::recoveries_run(db, &run.id).await.unwrap_or_default();
    let anomalies = AnomalyStats {
        interventions: interventions.len() as i64,
        recovery_attempts: recoveries.len() as i64,
        recovery_succeeded: recoveries.iter().filter(|r| r.recovered).count() as i64,
        terminated: base.terminated + tasks.iter().filter(|t| t.kind != "source_base" && t.status == "terminated").count() as i64,
    };

    let clues = events::clues_run(db, &run.id, None).await.unwrap_or_default();
    let verifications_pending = tasks.iter().filter(|t| t.kind == "verify" && !runs::task_status::is_terminal(&t.status)).count() as i64;
    let run_offers = offers::offers_list(db, &offers::OfferFilter::default(), 1, 200).await.map(|(_, n)| n).unwrap_or(0);

    Ok(RunProgress {
        run: Some(RunHeader {
            id: run.id.clone(),
            run_type: run.run_type.clone(),
            report_date: run.report_date.clone(),
            phase: run.phase.clone(),
            status: run.status.clone(),
            started_at: run.started_at.clone(),
            finished_at: run.finished_at.clone(),
            elapsed_seconds,
            collect_deadline: run.collect_deadline.clone(),
            report_id: run.report_id.clone(),
            is_partial: run.is_partial,
        }),
        base,
        derived,
        provisional: ProvisionalStats {
            offers: run_offers,
            clues: clues.len() as i64,
            verifications_pending,
        },
        usage,
        anomalies,
        agents,
        updated_at: now_sql,
    })
}

pub async fn build_run_detail(db: &Db, run: &RunRow) -> Result<RunDetail> {
    let p = build_run_progress(db, run).await?;
    let recoveries = runs::recoveries_run(db, &run.id).await.unwrap_or_default();
    let anomaly_list: Vec<AnomalyView> = recoveries
        .into_iter()
        .map(|r| AnomalyView {
            id: r.id,
            source_id: r.source_id,
            source_name: None,
            category: r.category,
            url: r.url,
            message: r.note.unwrap_or_else(|| r.strategy.clone()),
            attempts: 1,
            recovered: r.recovered,
            outcome: if r.recovered { "recovered".into() } else { "failed".into() },
            task_status: String::new(),
            at: r.created_at,
        })
        .collect();

    Ok(RunDetail {
        id: run.id.clone(),
        run_type: run.run_type.clone(),
        report_date: run.report_date.clone(),
        phase: run.phase.clone(),
        status: run.status.clone(),
        started_at: run.started_at.clone(),
        finished_at: run.finished_at.clone(),
        base_total: p.base.total,
        base_terminal: p.base.terminal,
        with_offers: p.base.with_offers,
        via_alternative: p.base.via_alternative,
        failed: p.base.failed,
        terminated: p.base.terminated,
        deferred: p.base.deferred,
        report_id: run.report_id.clone(),
        is_partial: run.is_partial,
        base: p.base,
        derived: p.derived,
        usage: p.usage,
        anomalies: p.anomalies,
        anomaly_list,
        gaps: Vec::new(),
        mail: MailStatusView {
            status: if run.send_mail { "pending".into() } else { "skipped".into() },
            scheduled_at: None,
            last_attempt_at: None,
            note: None,
        },
        stages: run.stages.0.clone(),
    })
}

pub fn build_run_summary(run: &RunRow, base_terminal: i64, with_offers: i64, via_alternative: i64, failed: i64, terminated: i64, deferred: i64) -> RunSummary {
    RunSummary {
        id: run.id.clone(),
        run_type: run.run_type.clone(),
        report_date: run.report_date.clone(),
        phase: run.phase.clone(),
        status: run.status.clone(),
        started_at: run.started_at.clone(),
        finished_at: run.finished_at.clone(),
        base_total: run.base_total,
        base_terminal,
        with_offers,
        via_alternative,
        failed,
        terminated,
        deferred,
        report_id: run.report_id.clone(),
        is_partial: run.is_partial,
    }
}
