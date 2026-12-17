//! Port of recap.go's logic: spend accumulation, finished-state check, and goal recaps.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use sb_core::agent::{Agent, Snapshot};
use sb_core::hub::Hub;
use sb_core::types::{Meta, State};

/// Go's `spend` (agent.go): accumulates session costs, tracking unknown entries.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Spend {
    pub known: f64,
    pub some: bool,
    pub unknowns: bool,
}

impl Spend {
    pub fn add(&mut self, snap: &Snapshot) {
        if snap.cost_unknown {
            self.unknowns = true;
            return;
        }
        self.known += snap.cost;
        self.some = true;
    }

    pub fn unknown(&self) -> bool {
        self.unknowns && !self.some
    }
}

impl fmt::Display for Spend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.unknown() {
            return Ok(());
        }
        if self.unknowns {
            write!(f, "${:.2}+", self.known)
        } else {
            write!(f, "${:.2}", self.known)
        }
    }
}

/// Go's `shownCost(s Snapshot)` (agent.go).
pub fn shown_cost(s: &Snapshot) -> String {
    if s.cost_unknown || s.cost <= 0.0 {
        return String::new();
    }
    format!("${:.2}", s.cost)
}

/// Go's `finished(s State)` (cleanup.go): Interrupted is not finished because a restart
/// marks every mid-turn session interrupted.
pub fn finished(s: State) -> bool {
    matches!(s, State::Done | State::Ended | State::Failed)
}

pub const RECAP_W: f64 = 460.0;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GoalRecap {
    pub goal: String,
    pub cost: Spend,
    pub sessions: usize,
    pub files: usize,
    pub commits: usize,
    pub open: Vec<String>,
    pub failed: Vec<String>,
}

/// Go's `Hub.recapGoal`: summarizes cost, changed files, commits since first checkpoint,
/// and failed/open work for all sessions belonging to `goal`.
pub fn recap_goal(
    goal: &str,
    list: &[Arc<Agent>],
    open_work: impl Fn(&Arc<Agent>) -> String,
    changed_files: impl Fn(&Arc<Agent>) -> Vec<String>,
    rev_count: impl Fn(&Meta, &str, &str) -> Option<usize>,
) -> GoalRecap {
    let mut r = GoalRecap { goal: goal.to_string(), sessions: list.len(), ..Default::default() };
    let mut files: HashSet<String> = HashSet::new();
    let mut bases: HashMap<String, (Meta, String)> = HashMap::new();

    for a in list {
        let s = a.snapshot();
        r.cost.add(&s);
        let top = if !s.meta.worktree.is_empty() {
            s.meta.worktree.clone()
        } else {
            s.meta.repo.clone()
        };
        for p in changed_files(a) {
            files.insert(format!("{}\0{}\0{}", s.meta.host, top, p));
        }
        if s.state == State::Failed {
            r.failed.push(format!("{} failed", s.meta.title));
        }
        let left = open_work(a);
        if !left.is_empty() {
            r.open.push(format!("{} has {left}", s.meta.title));
        }
        let cp = sb_repo::first_checkpoint(&s.meta.checkpoints);
        if !top.is_empty() && !cp.is_empty() {
            let key = format!("{}\0{}", s.meta.host, top);
            let replace = match bases.get(&key) {
                None => true,
                Some((prev, _)) => s.meta.created < prev.created,
            };
            if replace {
                bases.insert(key, (s.meta.clone(), top));
            }
        }
    }
    r.files = files.len();
    for (m, top) in bases.values() {
        let cp = sb_repo::first_checkpoint(&m.checkpoints);
        if let Some(n) = rev_count(m, top, cp) {
            r.commits += n;
        }
    }
    let mut combined = r.failed.clone();
    combined.extend(r.open);
    r.open = combined;
    r
}

/// Go's `Hub.recaps`: returns recaps for every multi-session active goal whose sessions
/// have all finished, sorted by goal name.
pub fn recaps(
    hub: &Arc<Hub>,
    open_work: impl Fn(&Arc<Agent>) -> String,
    changed_files: impl Fn(&Arc<Agent>) -> Vec<String>,
    rev_count: impl Fn(&Meta, &str, &str) -> Option<usize>,
) -> Vec<GoalRecap> {
    let done_goals: HashSet<String> = hub.mu.lock().done_goals.keys().cloned().collect();
    let mut by_goal: BTreeMap<String, Vec<Arc<Agent>>> = BTreeMap::new();
    let mut all_done: HashMap<String, bool> = HashMap::new();

    for a in hub.agents() {
        if Arc::ptr_eq(&a, &hub.dispatcher) {
            continue;
        }
        let s = a.snapshot();
        if !s.meta.goal.is_empty() && !done_goals.contains(&s.meta.goal) {
            let entry = by_goal.entry(s.meta.goal.clone()).or_default();
            let was_empty = entry.is_empty();
            entry.push(a);
            let prev = *all_done.get(&s.meta.goal).unwrap_or(&false);
            all_done.insert(s.meta.goal.clone(), (was_empty || prev) && finished(s.state));
        }
    }

    let mut out = Vec::new();
    for (g, list) in by_goal {
        if *all_done.get(&g).unwrap_or(&false) && list.len() > 1 {
            out.push(recap_goal(&g, &list, &open_work, &changed_files, &rev_count));
        }
    }
    out.sort_by(|a, b| a.goal.cmp(&b.goal));
    out
}

/// Default local git `rev-list --count <cp>..HEAD` helper for `recaps`.
pub fn local_rev_count(m: &Meta, top: &str, cp: &str) -> Option<usize> {
    if !m.host.is_empty() || top.is_empty() || cp.is_empty() {
        return None;
    }
    let range = format!("{cp}..HEAD");
    let out = sb_repo::Direct::default().git(top, &["rev-list", "--count", &range]).ok()?;
    out.trim().parse().ok()
}

/// Changed files claimed by an agent (from `AgentInner.edited` and `Meta.shell`).
pub fn agent_changed_files(a: &Arc<Agent>) -> Vec<String> {
    let i = a.mu.lock();
    let mut files: Vec<String> = i.edited.keys().cloned().collect();
    for p in i.meta.shell.keys() {
        if !files.contains(p) {
            files.push(p.clone());
        }
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spend_formatting() {
        let mut sp = Spend::default();
        assert_eq!(sp.to_string(), "$0.00");
        sp.add(&Snapshot { cost_unknown: true, ..Default::default() });
        assert!(sp.unknown());
        assert_eq!(sp.to_string(), "");
        sp.add(&Snapshot { cost: 1.25, ..Default::default() });
        assert!(!sp.unknown());
        assert_eq!(sp.to_string(), "$1.25+");
    }

    #[test]
    fn recaps_only_include_finished_multi_session_active_goals() {
        let h = Hub::new(BTreeMap::new(), "");
        let mk = |title: &str, goal: &str, st: State, cost: f64| {
            let a = Agent::new(Arc::downgrade(&h), Meta { id: title.into(), title: title.into(), goal: goal.into(), ..Default::default() });
            {
                let mut i = a.mu.lock();
                i.state = st;
                i.cost = cost;
            }
            a
        };
        {
            let mut inner = h.mu.lock();
            inner.agents.push(mk("a1", "Ship SSO", State::Done, 0.4));
            inner.agents.push(mk("a2", "Ship SSO", State::Failed, 0.6));
            inner.agents.push(mk("b1", "InFlight", State::Done, 0.1));
            inner.agents.push(mk("b2", "InFlight", State::Working, 0.1));
            inner.agents.push(mk("c1", "Solo", State::Done, 0.2));
        }
        let rs = recaps(&h, |_| String::new(), |_| vec!["x.go".into()], |_, _, _| Some(2));
        assert_eq!(rs.len(), 1);
        assert_eq!(rs[0].goal, "Ship SSO");
        assert_eq!(rs[0].sessions, 2);
        assert_eq!(rs[0].files, 1); // deduplicated across host+top+path
        assert_eq!(rs[0].failed, vec!["a2 failed"]);
        assert_eq!(rs[0].open, vec!["a2 failed"]);
        assert_eq!(rs[0].cost.to_string(), "$1.00");
    }
}
