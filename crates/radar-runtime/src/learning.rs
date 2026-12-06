//! Strategy memory and bounded L2/L3 self-correction of source configuration
//! (design doc 02 §9).

use anyhow::{anyhow, Result};
use radar_core::clock;
use radar_core::ids::new_id;
use radar_db::models::SourceRow;
use radar_db::repo::learning::{self, change_status, NewStrategy};
use radar_db::repo::sources;
use serde_json::{json, Value};

use crate::context::Runtime;

/// Tests an L2 proposal with a bounded check and applies it on success; L3
/// proposals stay `proposal` for human review.
pub async fn maybe_test_and_apply(rt: &Runtime, change_id: &str) -> Result<String> {
    let chg = learning::change_get(&rt.db, change_id).await?.ok_or_else(|| anyhow!("change {change_id} not found"))?;
    if chg.target_type != "source" {
        return Ok("kept as proposal".into());
    }
    let is_l2 = matches!(chg.field.as_str(), "target_url" | "strategies" | "monitor_scope");
    if !is_l2 {
        return Ok("L3 proposal waiting for admin approval".into());
    }

    learning::change_set_status(&rt.db, change_id, change_status::TESTING, None, None, None).await?;
    let patch: Value = match chg.field.as_str() {
        "target_url" => {
            let url = chg.new_value.trim();
            match rt.services.http.get(url, &radar_tools::net::RequestOptions::default(), &tokio_util::sync::CancellationToken::new()).await {
                Ok(resp) if !resp.text().trim().is_empty() => {
                    json!({ "target_url": url })
                }
                Ok(_) => {
                    learning::change_set_status(&rt.db, change_id, change_status::REJECTED, Some("test fetch returned empty body"), None, Some("program")).await?;
                    return Ok("rejected: empty body".into());
                }
                Err(e) => {
                    let msg = format!("test fetch failed: {e}");
                    learning::change_set_status(&rt.db, change_id, change_status::REJECTED, Some(&msg), None, Some("program")).await?;
                    return Ok(msg);
                }
            }
        }
        "strategies" => {
            let parsed: Value = match serde_json::from_str::<Value>(&chg.new_value) {
                Ok(v) if v.is_array() => v,
                _ => {
                    learning::change_set_status(&rt.db, change_id, change_status::REJECTED, Some("strategies must be a JSON array"), None, Some("program")).await?;
                    return Ok("rejected: invalid JSON array".into());
                }
            };
            json!({ "strategies": parsed })
        }
        "monitor_scope" => {
            let s = chg.new_value.trim();
            if s.is_empty() {
                learning::change_set_status(&rt.db, change_id, change_status::REJECTED, Some("monitor_scope cannot be empty"), None, Some("program")).await?;
                return Ok("rejected: empty monitor_scope".into());
            }
            json!({ "monitor_scope": s })
        }
        _ => return Ok("kept as proposal".into()),
    };

    let updated = sources::update_config(&rt.db, &chg.target_id, &patch, "agent_l2", Some(&chg.reason), Some(change_id)).await?;
    learning::change_set_status(
        &rt.db,
        change_id,
        change_status::APPLIED,
        Some("bounded test passed and applied"),
        Some(updated.config_version),
        Some("program"),
    )
    .await?;
    Ok(format!("applied (config_version={})", updated.config_version))
}

/// Records a verified effective strategy for a source.
pub async fn record_source_success(rt: &Runtime, source: &SourceRow, run_id: &str, evidence_id: Option<&str>) {
    let Some(url) = source.target_url.as_deref() else { return };
    let expires = clock::fmt_sql(&(clock::now() + chrono::Duration::days(30)));
    let _ = learning::strategy_upsert(
        &rt.db,
        &NewStrategy {
            id: &new_id("str"),
            scope: "source",
            scope_id: Some(&source.id),
            kind: "entry_url",
            content: url,
            evidence: evidence_id,
            run_id: Some(run_id),
            expires_at: Some(&expires),
        },
    )
    .await;
}
