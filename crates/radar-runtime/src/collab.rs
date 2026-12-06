//! Blackboard and task-delegation tools (design doc 02 §6).
//!
//! Every tool argument is validated against its JSON schema; every clue or
//! evidence link is checked against stored evidence of this run; cycles,
//! depth limits, per-root limits and per-run limits are enforced by code.

use std::collections::{HashMap, HashSet, VecDeque};

use anyhow::Result;
use radar_core::clock;
use radar_core::ids::new_id;
use radar_db::models::TaskRow;
use radar_db::repo::events::{self, clue_status, event_kind, NewClue, NewEvent};
use radar_db::repo::learning::{self, change_status, NewConfigChange};
use radar_db::repo::offers;
use radar_db::repo::runs::{self, pool, task_kind, NewTask};
use radar_db::repo::{evidence, sources};
use serde_json::{json, Value};

use crate::context::{Job, Runtime};
use crate::identity;
use crate::offers::{flat, share};
use crate::specs::{self, tool};

#[derive(Debug)]
pub enum CollabOutcome {
    /// Normal tool reply returned to the model.
    Reply { text: String, progress: bool, note: Option<String> },
    /// The agent asked to wait for another task/offer/clue; release the worker.
    Wait { what: String, key: String, timeout_seconds: u64 },
}

pub fn is_collab_tool(name: &str) -> bool {
    matches!(
        name,
        tool::PUBLISH_CLUE
            | tool::REQUEST_TASK
            | tool::REQUEST_VERIFICATION
            | tool::QUERY_BLACKBOARD
            | tool::SHARE_EVIDENCE
            | tool::PROPOSE_CONFIG_CHANGE
            | tool::WAIT_FOR
    )
}

pub async fn execute(rt: &Runtime, job: &Job, name: &str, args: Value) -> Result<CollabOutcome, String> {
    let spec = specs::collab_specs().into_iter().find(|s| s.function.name == name).ok_or_else(|| format!("unknown collab tool {name}"))?;
    specs::validate(&spec.function.parameters, &args)?;

    match name {
        tool::PUBLISH_CLUE => publish_clue(rt, job, args).await,
        tool::REQUEST_TASK => request_task(rt, job, args).await,
        tool::REQUEST_VERIFICATION => request_verification(rt, job, args).await,
        tool::QUERY_BLACKBOARD => query_blackboard(rt, job, args).await,
        tool::SHARE_EVIDENCE => share_evidence(rt, job, args).await,
        tool::PROPOSE_CONFIG_CHANGE => propose_config_change(rt, job, args).await,
        tool::WAIT_FOR => {
            let what = args["what"].as_str().unwrap_or("task").to_string();
            let key = args["key"].as_str().unwrap_or("").trim().to_string();
            let timeout = args.get("timeout_seconds").and_then(Value::as_u64).unwrap_or(60).clamp(5, 300);
            if key.is_empty() {
                return Err("key must not be empty".into());
            }
            Ok(CollabOutcome::Wait { what, key, timeout_seconds: timeout })
        }
        _ => Err(format!("unknown collab tool {name}")),
    }
}

async fn publish_clue(rt: &Runtime, job: &Job, args: Value) -> Result<CollabOutcome, String> {
    let product = args["product"].as_str().unwrap().trim();
    let benefit = args["benefit"].as_str().unwrap().trim();
    let evidence_id = args["evidence_id"].as_str().unwrap().trim();
    let excerpt = args["trigger_excerpt"].as_str().unwrap().trim();
    let next_step = args.get("next_step").and_then(Value::as_str).map(str::trim);
    let reason = args.get("reason").and_then(Value::as_str).map(str::trim);
    let time_window = args.get("time_window").and_then(Value::as_str).map(str::trim);
    let region = args.get("region").and_then(Value::as_str).map(str::trim);

    let ev = evidence::get(&rt.db, evidence_id).await.map_err(|e| e.to_string())?.ok_or_else(|| format!("evidence {evidence_id} does not exist"))?;
    if ev.run_id.as_deref() != Some(job.run.id.as_str()) {
        return Err(format!("evidence {evidence_id} does not belong to this run"));
    }
    let needle = flat(excerpt);
    let text = evidence::text_of(&ev);
    let matched = flat(&ev.excerpt.clone().unwrap_or_default()).contains(&needle)
        || text.as_deref().map(flat).is_some_and(|t| t.contains(&needle));
    if !matched {
        return Err(format!("trigger_excerpt was not found verbatim in evidence {evidence_id}"));
    }

    let clue_key = identity::clue_key(product, benefit, time_window, region);
    let clue_id = new_id("clue");
    let inserted = events::clue_insert(
        &rt.db,
        &NewClue {
            id: &clue_id,
            clue_key: &clue_key,
            run_id: &job.run.id,
            root_task_id: &job.task.root_task_id,
            product,
            suspected_benefit: benefit,
            origin_evidence_id: evidence_id,
            trigger_excerpt: excerpt,
            proposed_next_step: next_step,
            reason,
            known_time: time_window,
            known_region: region,
            priority: 15,
            depth: job.task.depth + 1,
            task_id: &job.task.id,
        },
    )
    .await
    .map_err(|e| e.to_string())?;

    if !inserted {
        let existing = events::clue_find(&rt.db, &job.run.id, &clue_key).await.map_err(|e| e.to_string())?;
        return Ok(CollabOutcome::Reply {
            text: json!({
                "status": "duplicate",
                "clue_key": clue_key,
                "existing_clue_id": existing.as_ref().map(|c| c.id.as_str()),
                "existing_status": existing.as_ref().map(|c| c.status.as_str()),
            })
            .to_string(),
            progress: false,
            note: None,
        });
    }

    // Check if an active base task owns this product in this run.
    let target_base = find_live_product_base_task(rt, &job.run.id, product).await.map_err(|e| e.to_string())?;
    let mut outcome_note = String::new();
    let mut created_task_id: Option<String> = None;

    if let Some(base_task) = target_base {
        if base_task.id != job.task.id {
            let _ = events::clue_set_status(&rt.db, &clue_id, clue_status::ATTACHED, Some(&format!("delivered to {}", base_task.id)), Some(&base_task.id), Some(false)).await;
            let _ = events::publish(
                &rt.db,
                &NewEvent {
                    id: &new_id("evt"),
                    kind: event_kind::CLUE_DISCOVERED,
                    run_id: &job.run.id,
                    sender_task_id: Some(&job.task.id),
                    target_task_id: Some(&base_task.id),
                    topic: Some(&format!("product:{}", identity::norm_text(product))),
                    ref_type: Some("clue"),
                    ref_id: Some(&clue_id),
                    root_task_id: Some(&job.task.root_task_id),
                    idempotency_key: &format!("clue:{clue_id}:deliver"),
                    payload: &json!({
                        "clue_id": clue_id,
                        "clue_key": clue_key,
                        "product": product,
                        "benefit": benefit,
                        "evidence_id": evidence_id,
                        "trigger_excerpt": excerpt,
                    }),
                },
            )
            .await;
            outcome_note = format!("attached to active base task {}", base_task.id);
            rt.bus.notify("task", Some(&job.run.id));
            return Ok(CollabOutcome::Reply {
                text: json!({ "status": "attached", "clue_id": clue_id, "clue_key": clue_key, "target_task_id": base_task.id, "note": outcome_note }).to_string(),
                progress: true,
                note: Some(format!("published clue {clue_key}")),
            });
        }
    }

    // Otherwise try to spawn an Explore task for the clue.
    match try_spawn_derived(rt, job, task_kind::EXPLORE, &clue_key, Some(&clue_key), None, &format!("探索 {product}: {benefit}"), pool::EXPLORE).await {
        Ok(SpawnOutcome::Created(tid)) => {
            let _ = events::clue_set_status(&rt.db, &clue_id, clue_status::TASK_CREATED, None, Some(&tid), Some(true)).await;
            let _ = events::publish(
                &rt.db,
                &NewEvent {
                    id: &new_id("evt"),
                    kind: event_kind::CLUE_DISCOVERED,
                    run_id: &job.run.id,
                    sender_task_id: Some(&job.task.id),
                    target_task_id: Some(&tid),
                    topic: Some(&format!("product:{}", identity::norm_text(product))),
                    ref_type: Some("clue"),
                    ref_id: Some(&clue_id),
                    root_task_id: Some(&job.task.root_task_id),
                    idempotency_key: &format!("clue:{clue_id}:spawn"),
                    payload: &json!({ "clue_id": clue_id, "clue_key": clue_key, "product": product, "benefit": benefit, "evidence_id": evidence_id }),
                },
            )
            .await;
            created_task_id = Some(tid);
            outcome_note = "explore task created".into();
        }
        Ok(SpawnOutcome::Attached(tid)) => {
            let _ = events::clue_set_status(&rt.db, &clue_id, clue_status::ATTACHED, None, Some(&tid), Some(false)).await;
            outcome_note = format!("attached to existing explore task {tid}");
        }
        Ok(SpawnOutcome::Rejected(reason)) => {
            let _ = events::clue_set_status(&rt.db, &clue_id, clue_status::DEFERRED, Some(&reason), None, Some(false)).await;
            outcome_note = format!("clue saved as deferred: {reason}");
        }
        Err(e) => {
            outcome_note = format!("clue saved open: {e}");
        }
    }

    Ok(CollabOutcome::Reply {
        text: json!({
            "status": if created_task_id.is_some() { "task_created" } else { "recorded" },
            "clue_id": clue_id,
            "clue_key": clue_key,
            "task_id": created_task_id,
            "note": outcome_note,
        })
        .to_string(),
        progress: true,
        note: Some(format!("published clue {clue_key}")),
    })
}

async fn find_live_product_base_task(rt: &Runtime, run_id: &str, product: &str) -> Result<Option<TaskRow>> {
    let norm_p = identity::norm_text(product);
    if norm_p.is_empty() {
        return Ok(None);
    }
    let live = runs::tasks_list(&rt.db, run_id, Some(task_kind::SOURCE_BASE), Some(false)).await?;
    for t in live {
        if let Some(sid) = &t.source_id {
            if let Some(src) = sources::get(&rt.db, sid).await? {
                if src.product.as_deref().map(identity::norm_text).as_deref() == Some(norm_p.as_str()) {
                    return Ok(Some(t));
                }
            }
        }
    }
    Ok(None)
}

async fn request_task(rt: &Runtime, job: &Job, args: Value) -> Result<CollabOutcome, String> {
    let kind_arg = args["kind"].as_str().unwrap();
    let target = args["target"].as_str().unwrap().trim();
    let reason = args["reason"].as_str().unwrap().trim();
    if target.is_empty() {
        return Err("target must not be empty".into());
    }
    let (kind, pool_name, clue_key, offer_key, label) = if kind_arg == "verify" {
        let key = args.get("offer_key").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).unwrap_or(target);
        (task_kind::VERIFY, pool::RESERVE, None, Some(key.to_string()), format!("验证 {key}"))
    } else {
        let key = identity::clue_key(
            args.get("product").and_then(Value::as_str).unwrap_or(target),
            args.get("benefit").and_then(Value::as_str).unwrap_or(reason),
            None,
            None,
        );
        (task_kind::EXPLORE, pool::EXPLORE, Some(key.clone()), None, format!("探索 {target}"))
    };
    let target_key = offer_key.as_deref().or(clue_key.as_deref()).unwrap_or(target);

    match try_spawn_derived(rt, job, kind, target_key, clue_key.as_deref(), offer_key.as_deref(), &label, pool_name).await.map_err(|e| e.to_string())? {
        SpawnOutcome::Created(tid) => Ok(CollabOutcome::Reply {
            text: json!({ "status": "created", "task_id": tid, "kind": kind, "target_key": target_key }).to_string(),
            progress: true,
            note: Some(format!("delegated {kind} {target_key}")),
        }),
        SpawnOutcome::Attached(tid) => {
            let topic_str = offer_key.as_deref().map(|k| format!("offer:{k}"));
            let _ = events::publish(
                &rt.db,
                &NewEvent {
                    id: &new_id("evt"),
                    kind: event_kind::TASK_DELEGATED,
                    run_id: &job.run.id,
                    sender_task_id: Some(&job.task.id),
                    target_task_id: Some(&tid),
                    topic: topic_str.as_deref(),
                    ref_type: Some("task"),
                    ref_id: Some(&tid),
                    root_task_id: Some(&job.task.root_task_id),
                    idempotency_key: &format!("attach:{}:{}:{}", job.task.id, tid, target_key),
                    payload: &json!({ "reason": reason, "from_task": job.task.id }),
                },
            )
            .await;
            Ok(CollabOutcome::Reply {
                text: json!({ "status": "attached", "task_id": tid, "kind": kind, "target_key": target_key }).to_string(),
                progress: false,
                note: None,
            })
        }
        SpawnOutcome::Rejected(why) => Ok(CollabOutcome::Reply {
            text: json!({ "status": "rejected", "reason": why }).to_string(),
            progress: false,
            note: None,
        }),
    }
}

async fn request_verification(rt: &Runtime, job: &Job, args: Value) -> Result<CollabOutcome, String> {
    let offer_key = args["offer_key"].as_str().unwrap().trim();
    let offer = offers::offer_by_key(&rt.db, offer_key).await.map_err(|e| e.to_string())?.ok_or_else(|| format!("offer {offer_key} not found"))?;
    let ids: Vec<String> = args
        .get("evidence_ids")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default();
    let domains = job.source.as_ref().map(|s| s.official_domains.0.clone()).unwrap_or_default();
    let (linked, _, _) = if ids.is_empty() {
        (0, 0, Vec::new())
    } else {
        share(&rt.db, &job.run.id, &job.task.id, &offer, &ids, Some("requested verification"), &domains, rt.cfg.run.expiring_hours)
            .await
            .map_err(|e| e.to_string())?
    };

    match try_spawn_derived(rt, job, task_kind::VERIFY, offer_key, None, Some(offer_key), &format!("验证 {}", offer.product), pool::RESERVE)
        .await
        .map_err(|e| e.to_string())?
    {
        SpawnOutcome::Created(tid) => {
            let _ = events::publish(
                &rt.db,
                &NewEvent {
                    id: &new_id("evt"),
                    kind: event_kind::VERIFICATION_REQUESTED,
                    run_id: &job.run.id,
                    sender_task_id: Some(&job.task.id),
                    target_task_id: Some(&tid),
                    topic: Some(&format!("offer:{offer_key}")),
                    ref_type: Some("offer"),
                    ref_id: Some(offer_key),
                    root_task_id: Some(&job.task.root_task_id),
                    idempotency_key: &format!("vreq:{}:{}:{}", job.task.id, tid, offer_key),
                    payload: &json!({ "offer_key": offer_key, "linked_evidence": linked }),
                },
            )
            .await;
            Ok(CollabOutcome::Reply {
                text: json!({ "status": "created", "task_id": tid, "offer_key": offer_key, "linked_evidence": linked }).to_string(),
                progress: true,
                note: Some(format!("requested verification for {offer_key}")),
            })
        }
        SpawnOutcome::Attached(tid) => Ok(CollabOutcome::Reply {
            text: json!({ "status": "attached", "task_id": tid, "offer_key": offer_key, "linked_evidence": linked }).to_string(),
            progress: linked > 0,
            note: None,
        }),
        SpawnOutcome::Rejected(why) => Ok(CollabOutcome::Reply {
            text: json!({ "status": "rejected", "reason": why, "linked_evidence": linked }).to_string(),
            progress: linked > 0,
            note: None,
        }),
    }
}

async fn query_blackboard(rt: &Runtime, job: &Job, args: Value) -> Result<CollabOutcome, String> {
    let product = args.get("product").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    let offer_key = args.get("offer_key").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    let clue_key = args.get("clue_key").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    let limit = args.get("limit").and_then(Value::as_i64).unwrap_or(10).clamp(1, 50) as usize;

    let clues_all = events::clues_run(&rt.db, &job.run.id, None).await.map_err(|e| e.to_string())?;
    let clues: Vec<Value> = clues_all
        .into_iter()
        .filter(|c| {
            clue_key.is_none_or(|k| c.clue_key == k)
                && product.is_none_or(|p| identity::norm_text(&c.product) == identity::norm_text(p))
        })
        .take(limit)
        .map(|c| json!({ "id": c.id, "clue_key": c.clue_key, "product": c.product, "benefit": c.suspected_benefit, "status": c.status, "task_id": c.task_id }))
        .collect();

    let mut offer_items = Vec::new();
    if let Some(ok) = offer_key {
        if let Some(o) = offers::offer_by_key(&rt.db, ok).await.map_err(|e| e.to_string())? {
            offer_items.push(json!({ "offer_key": o.offer_key, "product": o.product, "grade": o.grade, "verification_status": o.verification_status, "activity_status": o.activity_status, "title": o.data.title }));
        }
    } else if let Some(p) = product {
        for o in offers::offers_by_product(&rt.db, p).await.map_err(|e| e.to_string())?.into_iter().take(limit) {
            offer_items.push(json!({ "offer_key": o.offer_key, "product": o.product, "grade": o.grade, "verification_status": o.verification_status, "activity_status": o.activity_status, "title": o.data.title }));
        }
    }

    let topic_evts = if let Some(ok) = offer_key {
        events::topic(&rt.db, &job.run.id, &format!("offer:{ok}"), limit as i64).await.map_err(|e| e.to_string())?
    } else if let Some(p) = product {
        events::topic(&rt.db, &job.run.id, &format!("product:{}", identity::norm_text(p)), limit as i64).await.map_err(|e| e.to_string())?
    } else {
        Vec::new()
    };
    let events: Vec<Value> = topic_evts.into_iter().map(|e| json!({ "kind": e.kind, "sender": e.sender_task_id, "ref_id": e.ref_id, "at": e.created_at })).collect();

    Ok(CollabOutcome::Reply {
        text: json!({ "clues": clues, "offers": offer_items, "events": events }).to_string(),
        progress: false,
        note: None,
    })
}

async fn share_evidence(rt: &Runtime, job: &Job, args: Value) -> Result<CollabOutcome, String> {
    let offer_key = args["offer_key"].as_str().unwrap().trim();
    let offer = offers::offer_by_key(&rt.db, offer_key).await.map_err(|e| e.to_string())?.ok_or_else(|| format!("offer {offer_key} not found"))?;
    let note = args.get("note").and_then(Value::as_str);
    let ids: Vec<String> = args["evidence_ids"].as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
    let domains = job.source.as_ref().map(|s| s.official_domains.0.clone()).unwrap_or_default();
    let (linked_count, _, missing) = share(&rt.db, &job.run.id, &job.task.id, &offer, &ids, note, &domains, rt.cfg.run.expiring_hours)
        .await
        .map_err(|e| e.to_string())?;
    if !missing.is_empty() {
        return Err(format!("evidence not found: {}", missing.join(", ")));
    }
    if linked_count > 0 {
        let _ = events::publish(
            &rt.db,
            &NewEvent {
                id: &new_id("evt"),
                kind: event_kind::EVIDENCE_FOUND,
                run_id: &job.run.id,
                sender_task_id: Some(&job.task.id),
                target_task_id: None,
                topic: Some(&format!("offer:{offer_key}")),
                ref_type: Some("offer"),
                ref_id: Some(offer_key),
                root_task_id: Some(&job.task.root_task_id),
                idempotency_key: &format!("share:{}:{}:{}", job.task.id, offer_key, ids.join(",")),
                payload: &json!({ "offer_key": offer_key, "evidence_ids": ids, "note": note }),
            },
        )
        .await;
    }
    Ok(CollabOutcome::Reply {
        text: json!({ "status": "ok", "offer_key": offer_key, "linked": linked_count }).to_string(),
        progress: linked_count > 0,
        note: (linked_count > 0).then(|| format!("shared {linked_count} evidence to {offer_key}")),
    })
}

async fn propose_config_change(rt: &Runtime, job: &Job, args: Value) -> Result<CollabOutcome, String> {
    let source_id = args["source_id"].as_str().unwrap().trim();
    let field = args["field"].as_str().unwrap().trim();
    let new_value = args["new_value"].as_str().unwrap().trim();
    let reason = args["reason"].as_str().unwrap().trim();
    let ev_id = args.get("evidence_id").and_then(Value::as_str);

    let allowed_l2_l3 = ["target_url", "strategies", "monitor_scope", "adapter", "check_interval_hours", "priority"];
    let forbidden_pattern = field == "other" || new_value.contains("LLM_") || new_value.contains("SMTP_") || new_value.contains("ADMIN_") || new_value.contains("MAX_");
    if !allowed_l2_l3.contains(&field) || forbidden_pattern {
        let id = new_id("chg");
        let _ = learning::change_insert(
            &rt.db,
            &NewConfigChange {
                id: &id,
                target_type: "source",
                target_id: source_id,
                field,
                old_value: None,
                new_value,
                reason,
                status: change_status::REJECTED,
                evidence: ev_id,
                proposed_by: &job.task.id,
                run_id: Some(&job.run.id),
            },
        )
        .await;
        return Err(format!("L4 or forbidden config field '{field}' cannot be modified by agents (recorded as rejected)"));
    }

    let src = sources::get(&rt.db, source_id).await.map_err(|e| e.to_string())?.ok_or_else(|| format!("source {source_id} not found"))?;
    let old_value: Option<String> = match field {
        "target_url" => src.target_url.clone(),
        "strategies" => Some(serde_json::to_string(&src.strategies.0).unwrap_or_default()),
        "monitor_scope" => src.monitor_scope.clone(),
        "adapter" => Some(src.adapter.clone()),
        "check_interval_hours" => Some(src.check_interval_hours.to_string()),
        "priority" => Some(src.priority.clone()),
        _ => None,
    };

    let id = new_id("chg");
    learning::change_insert(
        &rt.db,
        &NewConfigChange {
            id: &id,
            target_type: "source",
            target_id: source_id,
            field,
            old_value: old_value.as_deref(),
            new_value,
            reason,
            status: change_status::PROPOSAL,
            evidence: ev_id,
            proposed_by: &job.task.id,
            run_id: Some(&job.run.id),
        },
    )
    .await
    .map_err(|e| e.to_string())?;

    // L2 changes (`target_url`, `strategies`, `monitor_scope`) can be bounded-tested immediately if `learning` supports it.
    let outcome = crate::learning::maybe_test_and_apply(rt, &id).await.unwrap_or_else(|e| format!("kept as proposal: {e}"));

    Ok(CollabOutcome::Reply {
        text: json!({ "status": "recorded", "change_id": id, "field": field, "outcome": outcome }).to_string(),
        progress: true,
        note: Some(format!("proposed {field} change for {source_id}")),
    })
}

pub enum SpawnOutcome {
    Created(String),
    Attached(String),
    Rejected(String),
}

/// Checks depth, per-root limit, per-run limit, delegation cycles, dedup and
/// budget pool before inserting a derived task.
pub async fn try_spawn_derived(
    rt: &Runtime,
    parent: &Job,
    kind: &str,
    target_key: &str,
    clue_key: Option<&str>,
    offer_key: Option<&str>,
    label: &str,
    pool_name: &str,
) -> Result<SpawnOutcome> {
    let l = rt.limits();
    let next_depth = parent.task.depth + 1;
    if next_depth > l.max_exploration_depth as i64 {
        let msg = format!("exploration depth {} exceeds limit {}", next_depth, l.max_exploration_depth);
        record_rejected(rt, parent, kind, target_key, "max_depth", &msg).await;
        return Ok(SpawnOutcome::Rejected(msg));
    }

    // Dedup: if a live task already owns `(kind, target_key)`, attach to it.
    if let Some(existing) = runs::task_live_for_target(&rt.db, &parent.run.id, kind, target_key).await? {
        return Ok(SpawnOutcome::Attached(existing.id));
    }

    // Cycle check 1: ancestor chain.
    if has_ancestor_target(rt, &parent.task, target_key).await? {
        let msg = format!("delegation_cycle: {target_key} is already in ancestor chain");
        record_rejected(rt, parent, kind, target_key, "delegation_cycle", &msg).await;
        return Ok(SpawnOutcome::Rejected(msg));
    }

    // Cycle check 2: global delegation edge graph in this run.
    let from_key = parent.task.target_key.as_str();
    if from_key == target_key || delegation_creates_cycle(rt, &parent.run.id, from_key, target_key).await? {
        let msg = format!("delegation_cycle: {from_key} -> {target_key} forms a cycle");
        record_rejected(rt, parent, kind, target_key, "delegation_cycle", &msg).await;
        return Ok(SpawnOutcome::Rejected(msg));
    }

    // Per-root & per-run derived limits.
    let all_tasks = runs::tasks_list(&rt.db, &parent.run.id, None, None).await?;
    let derived_run = all_tasks.iter().filter(|t| t.kind != task_kind::SOURCE_BASE).count();
    if derived_run >= l.max_derived_tasks_per_run as usize {
        let msg = format!("run derived task limit {} reached", l.max_derived_tasks_per_run);
        record_rejected(rt, parent, kind, target_key, "run_limit", &msg).await;
        return Ok(SpawnOutcome::Rejected(msg));
    }
    let derived_root = all_tasks.iter().filter(|t| t.root_task_id == parent.task.root_task_id && t.id != parent.task.root_task_id).count();
    if derived_root >= l.max_derived_tasks_per_root as usize {
        let msg = format!("root derived task limit {} reached", l.max_derived_tasks_per_root);
        record_rejected(rt, parent, kind, target_key, "root_limit", &msg).await;
        return Ok(SpawnOutcome::Rejected(msg));
    }

    if parent.pools.remaining(pool_name) <= 0 {
        let msg = format!("budget pool '{pool_name}' exhausted");
        record_rejected(rt, parent, kind, target_key, "budget_exhausted", &msg).await;
        return Ok(SpawnOutcome::Rejected(msg));
    }

    let tid = new_id("task");
    let deadline_sql = clock::fmt_sql(&parent.deadline);
    let inserted = runs::task_insert(
        &rt.db,
        &NewTask {
            id: &tid,
            run_id: &parent.run.id,
            kind,
            root_task_id: &parent.task.root_task_id,
            parent_task_id: Some(&parent.task.id),
            depth: next_depth,
            source_id: None,
            source_config_version: None,
            clue_key,
            offer_key,
            target_key,
            label,
            priority: 15,
            pool: pool_name,
            not_before: None,
            deadline_at: parent.run.collect_deadline.as_deref().or(Some(&deadline_sql)),
        },
    )
    .await?;

    if !inserted {
        if let Some(existing) = runs::task_live_for_target(&rt.db, &parent.run.id, kind, target_key).await? {
            return Ok(SpawnOutcome::Attached(existing.id));
        }
    }

    let _ = events::publish(
        &rt.db,
        &NewEvent {
            id: &new_id("evt"),
            kind: event_kind::TASK_DELEGATED,
            run_id: &parent.run.id,
            sender_task_id: Some(&parent.task.id),
            target_task_id: Some(&tid),
            topic: None,
            ref_type: Some("task"),
            ref_id: Some(&tid),
            root_task_id: Some(&parent.task.root_task_id),
            idempotency_key: &format!("deleg:{}:{}", parent.task.id, tid),
            payload: &json!({ "from_key": from_key, "to_key": target_key, "kind": kind }),
        },
    )
    .await;
    rt.bus.notify("task", Some(&parent.run.id));
    Ok(SpawnOutcome::Created(tid))
}

async fn has_ancestor_target(rt: &Runtime, task: &TaskRow, target_key: &str) -> Result<bool> {
    if task.target_key == target_key || task.clue_key.as_deref() == Some(target_key) || task.offer_key.as_deref() == Some(target_key) {
        return Ok(true);
    }
    let mut cur = task.parent_task_id.clone();
    let mut seen = HashSet::new();
    while let Some(pid) = cur {
        if !seen.insert(pid.clone()) {
            break;
        }
        let Some(p) = runs::task_get(&rt.db, &pid).await? else { break };
        if p.target_key == target_key || p.clue_key.as_deref() == Some(target_key) || p.offer_key.as_deref() == Some(target_key) {
            return Ok(true);
        }
        cur = p.parent_task_id;
    }
    Ok(false)
}

async fn delegation_creates_cycle(rt: &Runtime, run_id: &str, from_key: &str, to_key: &str) -> Result<bool> {
    let evts = events::events_run(&rt.db, run_id, 500).await?;
    let mut adj: HashMap<String, Vec<String>> = HashMap::new();
    for e in evts {
        if e.kind == event_kind::TASK_DELEGATED {
            if let Ok(v) = serde_json::from_str::<Value>(&e.payload) {
                if let (Some(f), Some(t)) = (v.get("from_key").and_then(Value::as_str), v.get("to_key").and_then(Value::as_str)) {
                    adj.entry(f.to_string()).or_default().push(t.to_string());
                }
            }
        }
    }
    // Would adding `from_key -> to_key` reach `from_key` from `to_key`?
    let mut q = VecDeque::new();
    let mut visited = HashSet::new();
    q.push_back(to_key.to_string());
    while let Some(cur) = q.pop_front() {
        if cur == from_key {
            return Ok(true);
        }
        if !visited.insert(cur.clone()) {
            continue;
        }
        if let Some(nexts) = adj.get(&cur) {
            for n in nexts {
                q.push_back(n.clone());
            }
        }
    }
    Ok(false)
}

async fn record_rejected(rt: &Runtime, parent: &Job, kind: &str, target_key: &str, code: &str, reason: &str) {
    let _ = events::publish(
        &rt.db,
        &NewEvent {
            id: &new_id("evt"),
            kind: event_kind::TASK_REJECTED,
            run_id: &parent.run.id,
            sender_task_id: Some(&parent.task.id),
            target_task_id: None,
            topic: None,
            ref_type: Some("task"),
            ref_id: Some(target_key),
            root_task_id: Some(&parent.task.root_task_id),
            idempotency_key: &format!("rej:{}:{}:{}:{}", parent.task.id, kind, target_key, code),
            payload: &json!({ "kind": kind, "target_key": target_key, "code": code, "reason": reason }),
        },
    )
    .await;
}
