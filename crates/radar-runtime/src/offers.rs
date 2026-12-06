//! Offers: from a submitted candidate to a stored, versioned activity
//! (design doc 03 §3).
//!
//! The program owns every step that decides identity and truth:
//!
//! * a candidate is rejected unless it cites evidence of this run and its
//!   trigger excerpt appears verbatim in that evidence;
//! * links that do not appear in a cited evidence are removed, a link is
//!   "official" only when its target host is an official domain;
//! * the activity key is computed from normalised identity parts; incomplete
//!   identity gives a low-confidence "pending association" that is never
//!   merged blindly;
//! * a later statement becomes a new version only when it comes from
//!   official evidence or the offer has no official evidence yet — otherwise
//!   the disagreement is recorded as a conflict on the evidence.

use radar_core::clock;
use radar_db::models::{EvidenceRow, FieldChange, FieldClaim, OfferData, OfferLink, OfferRow};
use radar_db::repo::{evidence, offers};
use radar_db::Db;
use serde_json::Value;
use url::Url;

use crate::grading::{self, consistency, KEY_FIELDS};
use crate::identity;
use crate::specs::parse_date_arg;

/// Fields whose change is a substantive change (new version).
pub const VERSIONED: &[&str] = &["amount", "unit", "models", "conditions", "eligibility", "region", "requires_card", "is_paid", "requires_real_name", "requires_tasks", "claim_method", "redemption_code", "validity_after_claim", "starts_at", "ends_at", "product_version"];

#[derive(Debug, Clone)]
pub struct Candidate {
    pub product: String,
    pub benefit_type: String,
    pub benefit_label: String,
    pub category: Option<String>,
    pub data: OfferData,
    pub trigger_excerpt: String,
    pub evidence_ids: Vec<String>,
    /// Declared by the collector as a long-standing benefit (no period).
    pub standing: bool,
}

fn req_str(v: &Value, key: &str, max: usize) -> Result<String, String> {
    let s = v.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| format!("{key} is required and must be a non-empty string"))?;
    if s.chars().count() > max {
        return Err(format!("{key} is longer than {max} characters"));
    }
    Ok(s.to_string())
}

fn opt_str(v: &Value, key: &str, max: usize) -> Result<Option<String>, String> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.trim().is_empty() => Ok(None),
        Some(Value::String(s)) if s.trim().chars().count() <= max => Ok(Some(s.trim().to_string())),
        Some(Value::String(_)) => Err(format!("{key} is longer than {max} characters")),
        Some(_) => Err(format!("{key} must be a string")),
    }
}

fn opt_bool(v: &Value, key: &str) -> Result<Option<bool>, String> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(format!("{key} must be true or false")),
    }
}

fn opt_f64(v: &Value, key: &str) -> Result<Option<f64>, String> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => Ok(n.as_f64()),
        Some(_) => Err(format!("{key} must be a number")),
    }
}

fn opt_strs(v: &Value, key: &str, max_items: usize) -> Result<Vec<String>, String> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(a)) => {
            if a.len() > max_items {
                return Err(format!("{key} lists more than {max_items} items"));
            }
            a.iter().enumerate().map(|(i, x)| x.as_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).ok_or_else(|| format!("{key}[{i}] must be a non-empty string"))).collect()
        }
        Some(_) => Err(format!("{key} must be an array of strings")),
    }
}

fn date_field(v: &Value, key: &str) -> Result<Option<String>, String> {
    let Some(raw) = v.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else { return Ok(None) };
    parse_date_arg(Some(raw)).map(Some).ok_or_else(|| format!("{key} is not a recognisable date: {raw}"))
}

/// Structural validation and coercion. Touches no database.
pub fn parse_candidate(v: &Value) -> Result<Candidate, String> {
    if !v.is_object() {
        return Err("candidate must be an object".into());
    }
    let product = req_str(v, "product", 80)?;
    let benefit_label = req_str(v, "benefit_type", 60)?;
    let benefit_type = identity::norm_benefit(&benefit_label);
    let title = req_str(v, "title", 120)?;
    let summary = req_str(v, "summary", 600)?;
    let trigger_excerpt = req_str(v, "trigger_excerpt", 300)?;
    if let Some(a) = opt_f64(v, "amount")? {
        if !a.is_finite() || a < 0.0 || a >= 1e15 {
            return Err("amount must be a finite non-negative number".into());
        }
    }
    let starts_at = date_field(v, "starts_at")?;
    let ends_at = date_field(v, "ends_at")?;
    let published_at = date_field(v, "published_at")?;
    if let (Some(s), Some(e)) = (&starts_at, &ends_at) {
        if e < s {
            return Err("ends_at is before starts_at".into());
        }
    }
    let mut links = Vec::new();
    for (i, l) in v.get("links").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]).iter().enumerate() {
        let kind = l.get("kind").and_then(Value::as_str).unwrap_or("source").to_string();
        if !matches!(kind.as_str(), "claim" | "official" | "source") {
            return Err(format!("links[{i}].kind must be claim, official or source"));
        }
        let url = req_str(l, "url", 2000).map_err(|e| format!("links[{i}].{e}"))?;
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err(format!("links[{i}].url must be an http(s) URL"));
        }
        links.push(OfferLink {
            kind,
            url,
            label: opt_str(l, "label", 120)?,
            source_id: None,
            source_name: None,
            is_official: false,
            requires_login: opt_bool(l, "requires_login")?,
            status: "unchecked".into(),
            note: None,
        });
    }
    let evidence_ids = opt_strs(v, "evidence_ids", 12)?;
    if evidence_ids.is_empty() {
        return Err("evidence_ids must cite at least one evidence".into());
    }
    Ok(Candidate {
        product,
        benefit_type,
        benefit_label,
        category: opt_str(v, "category", 60)?,
        data: OfferData {
            product_version: opt_str(v, "product_version", 80)?,
            title,
            summary,
            amount: opt_f64(v, "amount")?,
            unit: opt_str(v, "unit", 40)?,
            models: opt_strs(v, "models", 20)?,
            conditions: opt_str(v, "conditions", 600)?,
            region: opt_str(v, "region", 80)?,
            eligibility: opt_str(v, "eligibility", 300)?,
            requires_card: opt_bool(v, "requires_card")?,
            is_paid: opt_bool(v, "is_paid")?,
            requires_real_name: opt_bool(v, "requires_real_name")?,
            requires_tasks: opt_str(v, "requires_tasks", 300)?,
            claim_method: opt_str(v, "claim_method", 300)?,
            redemption_code: opt_str(v, "redemption_code", 120)?,
            validity_after_claim: opt_str(v, "validity_after_claim", 120)?,
            published_at,
            starts_at,
            ends_at,
            links,
            unknown_fields: opt_strs(v, "unknown_fields", 20)?,
        },
        trigger_excerpt,
        evidence_ids,
        standing: opt_bool(v, "standing")?.unwrap_or(false),
    })
}

pub fn parse_candidates(v: Option<&Value>) -> (Vec<Candidate>, Vec<String>) {
    let mut ok = Vec::new();
    let mut errors = Vec::new();
    for (i, c) in v.and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]).iter().enumerate() {
        match parse_candidate(c) {
            Ok(c) => ok.push(c),
            Err(e) => errors.push(format!("candidates[{i}]: {e}")),
        }
    }
    (ok, errors)
}

fn canon_url(s: &str) -> String {
    Url::parse(s).ok().map(|u| radar_tools::net::canonical_url(&u)).unwrap_or_else(|| s.trim().to_string())
}

/// Whitespace- and case-insensitive form used to locate excerpts.
pub fn flat(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

fn url_in(url: &str, ev: &EvidenceRow, text: Option<&str>) -> bool {
    let c = canon_url(url);
    let mut listed = std::iter::once(ev.url.as_str()).chain(ev.final_url.as_deref()).chain(ev.links.0.iter().map(|l| l.url.as_str())).chain(ev.images.0.iter().map(|i| i.url.as_str()));
    if listed.any(|u| canon_url(u) == c) {
        return true;
    }
    text.is_some_and(|t| t.contains(url.trim()))
}

#[derive(Debug, Default)]
pub struct Grounded {
    pub evidence: Vec<EvidenceRow>,
    /// Per cited evidence (same order): whether it is official.
    pub official: Vec<bool>,
    pub basis: Vec<Option<String>>,
    pub warnings: Vec<String>,
}

/// Checks a candidate against the evidence it cites. `Err` rejects the
/// candidate; warnings describe what the program corrected.
pub async fn ground(db: &Db, run_id: &str, c: &mut Candidate, domains: &[String]) -> anyhow::Result<std::result::Result<Grounded, String>> {
    let rows = evidence::get_many(db, &c.evidence_ids).await?;
    let by_id: std::collections::HashMap<&str, &EvidenceRow> = rows.iter().map(|r| (r.id.as_str(), r)).collect();
    let missing: Vec<&str> = c.evidence_ids.iter().map(String::as_str).filter(|id| !by_id.contains_key(*id)).collect();
    if !missing.is_empty() {
        return Ok(Err(format!("evidence not found: {}", missing.join(", "))));
    }
    if let Some(id) = c.evidence_ids.iter().find(|id| by_id[id.as_str()].run_id.as_deref() != Some(run_id)) {
        return Ok(Err(format!("evidence {id} belongs to another run")));
    }
    let mut g = Grounded::default();
    let needle = flat(&c.trigger_excerpt);
    let mut excerpt_found = false;
    for id in &c.evidence_ids {
        let ev = by_id[id.as_str()];
        let text = evidence::text_of(ev);
        let flat_text = text.as_deref().map(flat);
        excerpt_found |= flat(&ev.excerpt.clone().unwrap_or_default()).contains(&needle) || flat_text.as_deref().is_some_and(|t| t.contains(&needle));
        let (official, basis) = grading::official_basis(db, ev, domains).await?;
        g.official.push(official);
        g.basis.push(basis);
        g.evidence.push(ev.clone());
    }
    if !excerpt_found {
        return Ok(Err("trigger_excerpt does not appear verbatim in the cited evidence".into()));
    }
    // Links must come from the cited evidence; "official" only by target host.
    let mut kept = Vec::new();
    for link in &c.data.links {
        let hit = g.evidence.iter().find(|ev| url_in(&link.url, ev, evidence::text_of(ev).as_deref()));
        let Some(ev) = hit else {
            g.warnings.push(format!("link removed (not present in the cited evidence): {}", link.url));
            continue;
        };
        let mut link = link.clone();
        link.is_official = grading::host_of(&link.url).is_some_and(|h| identity::host_in_domains(&h, domains));
        if link.kind == "official" && !link.is_official {
            g.warnings.push(format!("link reclassified from official to source (target host is not an official domain): {}", link.url));
            link.kind = "source".into();
        }
        if link.kind == "claim" && link.is_official {
            // An official page that is the entry itself is the best claim link there is.
        }
        link.source_id = ev.source_id.clone();
        link.note = Some(format!("from evidence {}", ev.id));
        kept.push(link);
    }
    c.data.links = kept;
    Ok(Ok(g))
}

/// `(offer_key, identity_confidence)`.
pub fn identity(c: &Candidate) -> (String, &'static str) {
    let qualifier = [c.data.models.join(","), c.data.eligibility.clone().unwrap_or_default(), c.data.region.clone().unwrap_or_default()].join("|");
    let period = match identity::period_of(c.data.starts_at.as_deref(), c.data.published_at.as_deref()) {
        p if p != "unknown" => p,
        _ if c.standing => "standing".to_string(),
        p => p,
    };
    if c.benefit_type != "other" && period != "unknown" {
        (identity::offer_key(&c.product, &c.benefit_type, &period, &qualifier), "high")
    } else {
        // Pending association: only statements with the same title and amount
        // share it, so different activities are never merged by accident.
        (identity::offer_key(&c.product, &c.benefit_type, "pending", &format!("{qualifier}|{}|{}", identity::norm_text(&c.data.title), c.data.amount.map(|a| format!("{a}")).unwrap_or_default())), "low")
    }
}

/// Substantive differences between two statements of one activity.
pub fn diff(old: &OfferData, new: &OfferData) -> Vec<FieldChange> {
    let mut out = Vec::new();
    for f in VERSIONED {
        if let (Some(a), Some(b)) = (grading::data_value(old, f), grading::data_value(new, f)) {
            if grading::canon(f, &a) != grading::canon(f, &b) {
                out.push(FieldChange { field: f.to_string(), old: Some(a.clone()), new: Some(b.clone()) });
            }
        }
    }
    out
}

/// Overwrites one data field from its text form.
pub fn set_field(data: &mut OfferData, field: &str, value: &str) -> bool {
    let s = Some(value.to_string());
    match field {
        "product_version" => data.product_version = s,
        "amount" => data.amount = value.parse().ok(),
        "unit" => data.unit = s,
        "models" => data.models = value.split([',', '、', '|']).map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect(),
        "conditions" => data.conditions = s,
        "region" => data.region = s,
        "eligibility" => data.eligibility = s,
        "requires_card" => data.requires_card = value.parse().ok(),
        "is_paid" => data.is_paid = value.parse().ok(),
        "requires_real_name" => data.requires_real_name = value.parse().ok(),
        "requires_tasks" => data.requires_tasks = s,
        "claim_method" => data.claim_method = s,
        "redemption_code" => data.redemption_code = s,
        "validity_after_claim" => data.validity_after_claim = s,
        "starts_at" => data.starts_at = parse_date_arg(Some(value)),
        "ends_at" => data.ends_at = parse_date_arg(Some(value)),
        "published_at" => data.published_at = parse_date_arg(Some(value)),
        _ => return false,
    }
    true
}

#[derive(Debug, Clone, Default)]
pub struct Stored {
    pub offer_id: String,
    pub offer_key: String,
    pub created: bool,
    pub version: i64,
    pub changed: Vec<String>,
    pub identity_confidence: String,
    pub grade: String,
    pub warnings: Vec<String>,
}

/// Stores a grounded candidate: insert, merge (version) or record a
/// conflict, link the evidence and recompute the grade.
pub async fn store(db: &Db, run_id: &str, task_id: &str, now: &str, c: &Candidate, g: &Grounded, domains: &[String], expiring_hours: u64) -> anyhow::Result<Stored> {
    let (key, confidence) = identity(c);
    let mut out = Stored { offer_key: key.clone(), identity_confidence: confidence.to_string(), warnings: g.warnings.clone(), ..Default::default() };
    let existing = offers::offer_by_key(db, &key).await?;
    let offer_id = match existing {
        None => {
            let id = radar_core::ids::new_id("offer");
            offers::offer_insert(
                db,
                &offers::NewOffer {
                    id: &id,
                    offer_key: &key,
                    identity_confidence: confidence,
                    product: &c.product,
                    benefit_type: &c.benefit_type,
                    category: c.category.as_deref(),
                    data: &c.data,
                    grade: grading::grade::C,
                    grade_reason: Some("尚未评估"),
                    verification_status: offers::verification_status::UNVERIFIED,
                    activity_status: grading::activity_status(c.data.ends_at.as_deref(), &clock::now(), expiring_hours),
                    first_seen_run_id: run_id,
                    first_seen_at: now,
                },
            )
            .await?;
            offers::offer_set_flags(db, &id, true, false, false, &[]).await?;
            out.created = true;
            out.version = 1;
            id
        }
        Some(o) => {
            offers::offer_mark_seen(db, &o.id, run_id, now).await?;
            let official_before = offers::offer_evidence_summary(db, &[o.id.clone()]).await?.first().map(|s| s.3).unwrap_or(0);
            let new_is_official = g.official.iter().any(|o| *o);
            let changes = diff(&o.data.0, &c.data);
            let mut merged = o.data.0.clone();
            let added_links: Vec<OfferLink> = c.data.links.iter().filter(|l| !merged.links.iter().any(|m| m.kind == l.kind && canon_url(&m.url) == canon_url(&l.url))).cloned().collect();
            let links_added = added_links.len();
            if !changes.is_empty() {
                if new_is_official || official_before == 0 {
                    for ch in &changes {
                        set_field(&mut merged, &ch.field, ch.new.as_deref().unwrap_or(""));
                    }
                    let reason = if new_is_official { "官方证据带来的变更" } else { "新证据带来的变更" };
                    merged.links.extend(added_links);
                    match offers::offer_apply_version(db, &o.id, o.version, &merged, &changes, Some(reason), Some(run_id), Some(task_id), now).await? {
                        Some(v) => {
                            out.version = v;
                            out.changed = changes.iter().map(|c| c.field.clone()).collect();
                            offers::offer_set_flags(db, &o.id, false, true, false, &out.changed.clone()).await?;
                        }
                        None => out.warnings.push("the offer changed concurrently; this statement was recorded as evidence only".into()),
                    }
                } else {
                    // Non-official statement disagreeing with official data:
                    // nothing is overwritten; `assess` records the conflict.
                    out.warnings.push(format!("not applied (offer has official evidence): {}", changes.iter().map(|c| c.field.clone()).collect::<Vec<_>>().join(", ")));
                }
            } else if links_added > 0 {
                merged.links.extend(added_links);
                let changes = vec![FieldChange { field: "links".into(), old: None, new: Some(format!("added {links_added} link(s)")) }];
                if let Some(v) = offers::offer_apply_version(db, &o.id, o.version, &merged, &changes, Some("补充链接"), Some(run_id), Some(task_id), now).await? {
                    out.version = v;
                }
            }
            out.version = out.version.max(o.version);
            o.id
        }
    };
    for (i, ev) in g.evidence.iter().enumerate() {
        let official = g.official[i];
        let claims: Vec<FieldClaim> = KEY_FIELDS.iter().filter_map(|f| grading::data_value(&c.data, f).map(|v| FieldClaim { field: f.to_string(), value: v })).collect();
        let note = format!("发现片段：{}", c.trigger_excerpt);
        let _ = offers::offer_link_evidence(
            db,
            &offers::NewOfferEvidence {
                offer_id: &offer_id,
                evidence_id: &ev.id,
                role: grading::role::SOURCE,
                is_official: official,
                official_basis: g.basis[i].as_deref(),
                independence_group: None,
                is_independent: false,
                consistency: consistency::UNVERIFIED,
                participates: true,
                supports: &[],
                conflicts: &[],
                cites: &[],
                field_claims: &claims,
                verified_at: None,
                verified_by_task: Some(task_id),
                note: Some(&note),
                added_run_id: run_id,
            },
        )
        .await?;
    }
    let offer = offers::offer_get(db, &offer_id).await?.ok_or_else(|| anyhow::anyhow!("offer {offer_id} vanished"))?;
    let assessment = grading::assess(db, &offer, domains, run_id, expiring_hours).await?;
    out.offer_id = offer_id;
    out.grade = assessment.grade;
    Ok(out)
}

/// Links existing evidence to an offer without claims (idempotent).
/// Returns `(linked, already_linked)`.
pub async fn share(db: &Db, run_id: &str, task_id: &str, offer: &OfferRow, evidence_ids: &[String], note: Option<&str>, domains: &[String], expiring_hours: u64) -> anyhow::Result<(usize, usize, Vec<String>)> {
    let mut linked = 0;
    let mut already = 0;
    let mut missing = Vec::new();
    for id in evidence_ids {
        let Some(ev) = evidence::get(db, id).await? else {
            missing.push(id.clone());
            continue;
        };
        let (official, basis) = grading::official_basis(db, &ev, domains).await?;
        let ok = offers::offer_link_evidence(
            db,
            &offers::NewOfferEvidence {
                offer_id: &offer.id,
                evidence_id: id,
                role: grading::role::SHARED,
                is_official: official,
                official_basis: basis.as_deref(),
                independence_group: None,
                is_independent: false,
                consistency: consistency::UNVERIFIED,
                participates: false,
                supports: &[],
                conflicts: &[],
                cites: &[],
                field_claims: &[],
                verified_at: None,
                verified_by_task: Some(task_id),
                note,
                added_run_id: run_id,
            },
        )
        .await?;
        if ok {
            linked += 1;
        } else {
            already += 1;
        }
    }
    grading::assess(db, offer, domains, run_id, expiring_hours).await?;
    Ok((linked, already, missing))
}

/// One evidence row as stated by a verifier.
#[derive(Debug, Clone, Default)]
pub struct Claim {
    pub evidence_id: String,
    pub is_reprint_of: Option<String>,
    pub cites: Vec<String>,
    pub claims: Vec<FieldClaim>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct VerificationApply {
    pub filled: Vec<String>,
    pub version: i64,
    pub assessment: grading::Assessment,
}

/// Records a verifier's claims and recomputes the grade. Unknown fields of
/// the offer are filled from official claims (a new version); differing
/// statements become conflicts on the evidence, never silent overwrites.
pub async fn apply_verification(db: &Db, run_id: &str, task_id: &str, now: &str, offer: &OfferRow, domains: &[String], claims: &[Claim], verified: &[EvidenceRow], expiring_hours: u64) -> anyhow::Result<VerificationApply> {
    let mut out = VerificationApply::default();
    for claim in claims {
        let Some(ev) = verified.iter().find(|e| e.id == claim.evidence_id) else { continue };
        let (official, basis) = grading::official_basis(db, ev, domains).await?;
        let mut cites = claim.cites.clone();
        if let Some(origin) = &claim.is_reprint_of {
            cites.push(format!("reprint_of:{origin}"));
        }
        let field_claims: Vec<FieldClaim> = claim.claims.iter().filter(|c| grading::data_value(&offer.data.0, &c.field).is_some() || VERSIONED.contains(&c.field.as_str()) || c.field == "published_at").cloned().collect();
        offers::offer_evidence_set_verdict(
            db,
            &offers::NewOfferEvidence {
                offer_id: &offer.id,
                evidence_id: &ev.id,
                role: grading::role::VERIFICATION,
                is_official: official,
                official_basis: basis.as_deref(),
                independence_group: None,
                is_independent: false,
                consistency: consistency::UNVERIFIED,
                participates: true,
                supports: &[],
                conflicts: &[],
                cites: &cites,
                field_claims: &field_claims,
                verified_at: Some(now),
                verified_by_task: Some(task_id),
                note: claim.note.as_deref(),
                added_run_id: run_id,
            },
        )
        .await?;
        if official {
            let mut merged = offer.data.0.clone();
            let mut changes = Vec::new();
            for c in &field_claims {
                if c.value.trim().is_empty() || grading::data_value(&merged, &c.field).is_some() {
                    continue;
                }
                if set_field(&mut merged, &c.field, c.value.trim()) && grading::data_value(&merged, &c.field).is_some() {
                    changes.push(FieldChange { field: c.field.clone(), old: None, new: Some(c.value.clone()) });
                }
            }
            if !changes.is_empty() {
                if let Some(v) = offers::offer_apply_version(db, &offer.id, offer.version, &merged, &changes, Some("官方证据补齐字段"), Some(run_id), Some(task_id), now).await? {
                    out.version = v;
                    out.filled = changes.iter().map(|c| c.field.clone()).collect();
                }
            }
        }
    }
    let fresh = offers::offer_get(db, &offer.id).await?.ok_or_else(|| anyhow::anyhow!("offer {} vanished", offer.id))?;
    out.assessment = grading::assess(db, &fresh, domains, run_id, expiring_hours).await?;
    out.version = out.version.max(fresh.version);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(product: &str, amount: f64, ends: &str) -> Value {
        serde_json::json!({
            "product": product, "benefit_type": "免费 tokens", "title": "新用户送额度", "summary": "注册后领取",
            "trigger_excerpt": "新用户注册即送 100 万 tokens", "evidence_ids": ["ev-1"],
            "amount": amount, "unit": "tokens", "ends_at": ends, "published_at": "2026-12-01",
            "links": [{ "kind": "claim", "url": "https://qoder.com/activity" }],
        })
    }

    #[test]
    fn candidates_are_parsed_coerced_or_rejected() {
        let c = parse_candidate(&cand("Qoder", 1_000_000.0, "2026-12-31T23:59:59+08:00")).unwrap();
        assert_eq!(c.benefit_type, "free_tokens");
        assert_eq!(c.data.ends_at.as_deref(), Some("2026-12-31T15:59:59.000Z"));
        assert_eq!(c.data.published_at.as_deref(), Some("2026-12-01T00:00:00.000Z"));
        assert!(parse_candidate(&cand("Qoder", -1.0, "2026-12-31")).is_err(), "negative amounts are refused");
        assert!(parse_candidate(&cand("Qoder", 1.0, "soon")).is_err(), "unrecognisable dates are refused");
        let mut swapped = cand("Qoder", 1.0, "2026-11-01");
        swapped["starts_at"] = serde_json::json!("2026-12-01");
        assert!(parse_candidate(&swapped).is_err(), "an activity cannot end before it starts");
        let mut no_ev = cand("Qoder", 1.0, "2026-12-31");
        no_ev["evidence_ids"] = serde_json::json!([]);
        assert!(parse_candidate(&no_ev).unwrap_err().contains("evidence_ids"));
        let mut bad_link = cand("Qoder", 1.0, "2026-12-31");
        bad_link["links"][0]["url"] = serde_json::json!("javascript:alert(1)");
        assert!(parse_candidate(&bad_link).unwrap_err().contains("http"));
        let (ok, errors) = parse_candidates(Some(&serde_json::json!([cand("Qoder", 1.0, "2026-12-31"), { "product": "X" }])));
        assert_eq!(ok.len(), 1);
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("candidates[1]"));
    }

    #[test]
    fn identity_needs_every_part_or_stays_a_pending_association() {
        let dated = parse_candidate(&cand("Qoder", 1.0, "2026-12-31")).unwrap();
        let (k, conf) = identity(&dated);
        assert_eq!(conf, "high");
        let mut other_region = cand("Qoder", 1.0, "2026-12-31");
        other_region["region"] = serde_json::json!("中国大陆");
        assert_ne!(identity(&parse_candidate(&other_region).unwrap()).0, k, "a different audience is a different activity");
        let mut november = cand("Qoder", 1.0, "2026-11-30");
        november["published_at"] = serde_json::json!("2026-11-01");
        assert_ne!(identity(&parse_candidate(&november).unwrap()).0, k, "a different period is a different activity");
        let mut undated = cand("Qoder", 1.0, "2026-12-31");
        undated["published_at"] = serde_json::Value::Null;
        undated["ends_at"] = serde_json::Value::Null;
        let (pending, conf) = identity(&parse_candidate(&undated).unwrap());
        assert_eq!(conf, "low");
        let mut other_title = undated.clone();
        other_title["title"] = serde_json::json!("完全不同的活动");
        assert_ne!(identity(&parse_candidate(&other_title).unwrap()).0, pending, "unknown identity is never merged by product alone");
        undated["standing"] = serde_json::json!(true);
        assert_eq!(identity(&parse_candidate(&undated).unwrap()).1, "high", "a declared standing benefit has a period");
    }

    fn data(amount: f64, ends: &str, models: &[&str]) -> OfferData {
        parse_candidate(&serde_json::json!({
            "product": "P", "benefit_type": "free_quota", "title": "t", "summary": "s", "trigger_excerpt": "x", "evidence_ids": ["e"],
            "amount": amount, "ends_at": ends, "models": models,
        }))
        .unwrap()
        .data
    }

    #[test]
    fn only_substantive_differences_become_versions() {
        assert!(diff(&data(100.0, "2026-12-31", &["a", "b"]), &data(100.0, "2026-12-31T00:00:00Z", &["b", "a"])).is_empty(), "formatting and order are not changes");
        let changes = diff(&data(100.0, "2026-12-31", &[]), &data(200.0, "2027-01-31", &[]));
        assert_eq!(changes.iter().map(|c| c.field.as_str()).collect::<Vec<_>>(), vec!["amount", "ends_at"]);
        let mut d = data(1.0, "2026-12-31", &[]);
        assert!(set_field(&mut d, "amount", "2.5"));
        assert_eq!(d.amount, Some(2.5));
        assert!(set_field(&mut d, "models", "m1、m2"));
        assert_eq!(d.models, vec!["m1", "m2"]);
        assert!(!set_field(&mut d, "nope", "x"));
    }
}
