//! Normalised identity of clues, offers and hosts.
//!
//! Keys are computed by the program from normalised parts, never taken from
//! the model, so the same activity described twice lands on the same key and
//! a different audience or period does not get merged into it.

use chrono::{DateTime, Utc};
use radar_core::ids::short_key;
use radar_db::repo::sources::registrable_domain;
use url::Url;

/// Lower-case, whitespace-collapsed; punctuation becomes a single space.
/// CJK text stays as is (it has no word spacing to collapse).
pub fn norm_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut space = true;
    for ch in s.chars() {
        let lower: Vec<char> = ch.to_lowercase().collect();
        let c = lower.first().copied().unwrap_or(ch);
        if c.is_alphanumeric() {
            out.push(c);
            space = false;
        } else if !space {
            out.push(' ');
            space = true;
        }
    }
    out.trim().to_string()
}

/// The benefit types the program distinguishes. Unknown wording is kept as
/// `other` and the original label is preserved on the offer.
pub const BENEFIT_TYPES: &[&str] = &["free_tokens", "free_quota", "free_model", "coupon", "discount", "trial", "redeem_code", "credit", "event", "other"];

/// Maps Chinese and English wording to a canonical benefit type.
pub fn norm_benefit(s: &str) -> String {
    let t = norm_text(s);
    let contains = |needles: &[&str]| needles.iter().any(|n| t.contains(n));
    if contains(&["兑换码", " redemption code", "redeem code", "redeem_code", "激活码"]) {
        "redeem_code".into()
    } else if contains(&["免费模型", "free model", "免费使用", "限时免费"]) {
        "free_model".into()
    } else if contains(&["免费额度", "free quota", "赠送额度", "token 包", "tokens 包", "免费 token", "free tokens", "赠送 token", "赠 tokens", "free credits", "赠送积分", "积分", "token"]) {
        "free_tokens".into()
    } else if contains(&["优惠券", "coupon", "代金券", "voucher"]) {
        "coupon".into()
    } else if contains(&["折扣", "discount", "打折", "折"]) {
        "discount".into()
    } else if contains(&["试用", "trial"]) {
        "trial".into()
    } else if contains(&["活动", "event", "campaign", "抽奖", " giveaway", "拉新"]) {
        "event".into()
    } else if contains(&["额度", "quota", "credit"]) {
        "free_quota".into()
    } else {
        "other".into()
    }
}

pub fn parse_utc(s: &str) -> Option<DateTime<Utc>> {
    radar_core::clock::parse_sql(s)
}

/// `YYYY-MM` of the activity's start, else of its publication, else `unknown`.
pub fn period_of(starts_at: Option<&str>, published_at: Option<&str>) -> String {
    let pick = |s: Option<&str>| s.and_then(parse_utc).map(|d| d.format("%Y-%m").to_string());
    pick(starts_at).or_else(|| pick(published_at)).unwrap_or_else(|| "unknown".into())
}

/// Activity identity: product | benefit type | period | qualifier
/// (models / audience / region). When a part is unknown the key still forms,
/// but [`crate::offers`] marks the record `identity_confidence = low` so it is
/// not merged blindly.
pub fn offer_key(product: &str, benefit_type: &str, period: &str, qualifier: &str) -> String {
    short_key(&[&norm_text(product), &norm_benefit(benefit_type), period, &norm_text(qualifier)])
}

/// Clue identity: normalised product + suspected benefit + time window + region.
pub fn clue_key(product: &str, benefit: &str, time_window: Option<&str>, region: Option<&str>) -> String {
    short_key(&[&norm_text(product), &norm_text(benefit), &norm_text(time_window.unwrap_or("")), &norm_text(region.unwrap_or(""))])
}

/// Registrable domain of a URL (`ai.example.co.uk` → `example.co.uk`); empty
/// for values that are not URLs.
pub fn domain_of(url: &str) -> String {
    Url::parse(url).ok().and_then(|u| u.host_str().map(registrable_domain)).unwrap_or_default()
}

/// Whether `host` is one of `domains` or a subdomain of one.
pub fn host_in_domains(host: &str, domains: &[String]) -> bool {
    let h = host.to_ascii_lowercase();
    domains.iter().filter(|d| !d.trim().is_empty()).any(|d| {
        let d = d.trim().trim_start_matches("*.").to_ascii_lowercase();
        h == d || h.ends_with(&format!(".{d}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalisation_is_stable_across_formatting() {
        assert_eq!(norm_text("  Qoder   CLI（VS Code） "), "qoder cli vs code");
        assert_eq!(norm_text("Qoder CLI"), "qoder cli");
        assert_ne!(norm_text("Qoder"), norm_text("Qoder CLI"));
        assert_eq!(norm_benefit("免费领取 100 万 Tokens"), "free_tokens");
        assert_eq!(norm_benefit("Free quota for new users"), "free_tokens");
        assert_eq!(norm_benefit("限时兑换码"), "redeem_code");
        assert_eq!(norm_benefit("首月 5 折"), "discount");
        assert_eq!(norm_benefit("不知所云"), "other");
    }

    #[test]
    fn keys_depend_on_every_identity_part() {
        let a = offer_key("Qoder", "free_tokens", "2026-12", "");
        assert_eq!(a, offer_key("qoder ", "免费 Tokens", "2026-12", " "));
        assert_ne!(a, offer_key("Qoder", "free_tokens", "2026-11", ""));
        assert_ne!(a, offer_key("Qoder", "free_tokens", "2026-12", "cn new users"));
        assert_ne!(clue_key("Qoder", "免费额度", Some("12月"), None), clue_key("Qoder", "免费额度", None, None));
    }

    #[test]
    fn hosts_and_domains() {
        assert_eq!(domain_of("https://docs.qoder.com/pricing?x=1"), "qoder.com");
        assert_eq!(domain_of("not a url"), "");
        assert!(host_in_domains("docs.qoder.com", &["qoder.com".into()]));
        assert!(!host_in_domains("notqoder.com", &["qoder.com".into()]));
        assert!(!host_in_domains("qoder.com.evil.io", &["qoder.com".into()]));
        assert_eq!(period_of(None, Some("2026-12-05T00:00:00Z")), "2026-12");
        assert_eq!(period_of(Some("2026-11-01T00:00:00Z"), Some("2026-12-05T00:00:00Z")), "2026-11");
        assert_eq!(period_of(None, None), "unknown");
    }
}
