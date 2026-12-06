//! Structured submission tools and non-AI programmatic acceptance
//! (design doc 02 §4).

use radar_core::clock;
use radar_core::ids::new_id;
use radar_db::models::FieldClaim;
use radar_db::repo::events::{self, clue_status, event_kind, NewEvent};
use radar_db::repo::offers::{self, activity_status, consistency, NewOfferEvidence};
use radar_db::repo::runs::{self, pool, task_kind, task_status};
use radar_db::repo::evidence;
use serde_json::{json, Value};

use crate::collab::{try_spawn_derived, SpawnOutcome};
use crate::context::{Job, Runtime};
use crate::grading::{self, role};
use crate::offers as rt_offers;
use crate::specs::{self, tool};

#[derive(Debug)]
pub enum SubmitOutcome {
    Accepted {
        status: String,
        reason: Option<String>,
        result: Value,
        acceptance: Value,
    },
    Revise(String),
}

pub fn is_submit_tool(name: &str) -> bool {
    matches!(
        name,
        tool::SUBMIT_RESULT
            | tool::SUBMIT_EXPLORATION
            | tool::SUBMIT_VERIFICATION
            | tool::SUBMIT_RECHECK
            | tool::SUBMIT_REVIEW
            | tool::SUBMIT_VALIDATION
            | tool::SUBMIT_PLAN
    )
}

pub async fn execute(rt: &Runtime, job: &Job, name: &str, args: Value) -> Result<SubmitOutcome, String> {
    let spec = specs::submit_spec(&job.task.kind);
    if spec.function.name != name {
        return Err(format!("task kind '{}' requires '{}', not '{name}'", job.task.kind, spec.function.name));
    }
    specs::validate(&spec.function.parameters, &args)?;

    match name {
        tool::SUBMIT_RESULT => submit_result(rt, job, args).await,
        tool::SUBMIT_EXPLORATION => submit_exploration(rt, job, args).await,
        tool::SUBMIT_VERIFICATION => submit_verification(rt, job, args).await,
        tool::SUBMIT_RECHECK => submit_recheck(rt, job, args).await,
        tool::SUBMIT_REVIEW => submit_review(rt, job, args).await,
        tool::SUBMIT_VALIDATION => Ok(SubmitOutcome::Accepted {
            status: task_status::COMPLETED_WITHOUT_OFFERS.into(),
            reason: args.get("note").and_then(Value::as_str).map(str::to_string),
            result: args,
            acceptance: json!({ "accepted": true, "kind": "validation" }),
        }),
        tool::SUBMIT_PLAN => Ok(SubmitOutcome::Accepted {
            status: task_status::COMPLETED_WITHOUT_OFFERS.into(),
            reason: Some("plan submitted".into()),
            result: args,
            acceptance: json!({ "accepted": true, "kind": "plan" }),
        }),
        _ => Err(format!("unknown submit tool {name}")),
    }
}

async fn ok_collection_calls(rt: &Runtime, job: &Job) -> Result<usize, String> {
    let rows = runs::tool_calls_task(&rt.db, &job.task.id, Some(job.lease.generation))
        .await
        .map_err(|e| e.to_string())?;
    let count = rows
        .iter()
        .filter(|r| {
            r.status == "ok"
                && matches!(
                    r.tool.as_str(),
                    "fetch_url" | "read_feed" | "github_query" | "web_search" | "render_page" | "analyze_image"
                )
        })
        .count();
    Ok(count)
}

async fn submit_result(rt: &Runtime, job: &Job, args: Value) -> Result<SubmitOutcome, String> {
    let covered = args["covered"].as_bool().unwrap_or(false);
    let via_alt = args.get("via_alternative").and_then(Value::as_bool).unwrap_or(false);
    let checked_urls = args["checked_urls"].as_array().map(|a| a.len()).unwrap_or(0);
    let blocked_reason = args.get("blocked_reason").and_then(Value::as_str).map(str::to_string);

    let ok_calls = ok_collection_calls(rt, job).await?;
    if covered && ok_calls == 0 {
        return Ok(SubmitOutcome::Revise(
            "程序验收拒绝：covered=true 但本任务没有任何成功的采集工具调用。请先真实读取来源或使用替代渠道后再提交。".into(),
        ));
    }
    if covered && checked_urls == 0 {
        return Ok(SubmitOutcome::Revise(
            "程序验收拒绝：covered=true 时 checked_urls 不能为空，请填入已检查的证据 ID。".into(),
        ));
    }

    let (mut candidates, parse_errs) = rt_offers::parse_candidates(args.get("candidates"));
    if !parse_errs.is_empty() {
        return Ok(SubmitOutcome::Revise(format!("候选福利格式错误：{}", parse_errs.join("；"))));
    }

    let domains = job.source.as_ref().map(|s| s.official_domains.0.clone()).unwrap_or_default();
    let now = rt.now_sql();
    let mut stored = Vec::new();
    for cand in &mut candidates {
        let grounded = match rt_offers::ground(&rt.db, &job.run.id, cand, &domains).await.map_err(|e| e.to_string())? {
            Ok(g) => g,
            Err(e) => return Ok(SubmitOutcome::Revise(format!("候选福利「{}」证据校验失败：{e}", cand.data.title))),
        };
        let s = rt_offers::store(&rt.db, &job.run.id, &job.task.id, &now, cand, &grounded, &domains, rt.cfg.run.expiring_hours)
            .await
            .map_err(|e| e.to_string())?;
        stored.push(json!({
            "offer_id": s.offer_id,
            "offer_key": s.offer_key,
            "grade": s.grade,
            "created": s.created,
            "version": s.version,
        }));
    }

    let status = if !stored.is_empty() && via_alt {
        task_status::COMPLETED_VIA_ALTERNATIVE
    } else if !stored.is_empty() {
        task_status::COMPLETED_WITH_OFFERS
    } else if covered && via_alt {
        task_status::COMPLETED_VIA_ALTERNATIVE
    } else if covered {
        task_status::COMPLETED_WITHOUT_OFFERS
    } else if ok_calls > 0 {
        task_status::PARTIAL
    } else {
        task_status::FAILED
    };

    let reason = blocked_reason.or_else(|| args.get("no_benefit_basis").and_then(Value::as_str).map(str::to_string));
    Ok(SubmitOutcome::Accepted {
        status: status.to_string(),
        reason,
        result: json!({
            "covered": covered,
            "via_alternative": via_alt,
            "checked_count": checked_urls,
            "stored_offers": stored,
            "coverage_gaps": args.get("coverage_gaps"),
            "notes": args.get("notes"),
        }),
        acceptance: json!({
            "accepted": true,
            "ok_collection_calls": ok_calls,
            "offers_stored": stored.len(),
            "covered": covered,
        }),
    })
}

async fn submit_exploration(rt: &Runtime, job: &Job, args: Value) -> Result<SubmitOutcome, String> {
    let clue_id = args["clue_id"].as_str().unwrap().trim();
    let outcome = args["outcome"].as_str().unwrap();
    let (mut candidates, parse_errs) = rt_offers::parse_candidates(args.get("candidates"));
    if !parse_errs.is_empty() {
        return Ok(SubmitOutcome::Revise(format!("候选福利格式错误：{}", parse_errs.join("；"))));
    }
    if outcome == "found" && candidates.is_empty() {
        return Ok(SubmitOutcome::Revise("outcome='found' 时必须提供至少一个候选福利".into()));
    }

    let now = rt.now_sql();
    let mut stored = Vec::new();
    for cand in &mut candidates {
        let grounded = match rt_offers::ground(&rt.db, &job.run.id, cand, &[]).await.map_err(|e| e.to_string())? {
            Ok(g) => g,
            Err(e) => return Ok(SubmitOutcome::Revise(format!("候选福利「{}」证据校验失败：{e}", cand.data.title))),
        };
        let s = rt_offers::store(&rt.db, &job.run.id, &job.task.id, &now, cand, &grounded, &[], rt.cfg.run.expiring_hours)
            .await
            .map_err(|e| e.to_string())?;
        stored.push(json!({ "offer_id": s.offer_id, "offer_key": s.offer_key, "grade": s.grade }));
    }

    let clue_st = match outcome {
        "found" => clue_status::RESOLVED,
        "nothing" => clue_status::DISMISSED,
        _ => clue_status::DEFERRED,
    };
    let _ = events::clue_set_status(&rt.db, clue_id, clue_st, args["summary"].as_str(), None, None).await;

    let status = if !stored.is_empty() {
        task_status::COMPLETED_WITH_OFFERS
    } else if outcome == "nothing" {
        task_status::COMPLETED_WITHOUT_OFFERS
    } else {
        task_status::PARTIAL
    };

    Ok(SubmitOutcome::Accepted {
        status: status.into(),
        reason: args["summary"].as_str().map(str::to_string),
        result: json!({ "clue_id": clue_id, "outcome": outcome, "stored_offers": stored, "summary": args["summary"] }),
        acceptance: json!({ "accepted": true, "offers_stored": stored.len() }),
    })
}

async fn submit_verification(rt: &Runtime, job: &Job, args: Value) -> Result<SubmitOutcome, String> {
    let offer_key = args["offer_key"].as_str().unwrap().trim();
    let offer = offers::offer_by_key(&rt.db, offer_key)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("offer {offer_key} not found"))?;
    let domains = job.source.as_ref().map(|s| s.official_domains.0.clone()).unwrap_or_default();
    let now = rt.now_sql();

    let ev_items = args["evidence"].as_array().ok_or("evidence must be an array")?;
    for item in ev_items {
        let eid = item["evidence_id"].as_str().unwrap().trim();
        let ev = evidence::get(&rt.db, eid).await.map_err(|e| e.to_string())?.ok_or_else(|| format!("evidence {eid} not found"))?;
        if ev.run_id.as_deref() != Some(job.run.id.as_str()) {
            return Ok(SubmitOutcome::Revise(format!("evidence {eid} does not belong to this run")));
        }
        let (official, basis) = grading::official_basis(&rt.db, &ev, &domains).await.map_err(|e| e.to_string())?;
        let claims: Vec<FieldClaim> = item
            .get("claims")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|c| {
                        Some(FieldClaim {
                            field: c.get("field")?.as_str()?.to_string(),
                            value: c.get("value")?.as_str()?.to_string(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let cites: Vec<String> = item
            .get("cites")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default();
        let supports: Vec<String> = item
            .get("supports")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default();
        let conflicts: Vec<String> = item
            .get("conflicts")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default();
        let is_reprint_of = item.get("is_reprint_of").and_then(Value::as_str);
        let note_owned = match (item.get("note").and_then(Value::as_str), is_reprint_of) {
            (Some(n), Some(orig)) => Some(format!("{n} (reprint of {orig})")),
            (Some(n), None) => Some(n.to_string()),
            (None, Some(orig)) => Some(format!("reprint of {orig}")),
            (None, None) => None,
        };

        let _ = offers::offer_link_evidence(
            &rt.db,
            &NewOfferEvidence {
                offer_id: &offer.id,
                evidence_id: eid,
                role: role::VERIFICATION,
                is_official: official,
                official_basis: basis.as_deref(),
                independence_group: None,
                is_independent: false,
                consistency: if conflicts.is_empty() { consistency::CONSISTENT } else { consistency::CONFLICT },
                participates: true,
                supports: &supports,
                conflicts: &conflicts,
                cites: &cites,
                field_claims: &claims,
                verified_at: Some(&now),
                verified_by_task: Some(&job.task.id),
                note: note_owned.as_deref(),
                added_run_id: &job.run.id,
            },
        )
        .await
        .map_err(|e| e.to_string())?;
    }

    let fresh_offer = offers::offer_get(&rt.db, &offer.id).await.map_err(|e| e.to_string())?.unwrap_or(offer);
    let assessment = grading::assess(&rt.db, &fresh_offer, &domains, &job.run.id, rt.cfg.run.expiring_hours)
        .await
        .map_err(|e| e.to_string())?;

    let _ = events::publish(
        &rt.db,
        &NewEvent {
            id: &new_id("evt"),
            kind: event_kind::VERIFICATION_COMPLETED,
            run_id: &job.run.id,
            sender_task_id: Some(&job.task.id),
            target_task_id: None,
            topic: Some(&format!("offer:{offer_key}")),
            ref_type: Some("offer"),
            ref_id: Some(offer_key),
            root_task_id: Some(&job.task.root_task_id),
            idempotency_key: &format!("vdone:{}:{}", job.task.id, offer_key),
            payload: &json!({ "offer_key": offer_key, "grade": assessment.grade, "verification_status": assessment.verification_status }),
        },
    )
    .await;

    Ok(SubmitOutcome::Accepted {
        status: task_status::COMPLETED_WITH_OFFERS.into(),
        reason: args["conclusion"].as_str().map(str::to_string),
        result: json!({
            "offer_key": offer_key,
            "grade": assessment.grade,
            "verification_status": assessment.verification_status,
            "conclusion": args["conclusion"],
        }),
        acceptance: json!({ "accepted": true, "grade": assessment.grade }),
    })
}

async fn submit_recheck(rt: &Runtime, job: &Job, args: Value) -> Result<SubmitOutcome, String> {
    let offer_key = args["offer_key"].as_str().unwrap().trim();
    let offer = offers::offer_by_key(&rt.db, offer_key)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("offer {offer_key} not found"))?;
    let activity = args["activity"].as_str().unwrap();
    let now = rt.now_sql();

    let ids: Vec<String> = args["evidence_ids"].as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
    let _ = rt_offers::share(&rt.db, &job.run.id, &job.task.id, &offer, &ids, args["note"].as_str(), &[], rt.cfg.run.expiring_hours)
        .await
        .map_err(|e| e.to_string())?;

    if activity == "ended" {
        let _ = offers::offer_set_activity(&rt.db, &offer.id, activity_status::ENDED).await;
    } else if activity == "active" {
        let _ = offers::offer_set_activity(&rt.db, &offer.id, activity_status::ACTIVE).await;
    } else if activity == "changed" {
        let (mut candidates, errs) = rt_offers::parse_candidates(args.get("candidates"));
        if !errs.is_empty() {
            return Ok(SubmitOutcome::Revise(errs.join("；")));
        }
        for cand in &mut candidates {
            let g = match rt_offers::ground(&rt.db, &job.run.id, cand, &[]).await.map_err(|e| e.to_string())? {
                Ok(g) => g,
                Err(e) => return Ok(SubmitOutcome::Revise(e)),
            };
            let _ = rt_offers::store(&rt.db, &job.run.id, &job.task.id, &now, cand, &g, &[], rt.cfg.run.expiring_hours)
                .await
                .map_err(|e| e.to_string())?;
        }
    }

    Ok(SubmitOutcome::Accepted {
        status: task_status::COMPLETED_WITH_OFFERS.into(),
        reason: args["note"].as_str().map(str::to_string),
        result: json!({ "offer_key": offer_key, "activity": activity, "note": args["note"] }),
        acceptance: json!({ "accepted": true, "activity": activity }),
    })
}

async fn submit_review(rt: &Runtime, job: &Job, args: Value) -> Result<SubmitOutcome, String> {
    let mut spawned = Vec::new();
    if let Some(rechecks) = args.get("rechecks").and_then(Value::as_array) {
        for r in rechecks.iter().take(5) {
            if let (Some(ok), Some(reason)) = (r.get("offer_key").and_then(Value::as_str), r.get("reason").and_then(Value::as_str)) {
                if let Ok(SpawnOutcome::Created(tid)) = try_spawn_derived(rt, job, task_kind::RECHECK, ok, None, Some(ok), &format!("复查 {ok}: {reason}"), pool::RESERVE).await {
                    spawned.push(tid);
                }
            }
        }
    }
    Ok(SubmitOutcome::Accepted {
        status: task_status::COMPLETED_WITHOUT_OFFERS.into(),
        reason: args["summary"].as_str().map(str::to_string),
        result: json!({ "summary": args["summary"], "findings": args["findings"], "rechecks_spawned": spawned }),
        acceptance: json!({ "accepted": true, "rechecks_spawned": spawned.len(), "ts": clock::fmt_sql(&clock::now()) }),
    })
}
