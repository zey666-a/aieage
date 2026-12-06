//! Single-task execution with lease, heartbeat, and cancellation (design doc 02 §3).

use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use radar_core::clock;
use radar_core::ids::new_id;
use radar_db::models::{RunRow, TaskRow};
use radar_db::repo::events::{self, event_kind, NewEvent};
use radar_db::repo::runs::{self, task_status, Lease};
use radar_db::repo::sources;
use serde_json::json;

use crate::agent::{self, AgentOutcome};
use crate::budget::BudgetPools;
use crate::context::{max_seconds_for, Job, Runtime};

pub async fn execute_claimed(rt: Arc<Runtime>, run: RunRow, task: TaskRow, pools: Arc<BudgetPools>) {
    let lease = Lease {
        task_id: task.id.clone(),
        generation: task.lease_generation,
        owner: rt.owner.clone(),
    };
    let source = match &task.source_id {
        Some(sid) => sources::get(&rt.db, sid).await.ok().flatten(),
        None => None,
    };

    let now = clock::now();
    let mut deadline = now + chrono::Duration::seconds(max_seconds_for(&task.kind, rt.limits()) as i64);
    if let Some(td) = task.deadline_at.as_deref().and_then(clock::parse_sql) {
        if td < deadline {
            deadline = td;
        }
    }
    if let Some(cd) = run.collect_deadline.as_deref().and_then(clock::parse_sql) {
        if cd < deadline {
            deadline = cd;
        }
    }

    let cancel = rt.register_task(&task.id, &run.id, lease.generation);
    rt.worker_started(&run.id);

    let job = Job {
        run: run.clone(),
        task: task.clone(),
        lease: lease.clone(),
        source,
        pools,
        started: Instant::now(),
        cancel: cancel.clone(),
        deadline,
    };

    // Heartbeat task: extends lease and cancels if lease is lost.
    let hb_rt = Arc::clone(&rt);
    let hb_lease = lease.clone();
    let hb_cancel = cancel.clone();
    let hb_interval = Duration::from_secs(rt.limits().task_heartbeat_seconds.max(1));
    let lease_secs = rt.limits().task_lease_seconds.max(5) as i64;
    let hb_handle = tokio::spawn(async move {
        let mut ticker = tokio::time::interval(hb_interval);
        ticker.tick().await;
        loop {
            tokio::select! {
                _ = hb_cancel.cancelled() => break,
                _ = ticker.tick() => {
                    if !runs::task_heartbeat(&hb_rt.db, &hb_lease, &hb_rt.now_sql(), lease_secs).await.unwrap_or(false) {
                        hb_cancel.cancel();
                        break;
                    }
                }
            }
        }
    });

    let outcome = agent::run_task(&rt, &job).await;
    hb_handle.abort();

    let now_sql = rt.now_sql();
    match outcome {
        AgentOutcome::Finished { status, reason, result, acceptance } => {
            if runs::task_finish(&rt.db, &lease, &status, reason.as_deref(), &result, &acceptance, &now_sql)
                .await
                .unwrap_or(false)
            {
                let _ = events::publish(
                    &rt.db,
                    &NewEvent {
                        id: &new_id("evt"),
                        kind: event_kind::TASK_COMPLETED,
                        run_id: &run.id,
                        sender_task_id: Some(&task.id),
                        target_task_id: None,
                        topic: None,
                        ref_type: Some("task"),
                        ref_id: Some(&task.id),
                        root_task_id: Some(&task.root_task_id),
                        idempotency_key: &format!("done:{}:{}", task.id, lease.generation),
                        payload: &json!({ "status": status, "reason": reason }),
                    },
                )
                .await;
                if let Some(sid) = &task.source_id {
                    if task_status::is_completed(&status) {
                        let _ = sources::record_success(&rt.db, sid, &now_sql, None).await;
                    } else {
                        let _ = sources::record_failure(&rt.db, sid, &now_sql, reason.as_deref().unwrap_or("failed")).await;
                    }
                }
            }
        }
        AgentOutcome::Wait { timeout_seconds, .. } => {
            let until = clock::fmt_sql(&(Utc::now() + chrono::Duration::seconds(timeout_seconds as i64)));
            let _ = runs::task_wait(&rt.db, &lease, &now_sql, Some(&until)).await;
        }
        AgentOutcome::Terminated(reason) => {
            if runs::task_finish(
                &rt.db,
                &lease,
                task_status::TERMINATED,
                Some(&reason),
                &json!({}),
                &json!({ "accepted": false, "reason": reason }),
                &now_sql,
            )
            .await
            .unwrap_or(false)
            {
                let _ = events::publish(
                    &rt.db,
                    &NewEvent {
                        id: &new_id("evt"),
                        kind: event_kind::TASK_TERMINATED,
                        run_id: &run.id,
                        sender_task_id: Some(&task.id),
                        target_task_id: None,
                        topic: None,
                        ref_type: Some("task"),
                        ref_id: Some(&task.id),
                        root_task_id: Some(&task.root_task_id),
                        idempotency_key: &format!("term:{}:{}", task.id, lease.generation),
                        payload: &json!({ "reason": reason }),
                    },
                )
                .await;
            }
        }
        AgentOutcome::LeaseLost => {}
    }

    rt.deregister_task(&task.id);
    rt.worker_finished(&run.id);
    rt.bus.notify("task", Some(&run.id));
}
