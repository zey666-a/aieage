//! Candidate source validation: program reachability check + AI
//! identification + status update (design doc 02 & 04).

use std::sync::Arc;

use anyhow::Result;
use radar_core::clock;
use radar_core::ids::new_id;
use radar_db::models::SourceRow;
use radar_db::repo::runs::{self, pool, run_type, task_kind, NewRun, NewTask};
use radar_db::repo::sources;
use serde_json::{json, Value};

use crate::context::Runtime;
use crate::{budget::BudgetPools, runner};

/// Validates a batch of candidate (or specified) sources.
/// Runs program reachability check and, when LLM is configured, invokes a
/// `source_validate` agent task to classify readability, relevance, and entry URL.
pub async fn validate_sources(rt: &Arc<Runtime>, source_ids: &[String], enable_valid: bool) -> Result<Vec<Value>> {
    let targets: Vec<SourceRow> = if source_ids.is_empty() {
        sources::list_candidates(&rt.db).await?
    } else {
        let mut out = Vec::new();
        for id in source_ids {
            if let Some(s) = sources::get(&rt.db, id).await? {
                out.push(s);
            }
        }
        out
    };

    if targets.is_empty() {
        return Ok(Vec::new());
    }

    let now = clock::now();
    let now_sql = clock::fmt_sql(&now);
    let report_date = now.with_timezone(&rt.cfg.timezone).format("%Y-%m-%d").to_string();
    let run_id = new_id("run");
    let pools = Arc::new(BudgetPools::plan(targets.len() as i64, 4, 80, 10));

    runs::run_create(
        &rt.db,
        &NewRun {
            id: &run_id,
            run_type: run_type::VALIDATE,
            report_date: &report_date,
            started_at: &now_sql,
            collect_deadline: None,
            send_mail: false,
            budget: &pools.snapshot(),
            config_snapshot: &json!({ "validate_count": targets.len() }),
        },
    )
    .await
    .map_err(|e| anyhow::anyhow!("{e}"))?;

    let mut results = Vec::new();
    for src in &targets {
        let tid = new_id("task");
        runs::task_insert(
            &rt.db,
            &NewTask {
                id: &tid,
                run_id: &run_id,
                kind: task_kind::SOURCE_VALIDATE,
                root_task_id: &tid,
                parent_task_id: None,
                depth: 0,
                source_id: Some(&src.id),
                source_config_version: Some(src.config_version),
                clue_key: None,
                offer_key: None,
                target_key: &src.id,
                label: &format!("验证来源 {}", src.name),
                priority: 10,
                pool: pool::BASE,
                not_before: None,
                deadline_at: None,
            },
        )
        .await?;

        if let Some(claimed) = runs::task_claim(&rt.db, &tid, &rt.owner, &now_sql, 60).await? {
            let run_row = runs::run_get(&rt.db, &run_id).await?.unwrap();
            runner::execute_claimed(Arc::clone(rt), run_row, claimed, Arc::clone(&pools)).await;
        }

        let task_done = runs::task_get(&rt.db, &tid).await?;
        let res = task_done.as_ref().map(|t| t.result.0.clone()).unwrap_or(Value::Null);
        let readable = res.get("readable").and_then(Value::as_bool).unwrap_or(false);
        let relevant = res.get("is_relevant").and_then(Value::as_bool).unwrap_or(false);
        let note = res.get("note").and_then(Value::as_str).unwrap_or("validated");

        let v_status = if readable && relevant {
            "verified"
        } else if readable {
            "irrelevant"
        } else {
            "failed"
        };
        let _ = sources::set_verification(&rt.db, &src.id, v_status, Some(note), None).await;
        if enable_valid && readable && relevant {
            let _ = sources::set_enabled(&rt.db, &src.id, true).await;
        }

        results.push(json!({
            "source_id": src.id,
            "name": src.name,
            "readable": readable,
            "is_relevant": relevant,
            "verification_status": v_status,
            "note": note,
        }));
    }

    let _ = runs::run_finish(&rt.db, &run_id, runs::run_status::COMPLETED, runs::phase::COMPLETED, &rt.now_sql(), false, None).await;
    Ok(results)
}
