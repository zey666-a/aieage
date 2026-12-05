//! Time helpers. All timestamps are stored as UTC RFC 3339 with millisecond
//! precision (`2026-12-05T06:30:44.123Z`), which sorts lexicographically.

use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use chrono_tz::Tz;

pub fn now() -> DateTime<Utc> {
    Utc::now()
}

/// Fixed-width storage format.
pub fn fmt_sql(t: &DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub fn fmt_sql_opt(t: Option<&DateTime<Utc>>) -> Option<String> {
    t.map(fmt_sql)
}

/// Parses the storage format (also accepts any RFC 3339 input).
pub fn parse_sql(s: &str) -> Option<DateTime<Utc>> {
    match DateTime::parse_from_rfc3339(s) {
        Ok(d) => Some(d.with_timezone(&Utc)),
        Err(_) => None,
    }
}

/// Local calendar date in the configured timezone (`2026-12-05`).
pub fn local_date(t: &DateTime<Utc>, tz: Tz) -> NaiveDate {
    t.with_timezone(&tz).date_naive()
}

/// Local date key used for daily budgets and report ownership.
pub fn local_date_key(t: &DateTime<Utc>, tz: Tz) -> String {
    local_date(t, tz).format("%Y-%m-%d").to_string()
}

/// `YYYY-MM-DD HH:MM:SS` in the configured timezone.
pub fn fmt_display(t: &DateTime<Utc>, tz: Tz) -> String {
    t.with_timezone(&tz).format("%Y-%m-%d %H:%M:%S").to_string()
}

pub fn fmt_display_opt(t: Option<&DateTime<Utc>>, tz: Tz) -> Option<String> {
    t.map(|x| fmt_display(x, tz))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_sorts() {
        let a = parse_sql("2026-12-05T06:30:44.123Z").unwrap();
        assert_eq!(fmt_sql(&a), "2026-12-05T06:30:44.123Z");
        assert!(fmt_sql(&a).as_str() < "2026-12-05T06:30:44.124Z");
        assert!(fmt_sql(&a).as_str() < "2026-12-05T06:30:45.000Z");
        let tz: Tz = "Asia/Shanghai".parse().unwrap();
        assert_eq!(local_date_key(&a, tz), "2026-12-05");
        assert_eq!(fmt_display(&a, tz), "2026-12-05 14:30:44");
    }
}
