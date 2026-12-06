//! Run lifecycle & dispatcher (design doc 02 §3).
//!
//! Freezes base tasks once per run, claims queued tasks with compare-and-set
//! leases, reaps stale heartbeats, enforces collection deadlines, and drives
//! the run through preparing -> collecting -> reporting -> completed.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use radar_core::clock;
use radar_core::ids::new_id;
use radar_db::models::RunRow;
use radar_db::repo::{llm, runs, sources};
use radar_db::repo::runs::{phase, run_status, run_type as rtype, task_kind, task_status, NewRun};
use serde_json::json;
use tokio::task::JoinSet;

use crate::budget::BudgetPools;
use crate::context::Runtime;
use crate::{report, runner};

/// Settles any interrupted run, tool call, or LLM call left behind by a
/// previous process crash.
pub async fn recover_interrupted(rt: &Runtime) -> Result<usize> {
    let now = rt.now_sql();
    let runs_settled = runs::run_recover_interrupted(&rt.db, &now).await?;
    let _ = runs::tool_calls_recover_started(&rt.db, &now).await?;
    let _ = llm::recover_started(&rt.db, &now).await?;
    Ok(runs_settled.len())
}

pub async fn start_run(rt: &Arc<Runtime>, kind: &str, send_mail: bool) -> Result<String> {
    let now = clock::now();
    let now_sql = clock::fmt_sql(&now);
    let report_date = now.with_timezone(&rt.cfg.timezone).format("%Y-%m-%d").to_string();
    let l = &rt.cfg.limits;
    let r = &rt.cfg.run;

    let collect_secs = ((r.max_run_minutes.saturating_sub(r.report_reserve_minutes)).max(1) * 60) as i64;
    let collect_deadline = clock::fmt_sql(&(now + chrono::Duration::seconds(collect_secs)));

    let due_sources = if kind == rtype::DAILY {
        sources::list_due(&rt.db, &now_sql).await?
    } else {
        sources::list_enabled(&rt.db).await?
    };

    let pools = Arc::new(BudgetPools::plan(
        due_sources.len() as i64,
        l.max_agent_steps as i64,
        l.base_task_budget_percent,
        l.exploration_budget_percent,
    ));

    let run_id = new_id("run");
    runs::run_create(
        &rt.db,
        &NewRun {
            id: &run_id,
            run_type: kind,
            report_date: &report_date,
            started_at: &now_sql,
            collect_deadline: Some(&collect_deadline),
            send_mail,
            budget: &pools.snapshot(),
            config_snapshot: &json!({
                "max_agent_workers": l.max_agent_workers,
                "max_agent_steps": l.max_agent_steps,
                "max_run_minutes": r.max_run_minutes,
            }),
        },
    )
    .await
    .map_err(|e| anyhow::anyhow!("{e}"))?;

    runs::tasks_freeze_base(&rt.db, &run_id, &due_sources, Some(&collect_deadline)).await?;
    rt.set_pools(&run_id, pools);
    rt.bus.notify("phase", Some(&run_id));

    let rt_bg = Arc::clone(rt);
    let id_bg = run_id.clone();
    tokio::spawn(async move {
        drive_run(rt_bg, id_bg).await;
    });

    Ok(run_id)
}

pub async fn cancel_run(rt: &Runtime, run_id: &str) -> Result<bool> {
    rt.cancel_run(run_id);
    let now = rt.now_sql();
    let _ = runs::tasks_finish_unclaimed(&rt.db, run_id, task_status::TERMINATED, "cancelled", &json!({}), &now).await?;
    let Some(run) = runs::run_get(&rt.db, run_id).await? else { return Ok(false) };
    if run.status == run_status::ACTIVE {
        runs::run_finish(&rt.db, run_id, run_status::CANCELLED, phase::CANCELLED, &now, true, Some("cancelled by user")).await?;
        rt.bus.notify("phase", Some(run_id));
        return Ok(true);
    }
    Ok(false)
}

pub async fn drive_run(rt: Arc<Runtime>, run_id: String) {
    let Some(run) = runs::run_get(&rt.db, &run_id).await.ok().flatten() else { return };
    let pools = rt.pools_for(&run);
    let run_cancel = rt.run_token(&run_id);

    let _ = runs::run_set_phase(&rt.db, &run_id, phase::COLLECTING).await;
    let _ = runs::run_set_stage(&rt.db, &run_id, "collect_started_at", &rt.now_sql()).await;
    rt.bus.notify("phase", Some(&run_id));

    let mut workers = JoinSet::new();
    let stale_window_secs = (rt.limits().task_lease_seconds.max(5) * 3) as i64;
    let mut is_partial = false;

    loop {
        while workers.try_join_next().is_some() {}

        if run_cancel.is_cancelled() {
            let _ = runs::tasks_finish_unclaimed(&rt.db, &run_id, task_status::TERMINATED, "cancelled", &json!({}), &rt.now_sql()).await;
            break;
        }

        let Some(cur_run) = runs::run_get(&rt.db, &run_id).await.ok().flatten() else { break };
        if cur_run.status != run_status::ACTIVE {
            break;
        }

        let now = clock::now();
        let now_sql = clock::fmt_sql(&now);

        // Check collection deadline.
        if let Some(cd) = cur_run.collect_deadline.as_deref().and_then(clock::parse_sql) {
            if now >= cd {
                is_partial = true;
                let _ = runs::tasks_finish_unclaimed(&rt.db, &run_id, task_status::DEFERRED, "deadline", &json!({}), &now_sql).await;
                run_cancel.cancel();
                break;
            }
        }

        // Requeue due waiting tasks & reap stale heartbeats.
        let _ = runs::tasks_requeue_waiting(&rt.db, &run_id, &now_sql).await;
        let stale_before = clock::fmt_sql(&(now - chrono::Duration::seconds(stale_window_secs)));
        if let Ok(stale) = runs::tasks_stale(&rt.db, &stale_before).await {
            for st in stale {
                if st.run_id == run_id {
                    let _ = runs::task_requeue_stale(&rt.db, &st.id, st.lease_generation, &now_sql).await;
                }
            }
        }

        let unfinished = runs::tasks_unfinished(&rt.db, &run_id).await.unwrap_or_default();
        if unfinished.is_empty() {
            break;
        }

        let has_live_base = unfinished.iter().any(|t| t.kind == task_kind::SOURCE_BASE);
        let max_workers = rt.worker_capacity();
        let max_derived_slots = max_workers.saturating_sub(2).max(1);

        let candidates = runs::task_candidates(&rt.db, &run_id, &now_sql, 16).await.unwrap_or_default();
        for cand in candidates {
            if rt.active_workers() >= max_workers {
                break;
            }
            if cand.kind != task_kind::SOURCE_BASE && has_live_base && rt.live_in_run(&run_id) >= max_derived_slots {
                continue;
            }
            if pools.remaining(&cand.pool) <= 0 {
                // Defer if pool exhausted and not base? Actually let's check: if base pool exhausted, defer it.
                continue;
            }
            let Ok(permit) = rt.workers_try_acquire() else { break };
            if let Ok(Some(claimed)) = runs::task_claim(&rt.db, &cand.id, &rt.owner, &now_sql, rt.limits().task_lease_seconds as i64).await {
                let rt_w = Arc::clone(&rt);
                let run_w = cur_run.clone();
                let pools_w = Arc::clone(&pools);
                workers.spawn(async move {
                    let _permit = permit;
                    runner::execute_claimed(rt_w, run_w, claimed, pools_w).await;
                });
            }
        }

        rt.bus.wait(Duration::from_millis(250)).await;
    }

    // Wait briefly for in-flight workers to finish.
    let _ = tokio::time::timeout(Duration::from_secs(15), async {
        while workers.join_next().await.is_some() {}
    })
    .await;

    let _ = runs::run_set_stage(&rt.db, &run_id, "collect_finished_at", &rt.now_sql()).await;

    if run_cancel.is_cancelled() {
        let cur = runs::run_get(&rt.db, &run_id).await.ok().flatten();
        if cur.as_ref().is_some_and(|r| r.status == run_status::ACTIVE) {
            let _ = runs::run_finish(&rt.db, &run_id, run_status::CANCELLED, phase::CANCELLED, &rt.now_sql(), true, Some("cancelled or deadline")).await;
        }
        rt.forget_run(&run_id);
        rt.bus.notify("phase", Some(&run_id));
        return;
    }

    let _ = runs::run_set_phase(&rt.db, &run_id, phase::REPORTING).await;
    rt.bus.notify("phase", Some(&run_id));

    let fresh_run: Option<RunRow> = runs::run_get(&rt.db, &run_id).await.ok().flatten();
    if let Some(r) = fresh_run {
        match report::generate_and_publish(&rt, &r, is_partial).await {
            Ok(_rep_id) => {
                let _ = runs::run_finish(&rt.db, &run_id, run_status::COMPLETED, phase::COMPLETED, &rt.now_sql(), is_partial, None).await;
            }
            Err(e) => {
                let _ = runs::run_finish(&rt.db, &run_id, run_status::FAILED, phase::FAILED, &rt.now_sql(), true, Some(&e.to_string())).await;
            }
        }
    }

    rt.forget_run(&run_id);
    rt.bus.notify("phase", Some(&run_id));
}
