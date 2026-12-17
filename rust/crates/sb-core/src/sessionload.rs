//! Port of sessionload.go: per-session CPU/RSS usage, host load reports, and overload watching.

use crate::agent::{background, work_counts, Agent};
use crate::hub::Hub;
use crate::traits::HostState;
use crate::types::State;
use sb_hosts::Ctx;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

impl Agent {
    /// Go `a.pid()`.
    pub fn pid(&self) -> i32 {
        let p = self.mu.lock().p.clone();
        p.and_then(|p| p.hp.get().map(|hp| hp.pid())).unwrap_or(0)
    }
}

/// Go `sessionLoad`.
#[derive(Clone)]
pub struct SessionLoad {
    pub agent: Arc<Agent>,
    pub usage: sb_sys::Usage,
}

impl fmt::Display for SessionLoad {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = self.agent.snapshot();
        let short_id = &s.meta.id[..s.meta.id.len().min(8)];
        write!(
            f,
            "{} ({}, {}): {:.0}% CPU, {:.1} GB",
            s.meta.title,
            short_id,
            s.state,
            self.usage.cpu,
            (self.usage.rss as f64) / ((1u64 << 20) as f64)
        )?;
        if !self.usage.top.is_empty() {
            write!(f, ", busiest process {}", self.usage.top)?;
        }
        let c = work_counts(&background(&s.subs));
        if !c.is_empty() {
            write!(f, ", running {c} in the background")?;
        }
        Ok(())
    }
}

fn to_sys_usage(u: &sb_hosts::Usage) -> sb_sys::Usage {
    sb_sys::Usage { cpu: u.cpu, rss: u.rss, top: u.top.clone() }
}

fn to_sys_load(l: &sb_hosts::Load) -> sb_sys::Load {
    sb_sys::Load {
        load1: l.load1,
        load5: l.load5,
        load15: l.load15,
        cores: l.cores.max(0) as usize,
        mem_free: l.mem_free,
        pressure: l.pressure,
        swap: l.swap.clone(),
        by_cpu: l.by_cpu,
        cpu_busy: l.cpu_busy,
    }
}

impl Hub {
    /// Go `sessionLoads`.
    pub fn session_loads(&self, on: &str) -> Vec<SessionLoad> {
        let mut agents = Vec::new();
        let mut pids = Vec::new();
        for a in self.agents() {
            if a.snapshot().meta.host != on {
                continue;
            }
            let pid = a.pid();
            if pid != 0 {
                agents.push(a);
                pids.push(pid);
            }
        }
        if pids.is_empty() {
            return Vec::new();
        }
        let usage: HashMap<i32, sb_sys::Usage> = if let Some(host) = self.hosts().host_for(on) {
            let ctx = Ctx::background().with_timeout(Duration::from_secs(30));
            match host.usage(&ctx, &pids) {
                Ok(m) => m.iter().map(|(&k, v)| (k, to_sys_usage(v))).collect(),
                Err(_) => return Vec::new(),
            }
        } else if on.is_empty() {
            let procs = sb_sys::read_procs();
            pids.iter().map(|&pid| (pid, sb_sys::tree_usage(&procs, pid))).collect()
        } else {
            return Vec::new();
        };

        let mut out = Vec::new();
        for (a, pid) in agents.into_iter().zip(pids) {
            if let Some(u) = usage.get(&pid) {
                if u.rss > 0 {
                    out.push(SessionLoad { agent: a, usage: u.clone() });
                }
            }
        }
        out.sort_by(|x, y| ((y.usage.cpu - x.usage.cpu) as i64).cmp(&0));
        out
    }

    /// Go `loadReportFor`.
    pub fn load_report_for(&self, mut on: &str) -> anyhow::Result<String> {
        let hh = self.hosts();
        if on == hh.host_label("") {
            on = "";
        }
        if !on.is_empty() {
            hh.host_ready(on)?;
            return Ok(self.host_load_report(on));
        }
        let mut parts = vec![self.host_load_report("")];
        for name in self.busy_hosts() {
            parts.push(self.host_load_report(&name));
        }
        Ok(parts.join("\n\n"))
    }

    /// Go `busyHosts`.
    pub fn busy_hosts(&self) -> Vec<String> {
        let hh = self.hosts();
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for a in self.agents() {
            let s = a.snapshot();
            if s.meta.host.is_empty()
                || seen.contains(&s.meta.host)
                || !matches!(s.state, State::Working | State::Starting | State::NeedsYou)
            {
                continue;
            }
            if hh.host_state(&s.meta.host) == HostState::Connected {
                seen.insert(s.meta.host.clone());
                out.push(s.meta.host);
            }
        }
        out.sort();
        out
    }

    /// Go `loadOf`.
    pub fn load_of(&self, on: &str) -> anyhow::Result<sb_sys::Load> {
        if on.is_empty() {
            return Ok(sb_sys::read_load());
        }
        let host = self
            .hosts()
            .host_for(on)
            .ok_or_else(|| anyhow::anyhow!("{on}: host unreachable"))?;
        let ctx = Ctx::background().with_timeout(Duration::from_secs(30));
        let l = host.load(&ctx)?;
        Ok(to_sys_load(&l))
    }

    /// Go `hostLoadReport`.
    pub fn host_load_report(&self, on: &str) -> String {
        let name = if on.is_empty() { "The machine".to_string() } else { format!("Host {on}") };
        let s = match self.load_of(on) {
            Ok(s) => s,
            Err(err) => return format!("{name}: could not read its load: {err}."),
        };
        let there = if on.is_empty() { "" } else { " there" };
        let mut b = format!("{name}: {s}.\n");
        if s.overloaded() {
            b.push_str(&format!("It is overloaded. Do not start sessions{there} until it recovers.\n"));
        } else if !s.calm() {
            b.push_str(&format!("It is busy. Start at most one session{there} that builds or tests.\n"));
        } else {
            b.push_str("It has room.\n");
        }
        let ls = self.session_loads(on);
        if ls.is_empty() {
            if on.is_empty() {
                b.push_str("No session has a running process.");
            } else {
                b.push_str("No session there has a running process.");
            }
            return b;
        }
        b.push_str("Sessions with a running process, busiest first:\n");
        for l in &ls {
            b.push_str(&format!("- {l}\n"));
        }
        b.trim().to_string()
    }

    /// Go `watchLoad`: background loop reporting overload/recovery to scripts and the dispatcher.
    pub fn watch_load(self: &Arc<Self>) {
        let h = Arc::downgrade(self);
        std::thread::spawn(move || {
            let mut watches: HashMap<String, sb_sys::LoadWatch> = HashMap::new();
            loop {
                std::thread::sleep(Duration::from_secs(15));
                let Some(hub) = h.upgrade() else { return };
                let mut targets = vec![String::new()];
                targets.extend(hub.busy_hosts());
                for on in targets {
                    let w = watches.entry(on.clone()).or_default();
                    let Ok(s) = hub.load_of(&on) else { continue };
                    let mut msg = w.step(&s);
                    if msg.is_empty() || (on.is_empty() && !hub.any_working()) {
                        continue;
                    }
                    if !on.is_empty() {
                        msg = msg.replacen("The machine", &format!("Host {on}"), 1);
                    }
                    let heavy: Vec<String> = hub.session_loads(&on).into_iter().take(3).map(|l| l.to_string()).collect();
                    if !heavy.is_empty() {
                        msg.push_str(" Busiest sessions: ");
                        msg.push_str(&heavy.join("; "));
                        msg.push('.');
                    }
                    let mut extra = serde_json::Map::new();
                    extra.insert("host".into(), serde_json::Value::String(on));
                    extra.insert("message".into(), serde_json::Value::String(msg.clone()));
                    if s.overloaded() {
                        hub.scripts().event("overloaded", None, Some(extra));
                    } else {
                        hub.scripts().event("recovered", None, Some(extra));
                    }
                    hub.mu.lock().reports.push(msg);
                    hub.flush_reports();
                }
            }
        });
    }

    /// Go `anyWorking`.
    pub fn any_working(&self) -> bool {
        for a in self.agents() {
            if Arc::ptr_eq(&a, &self.dispatcher) {
                continue;
            }
            let st = a.snapshot();
            if st.meta.host.is_empty() && matches!(st.state, State::Working | State::Starting) {
                return true;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watch_load_spawns_without_blocking() {
        let hub = Hub::new(Default::default(), "");
        let t0 = std::time::Instant::now();
        hub.watch_load();
        assert!(t0.elapsed() < Duration::from_secs(1), "watch_load blocked caller thread");
    }
}
