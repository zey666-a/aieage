//! The tool-calling loop of one task execution (design doc 02 §4, §7, §8).

use radar_core::clock;
use radar_core::ids::new_id;
use radar_db::repo::events::{self, event_kind, NewEvent};
use radar_db::repo::runs::{self, task_kind, task_status, NewRecovery};
use radar_db::repo::{learning, offers};
use radar_llm::{ChatRequest, LlmContext, LlmError, Message};
use radar_tools::error::categories;
use radar_tools::tools::{self as rtools};
use serde_json::{json, Value};

use crate::collab::{self, CollabOutcome};
use crate::context::{Job, Runtime};
use crate::prompts;
use crate::specs::{self};
use crate::submit::{self, SubmitOutcome};
use crate::supervisor::{Supervisor, Verdict};

#[derive(Debug)]
pub enum AgentOutcome {
    Finished {
        status: String,
        reason: Option<String>,
        result: Value,
        acceptance: Value,
    },
    Wait {
        what: String,
        key: String,
        timeout_seconds: u64,
    },
    Terminated(String),
    LeaseLost,
}

const WEB_TOOLS: &[&str] = &["fetch_url", "read_feed", "github_query", "web_search", "render_page", "analyze_image"];

pub async fn run_task(rt: &Runtime, job: &Job) -> AgentOutcome {
    let l = rt.limits();
    let blocked: Vec<String> = job.task.blocked_fingerprints.0.clone();
    let mut supervisor = Supervisor::new(l.max_repeat_actions, l.max_no_progress_steps, l.max_supervisor_interventions, blocked);

    let mut messages = match rt.conversations.remove(&job.task.id) {
        Some((_, (gen, msgs))) if gen == job.lease.generation || !msgs.is_empty() => {
            let mut m = msgs;
            m.push(Message::user("[系统恢复] 等待已结束或超时，请继续当前任务并最终调用 submit_* 提交。"));
            m
        }
        _ => build_initial_messages(rt, job).await,
    };

    let enabled_tools: Vec<&str> = WEB_TOOLS
        .iter()
        .copied()
        .filter(|t| match *t {
            "web_search" => rt.cfg.search.is_some(),
            "analyze_image" => rt.services.vision.is_some(),
            _ => true,
        })
        .collect();
    let mut tools = rt.registry.specs(&enabled_tools);
    tools.extend(specs::collab_specs());
    tools.push(specs::submit_spec(&job.task.kind));

    let mut seq: i64 = 0;
    let mut steps: u32 = 0;
    let mut recovering = job.task.status == task_status::RECOVERING;
    let mut recovery_attempts: u32 = 0;
    let mut last_recovery_id: Option<String> = None;

    loop {
        if job.cancel.is_cancelled() {
            return AgentOutcome::Terminated("cancelled".into());
        }
        if job.is_past_deadline() {
            return AgentOutcome::Terminated("deadline".into());
        }
        if !runs::lease_valid(&rt.db, &job.lease, &[]).await.unwrap_or(false) {
            return AgentOutcome::LeaseLost;
        }

        // Inject any pending blackboard inbox messages before the model call.
        if let Ok(inbox) = events::inbox(&rt.db, &job.task.id, 20).await {
            if !inbox.is_empty() {
                let mut lines = Vec::with_capacity(inbox.len());
                let mut ids = Vec::with_capacity(inbox.len());
                for evt in &inbox {
                    lines.push(format!("- [{}] {}", evt.kind, evt.payload));
                    ids.push(evt.id.clone());
                }
                let _ = events::mark_delivered(&rt.db, &ids).await;
                messages.push(Message::user(format!("[黑板更新]\n{}", lines.join("\n"))));
            }
        }

        if steps >= l.max_agent_steps {
            return AgentOutcome::Terminated(format!("reached max_agent_steps ({})", l.max_agent_steps));
        }

        let pool = job.pool_name();
        if !job.pools.take(pool) {
            return AgentOutcome::Terminated(format!("budget pool '{pool}' exhausted"));
        }
        let _ = rt.persist_budget(&job.run.id, &job.pools).await;

        let req = ChatRequest {
            messages: messages.clone(),
            tools: tools.clone(),
            temperature: Some(0.2),
            max_tokens: 4096,
            ..Default::default()
        };
        let llm_ctx = LlmContext {
            run_id: Some(job.run.id.clone()),
            task_id: Some(job.task.id.clone()),
            purpose: format!("agent_{}", job.task.kind),
        };

        let outcome = match rt.llm.chat(&llm_ctx, &req, &job.cancel).await {
            Ok(o) => o,
            Err(e) => {
                // Return slot if the provider never accepted the request.
                if matches!(e, LlmError::Budget(_) | LlmError::Cancelled) {
                    job.pools.release(pool);
                    let _ = rt.persist_budget(&job.run.id, &job.pools).await;
                }
                if job.cancel.is_cancelled() {
                    return AgentOutcome::Terminated("cancelled".into());
                }
                return AgentOutcome::Terminated(format!("llm error: {e}"));
            }
        };

        steps += 1;
        let tokens = outcome.response.usage.billable().unwrap_or(0) as i64;
        let delta = json!({
            "steps": 1,
            "llm_calls": outcome.attempts as i64,
            "tokens": tokens,
        });
        if !runs::task_counters_add(&rt.db, &job.lease, &delta, &delta, &rt.now_sql()).await.unwrap_or(false) {
            return AgentOutcome::LeaseLost;
        }

        let resp = outcome.response;
        let tool_calls = resp.tool_calls().to_vec();
        let content_str = resp.message.content.as_ref().and_then(|v| v.as_str()).map(str::to_string);
        messages.push(Message::assistant(content_str, tool_calls.clone()));

        if tool_calls.is_empty() {
            messages.push(Message::user("你没有调用任何工具。请调用工具继续采集，或调用本任务的 submit_* 工具提交最终结果。"));
            match supervisor.observe("no_tool_call", false, "未调用工具") {
                Verdict::Continue => continue,
                Verdict::Correct(msg) => {
                    record_intervention(rt, job, 1, "no_tool_call", &msg, steps).await;
                    messages.push(Message::user(msg));
                    continue;
                }
                Verdict::Replan { block, message } => {
                    let _ = runs::task_block_fingerprints(&rt.db, &job.lease, &block, &rt.now_sql()).await;
                    record_intervention(rt, job, 2, "no_tool_call_replan", &message, steps).await;
                    messages.push(Message::user(message));
                    continue;
                }
                Verdict::Terminate(msg) => {
                    record_intervention(rt, job, 3, "no_tool_call_terminate", &msg, steps).await;
                    return AgentOutcome::Terminated(msg);
                }
            }
        }

        for tc in tool_calls {
            if job.cancel.is_cancelled() {
                return AgentOutcome::Terminated("cancelled".into());
            }
            seq += 1;
            let name = tc.function.name.as_str();
            let args: Value = match serde_json::from_str(&tc.function.arguments) {
                Ok(v) => v,
                Err(e) => {
                    messages.push(Message::tool_result(&tc.id, json!({ "error": "invalid_json", "message": e.to_string() }).to_string()));
                    continue;
                }
            };

            if submit::is_submit_tool(name) {
                let _ = runs::task_transition(&rt.db, &job.lease, task_status::REVIEWING, &rt.now_sql()).await;
                match submit::execute(rt, job, name, args).await {
                    Ok(SubmitOutcome::Accepted { status, reason, result, acceptance }) => {
                        if let Some(src) = &job.source {
                            if task_status::is_completed(&status) {
                                crate::learning::record_source_success(rt, src, &job.run.id, None).await;
                            }
                        }
                        return AgentOutcome::Finished { status, reason, result, acceptance };
                    }
                    Ok(SubmitOutcome::Revise(msg)) => {
                        let _ = runs::task_transition(&rt.db, &job.lease, task_status::RUNNING, &rt.now_sql()).await;
                        messages.push(Message::tool_result(&tc.id, json!({ "accepted": false, "reason": msg }).to_string()));
                        if let Verdict::Terminate(tmsg) = supervisor.observe(&format!("submit_reject|{name}"), false, name) {
                            record_intervention(rt, job, 3, "submit_reject_loop", &tmsg, steps).await;
                            return AgentOutcome::Terminated(tmsg);
                        }
                        continue;
                    }
                    Err(e) => {
                        let _ = runs::task_transition(&rt.db, &job.lease, task_status::RUNNING, &rt.now_sql()).await;
                        messages.push(Message::tool_result(&tc.id, json!({ "accepted": false, "error": e }).to_string()));
                        continue;
                    }
                }
            }

            if collab::is_collab_tool(name) {
                match collab::execute(rt, job, name, args).await {
                    Ok(CollabOutcome::Wait { what, key, timeout_seconds }) => {
                        messages.push(Message::tool_result(&tc.id, json!({ "status": "waiting", "what": what, "key": key, "timeout_seconds": timeout_seconds }).to_string()));
                        rt.conversations.insert(job.task.id.clone(), (job.lease.generation, messages));
                        return AgentOutcome::Wait { what, key, timeout_seconds };
                    }
                    Ok(CollabOutcome::Reply { text, progress, note }) => {
                        messages.push(Message::tool_result(&tc.id, text));
                        if !handle_supervisor(rt, job, &mut supervisor, &format!("collab|{name}"), progress, note.as_deref().unwrap_or(name), steps, &mut messages).await {
                            return AgentOutcome::Terminated("supervisor terminated".into());
                        }
                    }
                    Err(e) => {
                        messages.push(Message::tool_result(&tc.id, json!({ "error": e }).to_string()));
                        if !handle_supervisor(rt, job, &mut supervisor, &format!("collab_err|{name}"), false, name, steps, &mut messages).await {
                            return AgentOutcome::Terminated("supervisor terminated".into());
                        }
                    }
                }
                continue;
            }

            // Web / collection tool
            let fp = rt.registry.fingerprint(name, &args);
            if supervisor.is_blocked(&fp) {
                messages.push(Message::tool_result(&tc.id, json!({ "error": "blocked_by_supervisor", "message": "该动作已被监督器屏蔽，请换一种本质不同的策略。" }).to_string()));
                if !handle_supervisor(rt, job, &mut supervisor, &fp, false, name, steps, &mut messages).await {
                    return AgentOutcome::Terminated("supervisor terminated".into());
                }
                continue;
            }

            let tctx = job.tool_ctx(seq);
            match rtools::execute(&rt.registry, name, args.clone(), &tctx, &rt.services, &job.lease).await {
                Ok(out) => {
                    if recovering && out.progress {
                        recovering = false;
                        if let Some(rid) = last_recovery_id.take() {
                            let _ = runs::recovery_finish(&rt.db, &rid, true, Some(1), out.progress_note.as_deref(), None).await;
                        }
                        let _ = runs::task_transition(&rt.db, &job.lease, task_status::RUNNING, &rt.now_sql()).await;
                        let _ = events::publish(
                            &rt.db,
                            &NewEvent {
                                id: &new_id("evt"),
                                kind: event_kind::RECOVERY_SUCCEEDED,
                                run_id: &job.run.id,
                                sender_task_id: Some(&job.task.id),
                                target_task_id: None,
                                topic: None,
                                ref_type: Some("task"),
                                ref_id: Some(&job.task.id),
                                root_task_id: Some(&job.task.root_task_id),
                                idempotency_key: &format!("rec_ok:{}:{seq}", job.task.id),
                                payload: &json!({ "tool": name, "note": out.progress_note }),
                            },
                        )
                        .await;
                    }
                    let reply = prompts::untrusted(name, &out.text);
                    messages.push(Message::tool_result(&tc.id, reply));
                    if !handle_supervisor(rt, job, &mut supervisor, &fp, out.progress, name, steps, &mut messages).await {
                        return AgentOutcome::Terminated("supervisor terminated".into());
                    }
                }
                Err(e) => {
                    if e.category == categories::LEASE_LOST {
                        return AgentOutcome::LeaseLost;
                    }
                    if e.category == categories::CANCELLED {
                        return AgentOutcome::Terminated("cancelled".into());
                    }
                    if !recovering {
                        recovering = true;
                        let _ = runs::task_transition(&rt.db, &job.lease, task_status::RECOVERING, &rt.now_sql()).await;
                    }
                    recovery_attempts += 1;
                    let rec_id = new_id("rec");
                    let _ = runs::recovery_insert(
                        &rt.db,
                        &NewRecovery {
                            id: &rec_id,
                            run_id: &job.run.id,
                            task_id: &job.task.id,
                            source_id: job.source.as_ref().map(|s| s.id.as_str()),
                            category: &e.category,
                            url: args.get("url").and_then(Value::as_str),
                            strategy: name,
                            tool: Some(name),
                            target: Some(&fp),
                        },
                    )
                    .await;
                    let _ = runs::recovery_finish(&rt.db, &rec_id, false, None, Some(&e.message), None).await;
                    last_recovery_id = Some(rec_id);

                    let err_payload = json!({
                        "error": e.category,
                        "message": e.message,
                        "remaining_budget": job.pools.remaining(pool),
                        "recovery_attempts": recovery_attempts,
                        "hint": "请不要原样重复失败的调用；请换用其他公开渠道（如 web_search / github_query / read_feed / render_page）或如实结束。"
                    });
                    messages.push(Message::tool_result(&tc.id, err_payload.to_string()));
                    if recovery_attempts >= l.max_recovery_attempts {
                        let _ = events::publish(
                            &rt.db,
                            &NewEvent {
                                id: &new_id("evt"),
                                kind: event_kind::RECOVERY_FAILED,
                                run_id: &job.run.id,
                                sender_task_id: Some(&job.task.id),
                                target_task_id: None,
                                topic: None,
                                ref_type: Some("task"),
                                ref_id: Some(&job.task.id),
                                root_task_id: Some(&job.task.root_task_id),
                                idempotency_key: &format!("rec_fail:{}", job.task.id),
                                payload: &json!({ "attempts": recovery_attempts }),
                            },
                        )
                        .await;
                        return AgentOutcome::Finished {
                            status: task_status::FAILED.into(),
                            reason: Some(format!("recovery attempts exhausted ({recovery_attempts}): {}", e.category)),
                            result: json!({ "error": e.category, "message": e.message }),
                            acceptance: json!({ "accepted": true, "recovery_exhausted": true }),
                        };
                    }
                    if !handle_supervisor(rt, job, &mut supervisor, &fp, false, name, steps, &mut messages).await {
                        return AgentOutcome::Terminated("supervisor terminated".into());
                    }
                }
            }
        }
    }
}

async fn handle_supervisor(
    rt: &Runtime,
    job: &Job,
    sup: &mut Supervisor,
    fp: &str,
    progress: bool,
    what: &str,
    steps: u32,
    messages: &mut Vec<Message>,
) -> bool {
    match sup.observe(fp, progress, what) {
        Verdict::Continue => true,
        Verdict::Correct(msg) => {
            record_intervention(rt, job, 1, fp, &msg, steps).await;
            messages.push(Message::user(msg));
            true
        }
        Verdict::Replan { block, message } => {
            let _ = runs::task_block_fingerprints(&rt.db, &job.lease, &block, &rt.now_sql()).await;
            record_intervention(rt, job, 2, fp, &message, steps).await;
            messages.push(Message::user(message));
            true
        }
        Verdict::Terminate(msg) => {
            record_intervention(rt, job, 3, fp, &msg, steps).await;
            false
        }
    }
}

async fn record_intervention(rt: &Runtime, job: &Job, level: i64, evidence: &str, reason: &str, steps: u32) {
    let _ = runs::intervention_insert(&rt.db, &new_id("int"), &job.run.id, &job.task.id, level, reason, evidence, steps as i64).await;
    let _ = runs::task_counters_add(&rt.db, &job.lease, &json!({ "interventions": 1 }), &json!({ "interventions": 1 }), &rt.now_sql()).await;
}

async fn build_initial_messages(rt: &Runtime, job: &Job) -> Vec<Message> {
    let sys = prompts::system_prompt(&job.task.kind, &rt.cfg);
    let mut brief = format!(
        "## 任务简报\n- 运行 ID: {}\n- 任务 ID: {}\n- 任务类型: {}\n- 目标键: {}\n- 截止时间: {}\n- 回溯时间窗: 最近 {} 小时\n",
        job.run.id,
        job.task.id,
        job.task.kind,
        job.task.target_key,
        clock::fmt_sql(&job.deadline),
        rt.cfg.run.lookback_hours,
    );

    if let Some(src) = &job.source {
        brief.push_str(&format!(
            "- 来源 ID: {}\n- 来源名称: {}\n- 分类: {}\n- 适配器: {}\n- 目标 URL: {}\n- 关联产品: {}\n- 官方域名: {:?}\n- 监控范围: {}\n- 配置版本: {}\n",
            src.id,
            src.name,
            src.category,
            src.adapter,
            src.target_url.as_deref().unwrap_or("(无)"),
            src.product.as_deref().unwrap_or("(未知)"),
            src.official_domains.0,
            src.monitor_scope.as_deref().unwrap_or("(未指定)"),
            src.config_version,
        ));
        if let Ok(strats) = learning::strategies_for(&rt.db, "source", Some(&src.id), &rt.now_sql()).await {
            if !strats.is_empty() {
                brief.push_str("\n### 历史有效策略\n");
                for s in strats.iter().take(5) {
                    brief.push_str(&format!("- [{}] {}\n", s.kind, s.content));
                }
            }
        }
    }

    if let Some(ok) = &job.task.offer_key {
        if let Ok(Some(o)) = offers::offer_by_key(&rt.db, ok).await {
            brief.push_str(&format!(
                "\n### 已知活动字段\n- offer_key: {}\n- 产品: {}\n- 标题: {}\n- 等级: {}\n- 摘要: {}\n",
                o.offer_key, o.product, o.data.title, o.grade, o.data.summary
            ));
        }
    }
    if let Some(ck) = &job.task.clue_key {
        if let Ok(Some(c)) = events::clue_find(&rt.db, &job.run.id, ck).await {
            brief.push_str(&format!(
                "\n### 线索详情\n- clue_id: {}\n- 产品: {}\n- 疑似权益: {}\n- 触发片段: {}\n- 建议下一步: {}\n",
                c.id,
                c.product,
                c.suspected_benefit,
                c.trigger_excerpt,
                c.proposed_next_step.as_deref().unwrap_or("(无)")
            ));
        }
    }

    // Programmatic prefetch for lightweight source tasks so the model starts with real material.
    let mut msgs = vec![Message::system(sys), Message::user(brief)];
    if matches!(job.task.kind.as_str(), task_kind::SOURCE_BASE | task_kind::SOURCE_VALIDATE) {
        if let Some(src) = &job.source {
            if let Some(url) = src.target_url.as_deref() {
                let (tool_name, args) = match src.adapter.as_str() {
                    "rss" => ("read_feed", json!({ "url": url })),
                    _ => ("fetch_url", json!({ "url": url })),
                };
                let tctx = job.tool_ctx(0);
                match rtools::execute(&rt.registry, tool_name, args, &tctx, &rt.services, &job.lease).await {
                    Ok(out) => {
                        msgs.push(Message::user(format!(
                            "[程序预取 · {} 已完成]\n{}",
                            tool_name,
                            prompts::untrusted(tool_name, &out.text)
                        )));
                    }
                    Err(e) => {
                        msgs.push(Message::user(format!(
                            "[程序预取 · {} 失败]\n错误类别: {}\n说明: {}\n请根据情况选择替代路径（如 web_search / render_page / github_query）。",
                            tool_name, e.category, e.message
                        )));
                    }
                }
            }
        }
    }
    msgs
}
