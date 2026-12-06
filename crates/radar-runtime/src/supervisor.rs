//! The non-AI supervisor (design doc 02 §7).
//!
//! It watches every tool call of one task execution through fingerprints
//! (`tool | normalised target | semantic arguments`). Progress means an
//! observable change — new content, more readable items, a new URL read —
//! and is reported by the tool layer; repeating an explanation is not.
//! Thresholds and the final decision belong to this code. A model may help
//! judge semantic similarity elsewhere, but it never lowers a threshold.
//!
//! Levels: 1 inject guidance, 2 block the fingerprints and order a new plan,
//! 3 terminate. Hard limits (deadline, budget, cancellation) terminate
//! directly without walking through the levels.

use std::collections::{HashMap, HashSet, VecDeque};

/// What the agent loop must do after one observed call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Continue,
    /// Level 1: the text is injected into the context as a user message.
    Correct(String),
    /// Level 2: the fingerprints are blocked; the text orders a new plan.
    Replan { block: Vec<String>, message: String },
    /// Level 3: cancel the task.
    Terminate(String),
}

#[derive(Debug)]
pub struct Supervisor {
    max_repeat: u32,
    max_no_progress: u32,
    max_interventions: u32,
    counts: HashMap<String, u32>,
    blocked: HashSet<String>,
    no_progress: u32,
    interventions: u32,
    /// Fingerprints of the most recent calls that made no progress.
    trail: VecDeque<String>,
}

impl Supervisor {
    pub fn new(max_repeat: u32, max_no_progress: u32, max_interventions: u32, blocked: impl IntoIterator<Item = String>) -> Self {
        Self {
            max_repeat: max_repeat.max(1),
            max_no_progress: max_no_progress.max(1),
            max_interventions: max_interventions.max(1),
            counts: HashMap::new(),
            blocked: blocked.into_iter().collect(),
            no_progress: 0,
            interventions: 0,
            trail: VecDeque::new(),
        }
    }

    pub fn is_blocked(&self, fingerprint: &str) -> bool {
        self.blocked.contains(fingerprint)
    }

    pub fn blocked(&self) -> Vec<String> {
        self.blocked.iter().cloned().collect()
    }

    pub fn interventions(&self) -> u32 {
        self.interventions
    }

    /// Observes one finished call. `what` is a short human description of the
    /// call for the injected message.
    pub fn observe(&mut self, fingerprint: &str, progress: bool, what: &str) -> Verdict {
        if progress {
            self.no_progress = 0;
            self.trail.clear();
            return Verdict::Continue;
        }
        self.no_progress += 1;
        let seen = { let c = self.counts.entry(fingerprint.to_string()).or_default(); *c += 1; *c };
        self.trail.push_back(fingerprint.to_string());
        while self.trail.len() > 6 {
            self.trail.pop_front();
        }

        let repeated = seen >= self.max_repeat;
        let ping_pong = self.ping_pong();
        let stalled = self.no_progress >= self.max_no_progress;
        if !(repeated || ping_pong || stalled) {
            return Verdict::Continue;
        }

        let anomalies: Vec<String> = [
            repeated.then(|| format!("同一动作「{what}」已无进展地重复 {seen} 次")),
            ping_pong.then(|| "在几个动作之间往返（A/B 循环）且没有新证据".to_string()),
            stalled.then(|| format!("连续 {} 次调用没有产生任何新证据", self.no_progress)),
        ]
        .into_iter()
        .flatten()
        .collect();
        self.interventions += 1;
        if self.interventions > self.max_interventions {
            return Verdict::Terminate(format!("监督器终止：已纠偏 {} 次仍然循环（{}）", self.max_interventions, anomalies.join("；")));
        }
        // The agent gets a fresh window after each intervention.
        self.no_progress = 0;
        if self.interventions == 1 {
            self.trail.clear();
            return Verdict::Correct(format!(
                "【系统纠偏 · 第 1 级】检测到：{}。当前方法已被证明无效，不要再重复。请换一条不同的路径（其他页面、其他来源、官方公告、搜索摘要、订阅源、GitHub 等）；如果所有可行方法都已尝试，请如实提交结果并说明覆盖缺口。",
                anomalies.join("；")
            ));
        }
        let mut block = Vec::new();
        if repeated {
            block.push(fingerprint.to_string());
        }
        if ping_pong {
            for f in &self.trail {
                if !block.contains(f) {
                    block.push(f.clone());
                }
            }
        }
        for f in &block {
            self.blocked.insert(f.clone());
        }
        self.trail.clear();
        Verdict::Replan {
            block,
            message: format!(
                "【系统重规划 · 第 2 级】检测到：{}。上述动作已被程序屏蔽，再次调用会被直接拒绝。保留你已有的上下文与预算，重新规划：列出尚未完成的目标，选择一条与已屏蔽动作本质不同的路径；无法完成时如实提交并说明缺口。",
                anomalies.join("；")
            ),
        }
    }

    /// A, B, A, B or A, B, C, A, B, C at the end of the trail.
    fn ping_pong(&self) -> bool {
        let t: Vec<&String> = self.trail.iter().collect();
        let cycle = |period: usize| -> bool {
            if t.len() < period * 2 {
                return false;
            }
            let (head, tail) = t.split_at(t.len() - period * 2);
            let _ = head;
            tail[..period] == tail[period..] && tail[..period].iter().collect::<HashSet<_>>().len() == period
        };
        cycle(2) || cycle(3)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sup() -> Supervisor {
        Supervisor::new(3, 5, 2, [])
    }

    #[test]
    fn progress_resets_the_window_and_never_intervenes() {
        let mut s = sup();
        for i in 0..50 {
            assert_eq!(s.observe(&format!("fetch|{i}"), true, "fetch"), Verdict::Continue);
        }
        assert_eq!(s.interventions(), 0);
    }

    #[test]
    fn repeated_calls_escalate_correct_replan_terminate() {
        let mut s = sup();
        assert_eq!(s.observe("fetch|a", false, "fetch a"), Verdict::Continue);
        assert_eq!(s.observe("fetch|a", false, "fetch a"), Verdict::Continue);
        match s.observe("fetch|a", false, "fetch a") {
            Verdict::Correct(m) => assert!(m.contains("第 1 级") && m.contains("3 次"), "{m}"),
            other => panic!("expected level 1, got {other:?}"),
        }
        assert!(!s.is_blocked("fetch|a"), "level 1 only advises");
        match s.observe("fetch|a", false, "fetch a") {
            Verdict::Replan { block, message } => {
                assert_eq!(block, vec!["fetch|a".to_string()]);
                assert!(message.contains("第 2 级"));
            }
            other => panic!("expected level 2, got {other:?}"),
        }
        assert!(s.is_blocked("fetch|a"));
        match s.observe("fetch|a", false, "fetch a") {
            Verdict::Terminate(m) => assert!(m.contains("终止"), "{m}"),
            other => panic!("expected level 3, got {other:?}"),
        }
        assert_eq!(s.interventions(), 3);
    }

    #[test]
    fn ping_pong_between_different_actions_is_detected() {
        // A high repeat threshold so only the A/B pattern triggers here.
        let mut s = Supervisor::new(10, 5, 2, []);
        for f in ["a", "b", "a"] {
            assert_eq!(s.observe(f, false, f), Verdict::Continue);
        }
        match s.observe("b", false, "b") {
            Verdict::Correct(m) => assert!(m.contains("往返"), "{m}"),
            other => panic!("expected level 1 for the A/B loop, got {other:?}"),
        }
        // Second round of the same loop: the actions are blocked for good.
        for f in ["a", "b", "a"] {
            assert_eq!(s.observe(f, false, f), Verdict::Continue);
        }
        match s.observe("b", false, "b") {
            Verdict::Replan { block, .. } => assert_eq!(block.len(), 2, "both sides of the loop are blocked"),
            other => panic!("expected level 2, got {other:?}"),
        }
        assert!(s.is_blocked("a") && s.is_blocked("b"));
    }

    #[test]
    fn a_stalled_agent_is_corrected_and_blocking_persists() {
        let mut s = Supervisor::new(3, 3, 1, ["old|action".to_string()]);
        assert!(s.is_blocked("old|action"), "fingerprints blocked by an earlier execution stay blocked");
        for i in 0..2 {
            assert_eq!(s.observe(&format!("x|{i}"), false, "x"), Verdict::Continue);
        }
        match s.observe("x|9", false, "x") {
            Verdict::Correct(m) => assert!(m.contains("连续 3 次")),
            other => panic!("expected level 1, got {other:?}"),
        }
        // max_interventions = 1: the next anomaly is the hard stop.
        for i in 0..2 {
            assert_eq!(s.observe(&format!("y|{i}"), false, "y"), Verdict::Continue);
        }
        assert!(matches!(s.observe("y|9", false, "y"), Verdict::Terminate(_)));
    }
}
