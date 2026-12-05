//! Shared circuit breakers for adapters and sites, persisted in
//! `adapter_health` so that a cooldown survives a restart.
//!
//! A breaker named `host:<domain>`, `search:<provider>`, `github`,
//! `media:<provider>` or `browser` trips after three consecutive failures and
//! opens for ten minutes (longer if it keeps failing). While it is open,
//! every agent's call to that name fails immediately with
//! `provider_cooling(retry_after)` instead of hammering a service that is
//! already down — the "40 WeChat agents must not repeat one failing call"
//! rule of the spec.
//!
//! A breaker only judges *availability*. It never marks a source as checked
//! or successful; each task records its own coverage gap.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use dashmap::DashMap;
use parking_lot::Mutex;
use radar_core::clock;
use radar_db::models::AdapterHealthRow;
use radar_db::repo::ops;
use radar_db::Db;

use crate::error::{ToolError, categories};

pub mod names {
    pub fn host(domain: &str) -> String {
        format!("host:{domain}")
    }
    pub fn search(provider: &str) -> String {
        format!("search:{provider}")
    }
    pub fn media(provider: &str) -> String {
        format!("media:{provider}")
    }
    pub const GITHUB: &str = "github";
    pub const BROWSER: &str = "browser";
}

/// Consecutive failures before a breaker opens.
const TRIP_AFTER: i64 = 3;
const COOLDOWN: Duration = Duration::from_secs(600);
const MAX_COOLDOWN: Duration = Duration::from_secs(3600);

pub const STATE_CLOSED: &str = "closed";
pub const STATE_OPEN: &str = "open";

/// Whether an error says something about the *service* (it is down or
/// blocking us) rather than about one particular request.
pub fn counts_as_failure(category: &str) -> bool {
    matches!(
        category,
        categories::NETWORK
            | categories::TIMEOUT
            | categories::DNS_FAILED
            | categories::HTTP_5XX
            | categories::RATE_LIMITED
            | categories::BLOCKED_CAPTCHA
            | categories::BLOCKED_LOGIN
            | categories::BLOCKED_FORBIDDEN
            | categories::PROVIDER_ERROR
            | categories::BROWSER_UNAVAILABLE
    )
}

#[derive(Debug, Clone)]
struct State {
    state: String,
    failures: i64,
    successes: i64,
    cooldown_until: Option<DateTime<Utc>>,
    last_error_category: Option<String>,
    opened_at: Option<DateTime<Utc>>,
    /// One half-open probe at a time; everybody else keeps waiting.
    probing: bool,
    /// Current cooldown; doubled each time a probe fails.
    cooldown: Duration,
}

/// A breaker's state for the status page and the run report.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct BreakerView {
    pub name: String,
    pub state: String,
    pub failures: i64,
    pub successes: i64,
    pub cooldown_until: Option<String>,
    pub last_error_category: Option<String>,
}

impl Default for State {
    fn default() -> Self {
        Self { state: String::new(), failures: 0, successes: 0, cooldown_until: None, last_error_category: None, opened_at: None, probing: false, cooldown: COOLDOWN }
    }
}

impl From<AdapterHealthRow> for State {
    fn from(row: AdapterHealthRow) -> Self {
        // The remaining cooldown at restart becomes the base for escalation.
        let cooldown = row.cooldown_until.as_deref().and_then(clock::parse_sql).map(|until| (until - clock::now()).to_std().unwrap_or(COOLDOWN)).unwrap_or(COOLDOWN).clamp(COOLDOWN, MAX_COOLDOWN);
        State {
            state: row.state,
            failures: row.failures,
            successes: row.successes,
            cooldown_until: row.cooldown_until.as_deref().and_then(clock::parse_sql),
            last_error_category: row.last_error_category,
            opened_at: row.opened_at.as_deref().and_then(clock::parse_sql),
            probing: false,
            cooldown,
        }
    }
}

pub struct Breakers {
    db: Db,
    states: DashMap<String, Arc<Mutex<State>>>,
}

impl std::fmt::Debug for Breakers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Breakers").field("tracked", &self.states.len()).finish()
    }
}

impl Breakers {
    pub fn new(db: Db) -> Self {
        Self { db, states: DashMap::new() }
    }

    async fn load(&self, name: &str) -> Arc<Mutex<State>> {
        if let Some(s) = self.states.get(name) {
            return s.clone();
        }
        let state = Arc::new(Mutex::new(
            ops::health_get(&self.db, name).await.map(State::from).unwrap_or_default(),
        ));
        // Two concurrent first loads race here; the first entry wins.
        self.states.entry(name.to_string()).or_insert(state).clone()
    }

    async fn persist(&self, name: &str, s: &State) {
        let now = clock::now();
        let row = AdapterHealthRow {
            name: name.to_string(),
            state: if s.state.is_empty() { STATE_CLOSED.to_string() } else { s.state.clone() },
            failures: s.failures,
            successes: s.successes,
            cooldown_until: s.cooldown_until.map(|t| clock::fmt_sql(&t)),
            last_error_category: s.last_error_category.clone(),
            last_failure_at: Some(clock::fmt_sql(&now)),
            opened_at: s.opened_at.map(|t| clock::fmt_sql(&t)),
            updated_at: clock::fmt_sql(&now),
        };
        if let Err(e) = ops::health_put(&self.db, &row).await {
            tracing::warn!(breaker = name, error = %e, "could not persist adapter health");
        }
    }

    /// `Err(provider_cooling)` while the breaker is open.
    pub async fn check(&self, name: &str) -> Result<(), ToolError> {
        let s = self.load(name).await;
        let now = clock::now();
        let mut guard = s.lock();
        if guard.state != STATE_OPEN {
            return Ok(());
        }
        let until = guard.cooldown_until.unwrap_or(now);
        if now < until {
            let wait = (until - now).num_seconds().max(1) as u64;
            return Err(cooling(name, wait));
        }
        // Cooldown over: the first caller probes, the rest keep waiting.
        if guard.probing {
            return Err(cooling(name, 5));
        }
        guard.probing = true;
        Ok(())
    }

    /// Records an outcome. `category` is the tool error category on failure;
    /// errors that say nothing about the service are ignored.
    pub async fn record(&self, name: &str, ok: bool, category: Option<&str>) {
        let s = self.load(name).await;
        let now = clock::now();
        let mut changed = false;
        {
            let mut guard = s.lock();
            let was_probe = std::mem::take(&mut guard.probing);
            if ok {
                if guard.state == STATE_OPEN {
                    guard.state = STATE_CLOSED.to_string();
                    guard.cooldown_until = None;
                    guard.failures = 0;
                    guard.cooldown = COOLDOWN;
                    changed = true;
                }
                guard.successes += 1;
            } else {
                let Some(category) = category.filter(|c| counts_as_failure(c)) else { return };
                guard.failures += 1;
                guard.successes = 0;
                guard.last_error_category = Some(category.to_string());
                if was_probe {
                    guard.cooldown = guard.cooldown.saturating_mul(2).min(MAX_COOLDOWN);
                }
                // Opens after three consecutive failures; a failed probe of an
                // open breaker re-opens it at once.
                if guard.failures >= TRIP_AFTER || was_probe {
                    guard.cooldown_until = Some(now + chrono::Duration::from_std(guard.cooldown).unwrap_or_default());
                    if guard.state != STATE_OPEN {
                        guard.state = STATE_OPEN.to_string();
                        guard.opened_at = Some(now);
                    }
                    changed = true;
                }
            }
        }
        if changed {
            let snapshot = s.lock().clone();
            self.persist(name, &snapshot).await;
        }
    }

    /// State of every breaker touched in this process, by name.
    pub fn snapshot(&self) -> Vec<BreakerView> {
        let mut out: Vec<BreakerView> = self
            .states
            .iter()
            .map(|e| {
                let s = e.value().lock();
                BreakerView {
                    name: e.key().clone(),
                    state: if s.state.is_empty() { STATE_CLOSED.to_string() } else { s.state.clone() },
                    failures: s.failures,
                    successes: s.successes,
                    cooldown_until: s.cooldown_until.map(|t| clock::fmt_sql(&t)),
                    last_error_category: s.last_error_category.clone(),
                }
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    /// `(name, cooldown_until)` of the breakers that are open right now —
    /// told to agents up front so they pick another route instead of
    /// discovering the outage themselves.
    pub fn cooling(&self) -> Vec<(String, String)> {
        let now = clock::now();
        let mut out: Vec<(String, String)> = Vec::new();
        for e in &self.states {
            let s = e.value().lock();
            if s.state != STATE_OPEN {
                continue;
            }
            if let Some(until) = s.cooldown_until {
                if now < until {
                    out.push((e.key().clone(), clock::fmt_sql(&until)));
                }
            }
        }
        out.sort();
        out
    }
}

fn cooling(name: &str, wait: u64) -> ToolError {
    ToolError::new(categories::PROVIDER_COOLING, format!("{name} is cooling down after repeated failures"))
        .with_retry(wait)
        .with_hints(["try a different route or source for the same clue", "the cooldown is shared by all agents; retrying immediately will not help"])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn trips_after_three_failures_and_recovers_on_probe() {
        let db = Db::open_memory().await.unwrap();
        let b = Breakers::new(db.clone());
        let name = names::host("example.com");
        assert!(b.check(&name).await.is_ok());
        b.record(&name, false, Some(categories::NETWORK)).await;
        b.record(&name, false, Some(categories::BLOCKED_CAPTCHA)).await;
        // Errors that are about the request, not the service, do not count.
        b.record(&name, false, Some(categories::INVALID_URL)).await;
        assert!(b.check(&name).await.is_ok(), "two failures do not trip");
        b.record(&name, false, Some(categories::TIMEOUT)).await;
        let err = b.check(&name).await.unwrap_err();
        assert_eq!(err.category, categories::PROVIDER_COOLING);
        assert!(err.retry_after_seconds.unwrap_or(0) >= 590);
        assert_eq!(b.cooling().len(), 1);

        // The state is persisted, so a restart does not forget the cooldown.
        let fresh = Breakers::new(db);
        assert!(fresh.snapshot().is_empty(), "state is loaded lazily");
        assert_eq!(fresh.check(&name).await.unwrap_err().category, categories::PROVIDER_COOLING);

        // Cooldown over: the first caller probes, everybody else waits.
        fresh.load(&name).await.lock().cooldown_until = Some(clock::now() - chrono::Duration::seconds(1));
        assert!(fresh.check(&name).await.is_ok(), "first caller after the cooldown probes");
        assert_eq!(fresh.check(&name).await.unwrap_err().retry_after_seconds, Some(5));
        fresh.record(&name, true, None).await;
        assert!(fresh.check(&name).await.is_ok());
        let view = &fresh.snapshot()[0];
        assert_eq!((view.state.as_str(), view.failures, view.successes), (STATE_CLOSED, 0, 1));
        assert!(fresh.cooling().is_empty());

        // A failed probe re-opens with a longer cooldown each time.
        for _ in 0..TRIP_AFTER {
            fresh.record(&name, false, Some(categories::HTTP_5XX)).await;
        }
        let err = fresh.check(&name).await.unwrap_err();
        assert!((590..=600).contains(&err.retry_after_seconds.unwrap_or(0)), "third consecutive failure: base cooldown");
        fresh.load(&name).await.lock().cooldown_until = Some(clock::now() - chrono::Duration::seconds(1));
        assert!(fresh.check(&name).await.is_ok());
        fresh.record(&name, false, Some(categories::HTTP_5XX)).await;
        let err = fresh.check(&name).await.unwrap_err();
        assert!(err.retry_after_seconds.unwrap_or(0) > 1190, "a failed probe escalates: {:?}", err.retry_after_seconds);
        let row = ops::health_get(&fresh.db, &name).await.unwrap();
        assert_eq!((row.state.as_str(), row.failures), (STATE_OPEN, 4));
    }
}
