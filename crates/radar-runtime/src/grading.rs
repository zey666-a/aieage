//! Evidence-based grading (design doc 03 §4). The grade of an offer is a
//! program decision computed from stored evidence relations — never a model's
//! confidence.
//!
//! * **Official**: the evidence host is in the product's official domain list,
//!   or the evidence was reached through `link_ref` from an official page
//!   (the `discovered_from` chain; every hop must be link-grounded).
//! * **Independence groups** (non-official evidence): same registrable domain,
//!   near-duplicate text, an explicit citation/links-to relation, or a declared
//!   reprint. Official evidence is never "independent support".
//! * **Grade**: S official + ≥1 independent non-official group supporting key
//!   fields, no unresolved conflict; A official only; B no official, ≥2
//!   independent groups consistent; C one non-official group or not enough
//!   key evidence; D unresolved conflict on a key field.
//! * **Conflicts**: with official evidence the official value wins unless a
//!   conflicting independent source is *newer* than the latest official
//!   evidence; two official evidence rows contradicting each other stay
//!   unresolved.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use radar_core::clock;
use radar_db::models::{ConflictValue, EvidenceRow, OfferData, OfferEvidenceRow, OfferRow};
use radar_db::repo::{evidence, offers};
use radar_db::Db;
use radar_tools::extract;
use url::Url;

use crate::identity;

pub mod role {
    /// Found by the collector that submitted the candidate.
    pub const SOURCE: &str = "source";
    /// Brought by a verifier together with field claims.
    pub const VERIFICATION: &str = "verification";
    /// Associated by another agent without claims; shown, never graded.
    pub const SHARED: &str = "shared";
}

pub mod consistency {
    pub const CONSISTENT: &str = "consistent";
    pub const CONFLICT: &str = "conflict";
    pub const UNVERIFIED: &str = "unverified";
}

pub mod grade {
    pub const S: &str = "S";
    pub const A: &str = "A";
    pub const B: &str = "B";
    pub const C: &str = "C";
    pub const D: &str = "D";
}

/// Fields that decide whether two statements describe the same benefit.
pub const KEY_FIELDS: &[&str] = &["amount", "unit", "models", "starts_at", "ends_at", "claim_method", "eligibility", "region", "requires_card", "is_paid", "redemption_code"];

/// Longest text considered for near-duplicate detection.
const TEXT_CAP: usize = 20_000;
/// Highest number of relations compared pairwise.
const PAIR_CAP: usize = 40;
/// Longest chain of `discovered_from` hops followed for officiality.
const MAX_HOPS: usize = 8;

pub fn host_of(url: &str) -> Option<String> {
    Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_string))
}

/// `(is_official, basis)`.
pub async fn official_basis(db: &Db, ev: &EvidenceRow, domains: &[String]) -> anyhow::Result<(bool, Option<String>)> {
    if domains.is_empty() {
        return Ok((false, None));
    }
    if let Some(host) = host_of(&ev.url).or_else(|| ev.final_url.as_deref().and_then(host_of)) {
        if identity::host_in_domains(&host, domains) {
            return Ok((true, Some(format!("official_domain:{host}"))));
        }
    }
    // A page reached from an official page through its own links. Hand-typed
    // URLs (`link_grounded = false`) start no chain.
    let mut current = ev.discovered_from.clone();
    let mut grounded = ev.link_grounded;
    let mut hops = 0;
    while let Some(pid) = current {
        if !grounded || hops >= MAX_HOPS {
            break;
        }
        let Some(parent) = evidence::get(db, &pid).await? else { break };
        if let Some(host) = host_of(&parent.url) {
            if identity::host_in_domains(&host, domains) {
                return Ok((true, Some(format!("official_link_chain:via {pid} ({host})"))));
            }
        }
        grounded = parent.link_grounded;
        current = parent.discovered_from.clone();
        hops += 1;
    }
    Ok((false, None))
}

/// Canonical form of a field value for comparison.
pub fn canon(field: &str, value: &str) -> String {
    match field {
        "amount" => value.trim().replace(',', "").parse::<f64>().map(|x| format!("{x:.4}")).unwrap_or_else(|_| identity::norm_text(value)),
        "ends_at" | "starts_at" | "published_at" => identity::parse_utc(value).map(|d| d.format("%Y-%m-%dT%H:%M").to_string()).unwrap_or_else(|| identity::norm_text(value)),
        "models" => {
            let mut parts: Vec<String> = value.split(|c: char| c == ',' || c == '、' || c == '|').map(|p| identity::norm_text(p)).filter(|p| !p.is_empty()).collect();
            parts.sort();
            parts.join(",")
        }
        _ => identity::norm_text(value),
    }
}

/// A data field as text (`None` when unknown).
pub fn data_value(data: &OfferData, field: &str) -> Option<String> {
    let t = |v: &Option<String>| v.as_deref().map(str::to_string);
    match field {
        "product_version" => t(&data.product_version),
        "amount" => data.amount.map(|a| format!("{}.0", a.trunc())),
        "unit" => t(&data.unit),
        "models" => (!data.models.is_empty()).then(|| data.models.join(",")),
        "conditions" => t(&data.conditions),
        "region" => t(&data.region),
        "eligibility" => t(&data.eligibility),
        "requires_card" => data.requires_card.map(|b| b.to_string()),
        "is_paid" => data.is_paid.map(|b| b.to_string()),
        "requires_real_name" => data.requires_real_name.map(|b| b.to_string()),
        "requires_tasks" => t(&data.requires_tasks),
        "claim_method" => t(&data.claim_method),
        "redemption_code" => t(&data.redemption_code),
        "validity_after_claim" => t(&data.validity_after_claim),
        "published_at" => t(&data.published_at),
        "starts_at" => t(&data.starts_at),
        "ends_at" => t(&data.ends_at),
        _ => None,
    }
}

/// Activity status from the end date (separate from the grade).
pub fn activity_status(ends_at: Option<&str>, now: &DateTime<Utc>, expiring_hours: u64) -> &'static str {
    match ends_at.and_then(identity::parse_utc) {
        Some(end) if end < *now => offers::activity_status::ENDED,
        Some(end) if end - *now <= chrono::Duration::hours(expiring_hours as i64) => offers::activity_status::EXPIRING,
        Some(_) => offers::activity_status::ACTIVE,
        None => offers::activity_status::UNKNOWN,
    }
}

/// Disjoint sets over evidence relations.
#[derive(Debug, Clone)]
pub struct Groups {
    parent: Vec<usize>,
}

impl Groups {
    pub fn new(n: usize) -> Self {
        Self { parent: (0..n).collect() }
    }

    pub fn find(&mut self, mut i: usize) -> usize {
        while self.parent[i] != i {
            self.parent[i] = self.parent[self.parent[i]];
            i = self.parent[i];
        }
        i
    }

    pub fn union(&mut self, a: usize, b: usize) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra != rb {
            self.parent[rb] = ra;
        }
    }
}

fn cites_target(cites: &[String], target: &EvidenceRow) -> bool {
    cites.iter().any(|c| {
        let c = c.trim();
        c == &target.url || target.final_url.as_deref() == Some(c) || c == &format!("ev:{}", target.id) || c == &format!("reprint_of:{}", target.id)
    })
}

/// Whether two non-official relations are the same origin (one announcement
/// spreading across platforms is not several independent sources).
pub fn same_origin(a: &OfferEvidenceRow, ea: &EvidenceRow, ta: Option<&str>, b: &OfferEvidenceRow, eb: &EvidenceRow, tb: Option<&str>) -> Option<&'static str> {
    // ③ same publishing domain
    let (da, db) = (identity::domain_of(&ea.url), identity::domain_of(&eb.url));
    if !da.is_empty() && da == db {
        return Some("same_domain");
    }
    // ② explicit citation / link to the other evidence; ④ declared reprint
    if cites_target(&a.cites.0, eb) || cites_target(&b.cites.0, ea) {
        return Some("citation");
    }
    // ① near-duplicate content
    if let (Some(ta), Some(tb)) = (ta, tb) {
        if extract::same_text(ta, tb) {
            return Some("near_duplicate");
        }
        let (ca, cb) = (ta.chars().take(TEXT_CAP).collect::<String>(), tb.chars().take(TEXT_CAP).collect::<String>());
        let (ha, hb) = (extract::simhash64(&ca), extract::simhash64(&cb));
        if extract::near_duplicate(ha, ca.chars().count(), hb, cb.chars().count()) {
            let (na, nb) = (extract::ngram_set(&ca), extract::ngram_set(&cb));
            if extract::containment(&na, &nb) >= extract::SAME_TEXT_CONTAINMENT || extract::containment(&nb, &na) >= extract::SAME_TEXT_CONTAINMENT {
                return Some("near_duplicate");
            }
        }
    }
    None
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Assessment {
    pub grade: String,
    pub reason: String,
    pub verification_status: String,
    pub official: usize,
    pub independent_groups: usize,
    pub supporting_groups: usize,
    pub participating: usize,
    pub unresolved: usize,
    pub resolved: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Consistency {
    Consistent,
    Conflict,
    Unverified,
}

impl Consistency {
    fn key(self) -> &'static str {
        match self {
            Consistency::Consistent => consistency::CONSISTENT,
            Consistency::Conflict => consistency::CONFLICT,
            Consistency::Unverified => consistency::UNVERIFIED,
        }
    }
}

/// A grade from the counted facts (pure; used by `assess` and by tests).
pub fn grade_from(official: usize, supporting_groups: usize, unresolved: usize, participating: usize) -> (&'static str, String, &'static str) {
    if unresolved > 0 {
        (grade::D, format!("{unresolved} 个关键字段存在未解决冲突"), offers::verification_status::CONFLICT)
    } else if official > 0 {
        if supporting_groups >= 1 {
            (grade::S, format!("官方证据 {official} 条 + {supporting_groups} 个独立非官方来源组支持关键字段，无未解决冲突"), offers::verification_status::VERIFIED)
        } else {
            (grade::A, format!("官方证据 {official} 条，无独立非官方来源支持"), offers::verification_status::VERIFIED)
        }
    } else if supporting_groups >= 2 {
        (grade::B, format!("无官方证据；{supporting_groups} 个相互独立的非官方来源组关键字段一致"), offers::verification_status::PARTIAL)
    } else if supporting_groups == 1 {
        (grade::C, "仅 1 个非官方来源组".to_string(), offers::verification_status::UNVERIFIED)
    } else if participating == 0 {
        (grade::C, "尚无参与验证的证据".to_string(), offers::verification_status::UNVERIFIED)
    } else {
        (grade::C, "关键证据不足".to_string(), offers::verification_status::UNVERIFIED)
    }
}

/// Recomputes everything for one offer and stores the result: per-evidence
/// verdicts, conflict rows, grade, verification status and activity status.
pub async fn assess(db: &Db, offer: &OfferRow, domains: &[String], run_id: &str, expiring_hours: u64) -> anyhow::Result<Assessment> {
    let now = clock::now();
    let now_sql = clock::fmt_sql(&now);
    let rows = offers::offer_evidence_full(db, &offer.id).await?;
    let n = rows.len();
    let mut official = vec![false; n];
    let mut basis: Vec<Option<String>> = vec![None; n];
    let mut texts: Vec<Option<String>> = vec![None; n];
    for i in 0..n {
        let (o, b) = official_basis(db, &rows[i].1, domains).await?;
        official[i] = o;
        basis[i] = b;
        if !o && i < PAIR_CAP {
            texts[i] = evidence::text_of(&rows[i].1).map(|t| t.chars().take(TEXT_CAP).collect::<String>());
        }
    }
    // Search snippets and AI image readings are leads, not verifying sources.
    let participates: Vec<bool> = rows.iter().map(|(r, e)| r.participates && !matches!(e.kind.as_str(), evidence::kind::SEARCH_SNIPPET | evidence::kind::IMAGE_ANALYSIS)).collect();

    let mut groups = Groups::new(n);
    for i in 0..n.min(PAIR_CAP) {
        for j in (i + 1)..n.min(PAIR_CAP) {
            if official[i] || official[j] || !participates[i] || !participates[j] {
                continue;
            }
            if same_origin(&rows[i].0, &rows[i].1, texts[i].as_deref(), &rows[j].0, &rows[j].1, texts[j].as_deref()).is_some() {
                groups.union(i, j);
            }
        }
    }
    let mut group_of: Vec<Option<String>> = vec![None; n];
    let mut independent = vec![false; n];
    let mut group_labels: HashSet<String> = HashSet::new();
    for i in 0..n {
        if official[i] || !participates[i] {
            continue;
        }
        let root = groups.find(i);
        let label = format!("g{}", &radar_core::ids::short_key(&[&rows[root].1.id])[..8]);
        if group_labels.insert(label.clone()) {
            independent[i] = true;
        }
        group_of[i] = Some(label);
    }

    // Consistency of each relation's claims with the offer's current data.
    let data = &offer.data.0;
    let mut supports: Vec<Vec<String>> = vec![Vec::new(); n];
    let mut conflicts: Vec<Vec<String>> = vec![Vec::new(); n];
    let mut consistency: Vec<Consistency> = vec![Consistency::Unverified; n];
    for (i, (rel, _)) in rows.iter().enumerate() {
        for claim in &rel.field_claims.0 {
            let Some(want) = data_value(data, &claim.field) else { continue };
            let have = claim.value.as_str();
            let (a, b) = (canon(&claim.field, &want), canon(&claim.field, have));
            if a.is_empty() || b.is_empty() {
                continue;
            }
            if a == b {
                if !supports[i].contains(&claim.field) {
                    supports[i].push(claim.field.clone());
                }
            } else if !conflicts[i].contains(&claim.field) {
                conflicts[i].push(claim.field.clone());
            }
        }
        consistency[i] = if !conflicts[i].is_empty() { Consistency::Conflict } else if !supports[i].is_empty() { Consistency::Consistent } else { Consistency::Unverified };
    }

    // Independent non-official groups whose claims on key fields agree with the offer.
    let mut supporting_groups: HashSet<String> = HashSet::new();
    for (i, _) in rows.iter().enumerate() {
        if official[i] || !participates[i] || consistency[i] != Consistency::Consistent {
            continue;
        }
        if supports[i].iter().any(|f| KEY_FIELDS.contains(&f.as_str())) {
            if let Some(g) = &group_of[i] {
                supporting_groups.insert(g.clone());
            }
        }
    }

    // Field conflicts and their resolution.
    let mut conflicting_fields: HashSet<String> = HashSet::new();
    let mut unresolved = 0usize;
    let mut resolved = 0usize;
    let official_times: Vec<Option<DateTime<Utc>>> = rows.iter().enumerate().filter(|(i, _)| official[*i]).map(|(_, (_, ev))| ev.published_at.as_deref().and_then(identity::parse_utc)).collect();
    for field in KEY_FIELDS {
        let mut official_values: HashMap<String, (String, Option<DateTime<Utc>>)> = HashMap::new();
        let mut other_values: HashMap<String, (String, Vec<String>)> = HashMap::new();
        let mut other_times: Vec<Option<DateTime<Utc>>> = Vec::new();
        let mut other_groups: HashSet<String> = HashSet::new();
        for (i, (rel, ev)) in rows.iter().enumerate() {
            if !participates[i] {
                continue;
            }
            let Some(claim) = rel.field_claims.0.iter().find(|c| c.field == *field) else { continue };
            let key = canon(field, &claim.value);
            if key.is_empty() {
                continue;
            }
            let published = ev.published_at.as_deref().and_then(identity::parse_utc);
            if official[i] {
                official_values.entry(key).or_insert((claim.value.clone(), published));
            } else {
                other_values.entry(key).or_insert_with(|| (claim.value.clone(), Vec::new())).1.push(ev.id.clone());
                other_times.push(published);
                if let Some(g) = &group_of[i] {
                    other_groups.insert(g.clone());
                }
            }
        }
        if official_values.len() + other_values.len() < 2 {
            continue;
        }
        conflicting_fields.insert(field.to_string());
        let resolution = if official_values.len() >= 2 {
            offers::conflict_resolution::UNRESOLVED
        } else if let Some((_, (_, official_time))) = official_values.iter().next() {
            // The official statement stands unless an independent source that
            // disagrees was published *after* the latest official statement.
            let latest_official = official_time.or_else(|| official_times.iter().flatten().copied().max());
            let newer_skeptic = !other_values.is_empty() && match latest_official {
                Some(t) => other_times.iter().flatten().any(|p| *p > t),
                None => false,
            };
            if newer_skeptic {
                offers::conflict_resolution::UNRESOLVED
            } else {
                offers::conflict_resolution::RESOLVED_BY_OFFICIAL
            }
        } else {
            // Two non-official origins disagree (or one origin contradicts itself).
            offers::conflict_resolution::UNRESOLVED
        };
        if resolution == offers::conflict_resolution::UNRESOLVED {
            unresolved += 1;
        } else {
            resolved += 1;
        }
        let official_value = official_values.values().next().map(|(v, _)| v.clone());
        let others: Vec<ConflictValue> = other_values.values().map(|(value, ids)| ConflictValue { value: value.clone(), evidence_ids: ids.clone() }).collect();
        offers::conflict_upsert(
            db,
            &radar_core::ids::short_key(&[&offer.id, field]),
            &offer.id,
            field,
            official_value.as_deref(),
            &others,
            resolution,
            Some(&format!("{} official / {} other distinct values", official_values.len(), other_values.len())),
        )
        .await?;
    }
    for existing in offers::conflicts_list(db, &offer.id).await? {
        if !conflicting_fields.contains(&existing.field) {
            offers::conflict_delete(db, &existing.id).await?;
        }
    }

    // Per-evidence verdicts.
    for (i, (rel, _)) in rows.iter().enumerate() {
        offers::offer_evidence_set_verdict(
            db,
            &offers::NewOfferEvidence {
                offer_id: &offer.id,
                evidence_id: &rel.evidence_id,
                role: &rel.role,
                is_official: official[i],
                official_basis: basis[i].as_deref(),
                independence_group: group_of[i].as_deref(),
                is_independent: independent[i],
                consistency: consistency[i].key(),
                participates: participates[i],
                supports: &supports[i],
                conflicts: &conflicts[i],
                cites: &rel.cites.0,
                field_claims: &rel.field_claims.0,
                verified_at: rel.verified_at.as_deref(),
                verified_by_task: rel.verified_by_task.as_deref(),
                note: rel.note.as_deref(),
                added_run_id: &rel.added_run_id,
            },
        )
        .await?;
    }

    let official_n = official.iter().filter(|o| **o).count();
    let participating = participates.iter().filter(|p| **p).count();
    let supporting = supporting_groups.len();
    let (grade, reason, status) = grade_from(official_n, supporting, unresolved, participating);
    offers::offer_set_grade(db, &offer.id, grade, Some(&reason), status).await?;
    if matches!(grade, grade::S | grade::A) {
        offers::offer_set_verified(db, &offer.id, run_id, &now_sql).await?;
    }
    offers::offer_set_activity(db, &offer.id, activity_status(offer.data.0.ends_at.as_deref(), &now, expiring_hours)).await?;
    Ok(Assessment {
        grade: grade.to_string(),
        reason,
        verification_status: status.to_string(),
        official: official_n,
        independent_groups: group_labels.len(),
        supporting_groups: supporting,
        participating,
        unresolved,
        resolved,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grade_table_is_applied_by_the_program() {
        assert_eq!(grade_from(1, 1, 0, 3).0, grade::S);
        assert_eq!(grade_from(2, 0, 0, 2).0, grade::A);
        assert_eq!(grade_from(0, 2, 0, 2).0, grade::B);
        assert_eq!(grade_from(0, 1, 0, 1).0, grade::C);
        assert_eq!(grade_from(0, 0, 0, 0).0, grade::C);
        assert_eq!(grade_from(1, 2, 1, 4).0, grade::D, "an unresolved conflict outranks official support");
        assert_eq!(grade_from(0, 2, 0, 2).2, offers::verification_status::PARTIAL);
        assert_eq!(grade_from(1, 0, 0, 1).2, offers::verification_status::VERIFIED);
    }

    #[test]
    fn values_compare_across_formatting_but_not_across_content() {
        assert_eq!(canon("amount", "1,000,000"), canon("amount", "1000000.0"));
        assert_ne!(canon("amount", "1000000"), canon("amount", "500000"));
        assert_eq!(canon("ends_at", "2026-12-31T23:59:59+08:00"), canon("ends_at", "2026-12-31T15:59:59Z"));
        assert_ne!(canon("ends_at", "2026-12-31T15:59:59Z"), canon("ends_at", "2026-12-31T16:00:00Z"));
        assert_eq!(canon("models", "GPT-5、Claude"), canon("models", "claude,gpt-5"));
        assert_eq!(canon("claim_method", "客户端 → 活动页"), canon("claim_method", "客户端 活动页"));
    }

    #[test]
    fn activity_follows_the_end_date() {
        let now: DateTime<Utc> = identity::parse_utc("2026-12-05T00:00:00Z").unwrap();
        assert_eq!(activity_status(Some("2026-12-04T00:00:00Z"), &now, 72), offers::activity_status::ENDED);
        assert_eq!(activity_status(Some("2026-12-06T00:00:00Z"), &now, 72), offers::activity_status::EXPIRING);
        assert_eq!(activity_status(Some("2027-01-01T00:00:00Z"), &now, 72), offers::activity_status::ACTIVE);
        assert_eq!(activity_status(None, &now, 72), offers::activity_status::UNKNOWN);
    }

    fn rel(cites: &[&str]) -> OfferEvidenceRow {
        OfferEvidenceRow {
            offer_id: "o".into(),
            evidence_id: "e".into(),
            role: role::SOURCE.into(),
            is_official: false,
            official_basis: None,
            independence_group: None,
            is_independent: true,
            consistency: consistency::UNVERIFIED.into(),
            participates: true,
            supports: serde_json::from_value(serde_json::json!([])).unwrap(),
            conflicts: serde_json::from_value(serde_json::json!([])).unwrap(),
            cites: serde_json::from_value(serde_json::json!(cites)).unwrap(),
            field_claims: serde_json::from_value(serde_json::json!([])).unwrap(),
            verified_at: None,
            verified_by_task: None,
            note: None,
            added_run_id: "r".into(),
            added_at: String::new(),
        }
    }

    fn ev(id: &str, url: &str) -> EvidenceRow {
        EvidenceRow {
            id: id.into(),
            run_id: None,
            task_id: None,
            source_id: None,
            url: url.into(),
            final_url: None,
            discovered_from: None,
            link_grounded: false,
            fetch_method: "http".into(),
            fetched_at: String::new(),
            http_status: Some(200),
            title: None,
            author: None,
            published_at: None,
            language: None,
            kind: evidence::kind::PAGE.into(),
            is_fulltext: true,
            restricted: false,
            restriction: None,
            readable_items: 0,
            content_hash: String::new(),
            excerpt: None,
            content: None,
            has_images: false,
            images: serde_json::from_value(serde_json::json!([])).unwrap(),
            links: serde_json::from_value(serde_json::json!([])).unwrap(),
            search_snippet: false,
            ai_inferred: false,
            body_dropped: false,
            created_at: String::new(),
        }
    }

    #[test]
    fn syndicated_copies_citations_and_one_domain_are_one_origin() {
        let a = "Qoder 新用户注册即送 100 万 tokens，活动截止 2026 年 12 月 31 日，打开客户端在活动页点击领取即可。名额有限，先到先得，每个账号限领一次，不得转让或出售，最终解释权归官方所有。";
        let b = "【转载】Qoder 新用户注册即送 100 万 tokens，活动截止 2026 年 12 月 31 日，打开客户端在活动页点击领取即可。名额有限，先到先得，每个账号限领一次，不得转让或出售，最终解释权归官方所有。来源：某博客";
        let unrelated = "CodeBuddy 本周发布了新的命令行工具版本，修复了若干稳定性问题，并改进了在弱网环境下的表现，建议所有用户升级到最新版本以获得更好的体验。";
        assert_eq!(same_origin(&rel(&[]), &ev("a", "https://a.example.com/x"), Some(a), &rel(&[]), &ev("b", "https://b.example.net/y"), Some(b)), Some("near_duplicate"));
        assert_eq!(same_origin(&rel(&[]), &ev("a", "https://a.example.com/x"), Some(a), &rel(&[]), &ev("b", "https://b.example.net/y"), Some(unrelated)), None);
        assert_eq!(same_origin(&rel(&[]), &ev("a", "https://news.a.example.com/x"), None, &rel(&[]), &ev("b", "https://a.example.com/y"), None), Some("same_domain"));
        assert_eq!(same_origin(&rel(&["https://b.example.net/y"]), &ev("a", "https://a.example.com/x"), None, &rel(&[]), &ev("b", "https://b.example.net/y"), None), Some("citation"));
        assert_eq!(same_origin(&rel(&["reprint_of:b"]), &ev("a", "https://a.example.com/x"), None, &rel(&[]), &ev("b", "https://b.example.net/y"), None), Some("citation"));
        assert_eq!(same_origin(&rel(&[]), &ev("a", "https://a.example.com/x"), None, &rel(&[]), &ev("b", "https://c.example.org/y"), None), None);
    }

    #[tokio::test]
    async fn officiality_comes_from_domains_or_a_link_grounded_chain() {
        let db = Db::open_memory().await.unwrap();
        let domains = vec!["qoder.com".to_string()];
        assert_eq!(official_basis(&db, &ev("1", "https://docs.qoder.com/pricing"), &domains).await.unwrap(), (true, Some("official_domain:docs.qoder.com".into())));
        assert_eq!(official_basis(&db, &ev("1", "https://qoder.com.evil.io/x"), &domains).await.unwrap(), (false, None));
        assert_eq!(official_basis(&db, &ev("1", "https://example.com/x"), &[]).await.unwrap(), (false, None), "unknown products are never official");
    }
}
