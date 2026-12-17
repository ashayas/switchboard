//! Port of menubar.go: macOS/tray status bar item showing sessions needing attention,
//! plus `plain_tool`, `pending_detail`, and `wrap_command` helpers.

use std::collections::BTreeMap;
use std::sync::Arc;

use caution::{MenuItem, StatusItem, StatusSpan, Tone};
use sb_core::providers::provider_name;
use sb_core::{Agent, Pending, Snapshot, State};

use crate::measure::expand_tabs;
use crate::view::{clip, View};

pub const MENU_BAR_IDLE: &[u8] = include_bytes!("../assets/menubar-idle.png");
pub const MENU_BAR_WAIT: &[u8] = include_bytes!("../assets/menubar-wait.png");

pub const BAR_COLS: usize = 80;
pub const BAR_CMD_LINES: usize = 8;
pub const BAR_ASK_LINES: usize = 4;
pub const BAR_OPEN_LABEL: &str = "Open in Switchboard";

/// Port of Go `plainTool(tool, sum)` (tile.go).
pub fn plain_tool(tool: &str, sum: &str) -> String {
    let verb = match tool {
        "Read" => "read",
        "Grep" => "search for",
        "Glob" => "find files",
        "Edit" | "MultiEdit" => "edit",
        "Write" => "write",
        "Bash" => "run",
        "WebFetch" => "fetch",
        "WebSearch" => "search the web for",
        "Task" | "Agent" => "start a helper:",
        _ => "",
    };
    let s = if verb.is_empty() {
        format!("use {tool} {sum}")
    } else {
        format!("{verb} {sum}")
    };
    s.trim().to_string()
}

/// Port of Go `pendingDetail(p)` (tile.go).
pub fn pending_detail(p: &Pending) -> String {
    if let Some(cmd) = p.input.get("command").and_then(|v| v.as_str()) {
        return cmd.to_string();
    }
    p.summary.clone()
}

/// Port of Go `wrapCommand(text, cols, limit)` (tile.go).
pub fn wrap_command(text: &str, cols: usize, limit: usize) -> (Vec<String>, bool) {
    let mut lines = Vec::new();
    let expanded = expand_tabs(text);
    for para in expanded.trim_end_matches('\n').split('\n') {
        let mut r: Vec<char> = para.chars().collect();
        while r.len() > cols {
            let mut cut = cols;
            for i in (cols / 2 + 1..=cols).rev() {
                if r[i] == ' ' {
                    cut = i + 1;
                    break;
                }
            }
            let head: String = r[..cut].iter().collect();
            lines.push(head.trim_end_matches(' ').to_string());
            r = r[cut..].to_vec();
        }
        lines.push(r.into_iter().collect());
    }
    if limit > 0 && lines.len() > limit {
        lines.truncate(limit);
        let mut last: Vec<char> = lines[limit - 1].chars().collect();
        if last.len() >= cols {
            last.truncate(cols.saturating_sub(1));
        }
        let mut s: String = last.into_iter().collect();
        s.push('…');
        lines[limit - 1] = s;
        return (lines, true);
    }
    (lines, false)
}

#[derive(Clone)]
pub struct BarSession {
    pub a: Arc<Agent>,
    pub req_id: String,
    pub title: String,
    pub lines: Vec<String>,
    pub picks: Vec<BarPick>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BarPick {
    pub label: String,
    pub allow: bool,
    pub answers: BTreeMap<String, String>,
    pub open: bool,
}

impl BarSession {
    fn key_part(&self) -> String {
        format!(
            "{}:{}:{}:{:?}:{:?}",
            self.a.uid, self.req_id, self.title, self.lines, self.picks
        )
    }
}

/// Port of Go `barSessions(agents, snaps)` (menubar.go).
pub fn bar_sessions(agents: &[Arc<Agent>], snaps: &[Snapshot]) -> Vec<BarSession> {
    let mut out = Vec::new();
    for (i, s) in snaps.iter().enumerate() {
        if s.state != State::NeedsYou || s.pending.is_empty() {
            continue;
        }
        let p = &s.pending[0];
        let mut title = clip(&s.meta.title, 60);
        if title.is_empty() {
            title = provider_name(&s.meta.provider).to_string();
        }
        let mut b = BarSession {
            a: agents[i].clone(),
            req_id: p.req_id.clone(),
            title,
            lines: Vec::new(),
            picks: Vec::new(),
        };
        let open = BarPick {
            label: BAR_OPEN_LABEL.to_string(),
            allow: false,
            answers: BTreeMap::new(),
            open: true,
        };
        if s.meta.cloud.is_some() || p.tool == "ExitPlanMode" {
            b.picks = vec![open];
        } else if p.questions.is_empty() {
            let (lines, cut) = wrap_command(&pending_detail(p), BAR_COLS, BAR_CMD_LINES);
            let mut all = vec![format!("Wants to {}", plain_tool(&p.tool, ""))];
            all.extend(lines);
            b.lines = all;
            if cut {
                b.picks = vec![
                    BarPick {
                        label: "Deny".to_string(),
                        allow: false,
                        answers: BTreeMap::new(),
                        open: false,
                    },
                    open,
                ];
            } else {
                b.picks = vec![
                    BarPick {
                        label: "Allow".to_string(),
                        allow: true,
                        answers: BTreeMap::new(),
                        open: false,
                    },
                    BarPick {
                        label: "Deny".to_string(),
                        allow: false,
                        answers: BTreeMap::new(),
                        open: false,
                    },
                ];
            }
        } else if p.questions.len() == 1
            && !p.questions[0].multi_select
            && !p.questions[0].options.is_empty()
        {
            let q = &p.questions[0];
            let (lines, _) = wrap_command(&q.question, BAR_COLS, BAR_ASK_LINES);
            b.lines = lines;
            for o in &q.options {
                let mut answers = BTreeMap::new();
                answers.insert(q.question.clone(), o.label.clone());
                b.picks.push(BarPick {
                    label: clip(&o.label, BAR_COLS),
                    allow: true,
                    answers,
                    open: false,
                });
            }
        } else {
            if p.questions.len() == 1 {
                let (lines, _) = wrap_command(&p.questions[0].question, BAR_COLS, BAR_ASK_LINES);
                b.lines = lines;
            }
            b.picks = vec![open];
        }
        out.push(b);
    }
    out
}

impl View {
    /// Port of Go `(v *View) syncMenuBar()` (menubar.go).
    pub fn sync_menu_bar(&mut self) {
        let Some(s) = self.s.clone() else {
            return;
        };
        if !self.native {
            return;
        }
        if !self.set.menu_bar {
            if !self.bar_key.is_empty() {
                self.bar_key.clear();
                s.set_status_item(None);
            }
            return;
        }
        let mut agents = vec![self.hub.dispatcher.clone()];
        let mut snaps = vec![self.hub.dispatcher.snapshot()];
        for a in &self.order {
            if let Some(snap) = self
                .hooks
                .wall
                .as_ref()
                .and_then(|h| h.tile_snap(self, a))
            {
                agents.push(a.clone());
                snaps.push(snap);
            }
        }
        let sessions = bar_sessions(&agents, &snaps);
        let key = sessions
            .iter()
            .map(BarSession::key_part)
            .collect::<Vec<_>>()
            .join("|");
        if key == self.bar_key {
            return;
        }
        self.bar_key = key;
        let mut items = Vec::new();
        for b in &sessions {
            let mut sub = Vec::new();
            for l in &b.lines {
                sub.push(MenuItem {
                    title: l.clone(),
                    ..Default::default()
                });
            }
            if !sub.is_empty() {
                sub.push(MenuItem::sep());
            }
            for p in &b.picks {
                let cb = self.bar_picked(b.clone(), p.clone());
                sub.push(MenuItem::new(&p.label, cb));
            }
            items.push(MenuItem::submenu(&b.title, sub));
        }
        if !items.is_empty() {
            items.push(MenuItem::sep());
        }
        let s_open = s.clone();
        items.push(MenuItem::new("Open Switchboard", move || {
            s_open.show_window();
        }));
        let mut si = StatusItem {
            image: MENU_BAR_IDLE.to_vec(),
            template: true,
            items,
            ..Default::default()
        };
        if !sessions.is_empty() {
            let n = sessions.len().to_string();
            si.image = MENU_BAR_WAIT.to_vec();
            si.title = n.clone();
            si.spans = vec![StatusSpan::new(n, Tone::Warn)];
        }
        s.set_status_item(Some(si));
    }

    fn bar_picked(&self, b: BarSession, p: BarPick) -> Box<dyn Fn()> {
        if p.open {
            let me = self.weak();
            let a = b.a;
            return Box::new(move || {
                if let Some(v) = me.upgrade() {
                    let mut v = v.borrow_mut();
                    if let Some(s) = &v.s {
                        s.show_window();
                    }
                    if let Some(h) = v.hooks.focus.clone() {
                        h.open_focus(&mut v, &a);
                    }
                }
            });
        }
        let a = b.a;
        let req_id = b.req_id;
        let allow = p.allow;
        let answers = p.answers;
        Box::new(move || {
            answer_agent(&a, &req_id, allow, false, &answers);
        })
    }
}

/// Dispatches an answer to an agent's pending request using `Agent`'s driver (Go `a.Answer`).
pub fn answer_agent(
    a: &Arc<Agent>,
    req_id: &str,
    allow: bool,
    always: bool,
    answers: &BTreeMap<String, String>,
) {
    let pending = {
        let mut inner = a.mu.lock();
        let pos = inner.pending.iter().position(|p| p.req_id == req_id);
        pos.map(|i| inner.pending.remove(i))
    };
    let Some(p) = pending else { return };
    if let Some(decide) = &p.decide {
        decide(allow);
        a.changed();
        return;
    }
    a.drv().answer(a, &p, allow, always, answers, "");
    a.changed();
}
