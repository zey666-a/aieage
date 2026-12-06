//! Run budgets in "model call slots" (design doc 02 §10).
//!
//! Every real model call takes one slot from the pool of the task that made
//! it. Pools are separate so exploration can never spend the budget that
//! belongs to base checks: `基础池 = N × MAX_AGENT_STEPS`,
//! `探索池 = 基础池 × EXPLORATION_BUDGET_PERCENT / BASE_TASK_BUDGET_PERCENT`,
//! `保留池 = 基础池 × (100 − BASE − EXPLORATION) / BASE_TASK_BUDGET_PERCENT`.

use std::sync::atomic::{AtomicI64, Ordering};

use radar_db::repo::runs::pool;
use serde_json::{json, Value};

fn index(name: &str) -> usize {
    match name {
        pool::EXPLORE => 1,
        pool::RESERVE => 2,
        _ => 0,
    }
}

#[derive(Debug)]
pub struct BudgetPools {
    totals: [i64; 3],
    used: [AtomicI64; 3],
}

impl BudgetPools {
    pub fn plan(base_tasks: i64, max_steps: i64, base_pct: u32, explore_pct: u32) -> Self {
        let base = (base_tasks.max(1) * max_steps.max(1)).max(1);
        let denom = i64::from(base_pct.clamp(1, 100));
        let explore = base * i64::from(explore_pct.min(100)) / denom;
        let reserve = (base * (100 - i64::from(base_pct.min(100)) - i64::from(explore_pct.min(100))) / denom).max(0);
        Self::from_values(base, explore, reserve)
    }

    pub fn from_values(base: i64, explore: i64, reserve: i64) -> Self {
        Self {
            totals: [base.max(0), explore.max(0), reserve.max(0)],
            used: [AtomicI64::new(0), AtomicI64::new(0), AtomicI64::new(0)],
        }
    }

    /// Restores the used counters (after reading the persisted snapshot).
    pub fn restore_used(&self, base: i64, explore: i64, reserve: i64) {
        for (i, u) in [base, explore, reserve].into_iter().enumerate() {
            self.used[i].store(u.clamp(0, self.totals[i]), Ordering::SeqCst);
        }
    }

    /// Takes one slot; `false` when the pool is exhausted.
    pub fn take(&self, name: &str) -> bool {
        let i = index(name);
        self.used[i].fetch_update(Ordering::SeqCst, Ordering::SeqCst, |u| (u < self.totals[i]).then_some(u + 1)).is_ok()
    }

    /// Gives a slot back (a call the provider never accepted).
    pub fn release(&self, name: &str) {
        let i = index(name);
        let _ = self.used[i].fetch_update(Ordering::SeqCst, Ordering::SeqCst, |u| (u > 0).then_some(u - 1));
    }

    pub fn total(&self, name: &str) -> i64 {
        self.totals[index(name)]
    }

    pub fn used(&self, name: &str) -> i64 {
        self.used[index(name)].load(Ordering::SeqCst)
    }

    pub fn remaining(&self, name: &str) -> i64 {
        (self.total(name) - self.used(name)).max(0)
    }

    pub fn exhausted(&self) -> bool {
        (0..3).all(|i| self.used[i].load(Ordering::SeqCst) >= self.totals[i])
    }

    pub fn snapshot(&self) -> Value {
        json!({
            "unit": "model_call_slots",
            "base": self.entry(pool::BASE),
            "explore": self.entry(pool::EXPLORE),
            "reserve": self.entry(pool::RESERVE),
        })
    }

    fn entry(&self, name: &str) -> Value {
        json!({ "total": self.total(name), "used": self.used(name), "remaining": self.remaining(name) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pools_follow_the_spec_and_never_overlap() {
        // 10 base tasks × 40 steps = 400; explore 20 %, base 55 % → 145;
        // the rest of the allowance → 181 (integer division).
        let p = BudgetPools::plan(10, 40, 55, 20);
        assert_eq!(p.total(pool::BASE), 400);
        assert_eq!(p.total(pool::EXPLORE), 145);
        assert_eq!(p.total(pool::RESERVE), 181);
        for _ in 0..145 {
            assert!(p.take(pool::EXPLORE));
        }
        assert!(!p.take(pool::EXPLORE), "explore pool is exhausted");
        assert_eq!(p.remaining(pool::BASE), 400, "spending explore never touches base");
        assert_eq!(p.remaining(pool::RESERVE), 181);
        p.release(pool::EXPLORE);
        assert_eq!(p.remaining(pool::EXPLORE), 1);
        assert!(p.take(pool::EXPLORE));
        for _ in 0..200 {
            p.release(pool::EXPLORE);
        }
        assert_eq!(p.used(pool::EXPLORE), 0, "release never goes below zero");
        assert_eq!(p.remaining(pool::EXPLORE), 145);
    }

    #[test]
    fn snapshot_restores_used_counters() {
        let p = BudgetPools::plan(2, 10, 50, 25);
        p.take(pool::BASE);
        p.restore_used(5, 1, 0);
        let s = p.snapshot();
        assert_eq!(s["base"]["used"], 5);
        assert_eq!(s["base"]["remaining"], 15);
        assert_eq!(s["explore"]["total"], 10);
        assert_eq!(s["reserve"]["total"], 10);
        assert_eq!(p.remaining(pool::RESERVE), 10);
    }
}
