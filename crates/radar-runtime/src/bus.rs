//! Wake-up notifications (design doc 02 §6).
//!
//! Facts live in the database (`events`, `clues`, `offers`); the bus only
//! tells the dispatcher and the web UI that something changed. A lost
//! notification costs nothing: the dispatcher polls every 250 ms and every
//! reader reloads from the tables.

use std::sync::Arc;
use std::time::Duration;

use radar_core::clock;
use serde::Serialize;
use tokio::sync::{broadcast, Notify};

#[derive(Clone, Debug, Serialize)]
pub struct Notice {
    /// `task` (task state changed), `phase` (run phase changed), `report`,
    /// `evidence`, `llm`, `status`.
    pub kind: &'static str,
    pub run_id: Option<String>,
    pub at: String,
}

#[derive(Clone)]
pub struct EventBus {
    tx: broadcast::Sender<Notice>,
    wake: Arc<Notify>,
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new(1024)
    }
}

impl EventBus {
    pub fn new(capacity: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity.max(16));
        Self { tx, wake: Arc::new(Notify::new()) }
    }

    /// Fans out to subscribers and wakes the dispatcher.
    pub fn notify(&self, kind: &'static str, run_id: Option<&str>) {
        let _ = self.tx.send(Notice { kind, run_id: run_id.map(str::to_string), at: clock::fmt_sql(&clock::now()) });
        // `notify_one` keeps a permit for a waiter that is not polling yet.
        self.wake.notify_one();
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Notice> {
        self.tx.subscribe()
    }

    /// Returns when notified or after `timeout`, whichever comes first.
    pub async fn wait(&self, timeout: Duration) {
        let _ = tokio::time::timeout(timeout, self.wake.notified()).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn notifications_reach_subscribers_and_the_dispatcher() {
        let bus = EventBus::new(8);
        let mut rx = bus.subscribe();
        bus.notify("task", Some("run-1"));
        let n = rx.recv().await.unwrap();
        assert_eq!(n.kind, "task");
        assert_eq!(n.run_id.as_deref(), Some("run-1"));
        bus.notify("phase", None);
        let started = tokio::time::Instant::now();
        bus.wait(Duration::from_secs(5)).await;
        assert!(started.elapsed() < Duration::from_secs(1), "wait returns as soon as notified");
        let started = tokio::time::Instant::now();
        bus.wait(Duration::from_millis(30)).await;
        assert!(started.elapsed() >= Duration::from_millis(30), "and times out when nothing happens");
    }
}
