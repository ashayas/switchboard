//! Port of subview.go (and subview_test.go): the read-only view of a sub-agent, background
//! command or monitor, sliding over the focus view and tailing its JSONL transcript or log file.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use caution::{dock_panel, hstack, label, panel, scroll, vstack, Align, Dock, Node, A};
use sb_core::time::clock;
use sb_core::{Agent, AgentInner, Entry, EntryKind, Hub, Meta, State, Sub};
use serde_json::Value;

use crate::focus::{elapsed, hints, FocusView, UiHost};
use crate::focus_head::{HEAD_EDGE, HEAD_LEFT, HEAD_ROW_GAP};
use crate::icons::IC_BACK;
use crate::measure::icon_button;
use crate::view::{clip, View};

/// Go `subKeep`: rows kept in a command's log view.
pub const SUB_KEEP: usize = 200;
/// Go `subBackLog`: bytes of an output file read on first open.
pub const SUB_BACK_LOG: i64 = 256 << 10;
/// Go `subSlide`.
pub const SUB_SLIDE: Duration = Duration::from_millis(220);

/// Go `subAgentFile`: the transcript of the sub-agent started by `tool_use_id`, from the
/// `*.meta.json` files Claude Code writes beside them.
pub fn sub_agent_file(metas: &BTreeMap<String, Vec<u8>>, tool_use_id: &str) -> String {
    #[derive(serde::Deserialize)]
    struct M {
        #[serde(rename = "toolUseId", default)]
        tool_use_id: String,
    }
    for (name, b) in metas {
        if let Ok(m) = serde_json::from_slice::<M>(b) {
            if m.tool_use_id == tool_use_id {
                return name.strip_suffix(".meta.json").unwrap_or(name).to_string() + ".jsonl";
            }
        }
    }
    String::new()
}

/// What [`SubTail::poll`] needs from a host: Go `host.Host.Stat` (size only) and `ReadAt`.
/// Local files use [`LocalFiles`]; remote hosts plug in their transport.
pub trait TailFiles: Send + Sync {
    fn size(&self, file: &str) -> io::Result<i64>;
    fn read_at(&self, file: &str, off: i64, n: usize) -> io::Result<Vec<u8>>;
}

/// [`TailFiles`] over the local file system.
pub struct LocalFiles;

impl TailFiles for LocalFiles {
    fn size(&self, file: &str) -> io::Result<i64> {
        Ok(std::fs::metadata(file)?.len() as i64)
    }
    fn read_at(&self, file: &str, off: i64, n: usize) -> io::Result<Vec<u8>> {
        use std::io::{Read, Seek, SeekFrom};
        let mut f = std::fs::File::open(file)?;
        f.seek(SeekFrom::Start(off as u64))?;
        let mut b = Vec::with_capacity(n);
        f.take(n as u64).read_to_end(&mut b)?;
        Ok(b)
    }
}

/// Go `subTail`: follows a growing JSONL or log file.
#[derive(Clone, Debug, Default)]
pub struct SubTail {
    /// Host name (`""` = this machine).
    pub on: String,
    pub file: String,
    pub backlog: i64,
    pub off: i64,
    pub part: Vec<u8>,
}

impl SubTail {
    /// Go `poll`: the complete lines written since the last call, and whether the file was
    /// truncated (so the caller starts over).
    pub fn poll(&mut self, fs: &dyn TailFiles) -> (Vec<Vec<u8>>, bool, io::Result<()>) {
        let mut lines = Vec::new();
        let mut reset = false;
        let size = match fs.size(&self.file) {
            Ok(s) => s,
            Err(e) => return (Vec::new(), false, Err(e)),
        };
        if size < self.off {
            self.off = 0;
            self.part.clear();
            reset = true;
        }
        let mut skip = false;
        if self.off == 0 && self.backlog > 0 && size > self.backlog {
            self.off = size - self.backlog;
            skip = true;
        }
        while self.off < size {
            let b = match fs.read_at(&self.file, self.off, (size - self.off).min(1 << 20) as usize) {
                Ok(b) if !b.is_empty() => b,
                Ok(_) => return (lines, reset, Ok(())),
                Err(e) => return (lines, reset, Err(e)),
            };
            self.off += b.len() as i64;
            let mut buf = std::mem::take(&mut self.part);
            buf.extend_from_slice(&b);
            let Some(end) = buf.iter().rposition(|&c| c == b'\n') else {
                self.part = buf;
                continue;
            };
            self.part = buf[end + 1..].to_vec();
            let mut got: Vec<Vec<u8>> = buf[..end].split(|&c| c == b'\n').map(<[u8]>::to_vec).collect();
            if skip {
                got.remove(0);
                skip = false;
            }
            lines.extend(got);
        }
        (lines, reset, Ok(()))
    }
}

/// Go `subKind`: the word for a sub's kind.
pub fn sub_kind(kind: &str, bg: bool) -> &'static str {
    if kind == "agent" && !bg {
        return "Helper";
    }
    match kind {
        "agent" => "Agent",
        "command" => "Command",
        "monitor" => "Monitor",
        _ => "",
    }
}

/// Go `subsViewable`: only local-transcript Claude sessions can open their subs.
pub fn subs_viewable(cloud: bool, provider: &str) -> bool {
    !cloud && (provider.is_empty() || provider == "claude")
}

/// Go `subsViewable(m Meta)`.
pub fn subs_viewable_meta(m: &Meta) -> bool {
    subs_viewable(m.cloud.is_some(), &m.provider)
}

/// The footer line of a sub-view (Go `subView.build`, `foot`).
pub fn sub_foot(kind: &str, bg: bool, parent: &str) -> String {
    let article = if kind == "agent" && bg { "an " } else { "a " };
    format!(
        "Viewing {article}{} of {}. It does not take messages.",
        sub_kind(kind, bg).to_lowercase(),
        clip(parent, 60)
    )
}

/// Go `drawAgent`'s note under a sub-agent's transcript.
pub fn agent_note(entries: usize, tail: bool, done: bool, err: bool, kind: &str, bg: bool) -> String {
    if entries > 0 {
        String::new()
    } else if !tail && done {
        format!("Claude Code did not keep a transcript for this {}.", sub_kind(kind, bg).to_lowercase())
    } else if !tail {
        "Waiting for its transcript to appear.".into()
    } else if err {
        "Nothing written yet.".into()
    } else {
        "No steps yet.".into()
    }
}

/// Go `drawLog`'s note under a command's output.
pub fn log_note(tail: bool, err: bool, rows: usize, part: &str, kind: &str, bg: bool) -> String {
    if !tail {
        format!("Claude Code did not record an output file for this {}.", sub_kind(kind, bg).to_lowercase())
    } else if err && rows == 0 {
        "Nothing written yet.".into()
    } else if rows == 0 && part.is_empty() {
        "No output yet.".into()
    } else {
        String::new()
    }
}

/// Locates a local sub-agent's JSONL transcript under `~/.claude/projects/<slug>/<id>/subagents`.
pub fn sub_find_local(hub: &Hub, m: &Meta, s: &Sub) -> String {
    let conf = claude_config_dir(hub, m);
    let real_cwd = crate::image_widget::real_path(&m.cwd).to_string_lossy().into_owned();
    let slug: String = real_cwd
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let dir = Path::new(&conf).join("projects").join(slug).join(&m.id).join("subagents");
    if !s.agent.is_empty() {
        return dir.join(format!("agent-{}.jsonl", s.agent)).to_string_lossy().into_owned();
    }
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return String::new();
    };
    let mut metas = BTreeMap::new();
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".meta.json") {
            if let Ok(b) = std::fs::read(entry.path()) {
                metas.insert(name, b);
            }
        }
    }
    let f = sub_agent_file(&metas, &s.id);
    if f.is_empty() {
        String::new()
    } else {
        dir.join(f).to_string_lossy().into_owned()
    }
}

fn claude_config_dir(hub: &Hub, m: &Meta) -> String {
    let set = hub.mu.lock().settings.clone();
    if let Some(acct) = set.account(&m.host, &m.account) {
        if let Some(dir) = acct.env.get("CLAUDE_CONFIG_DIR").filter(|s| !s.is_empty()) {
            return sb_core::place::expand_home(dir);
        }
    }
    if let Ok(dir) = std::env::var("CLAUDE_CONFIG_DIR") {
        if !dir.is_empty() {
            return sb_core::place::expand_home(&dir);
        }
    }
    let home = std::env::var("HOME").unwrap_or_default();
    Path::new(&home).join(".claude").to_string_lossy().into_owned()
}

/// Applies parsed Claude JSONL sidechain lines into a shadow `Agent`.
/// Matches Go `claudeReplayLine` + `subView.apply` (`From = "parent"` on user entries).
pub fn apply_sidechain_lines(a: &Arc<Agent>, lines: &[Vec<u8>], reset: bool) {
    let mut inner = a.mu.lock();
    if reset {
        inner.entries.clear();
        inner.tool_idx.clear();
        inner.widgets = None;
        inner.cleared += 1;
    }
    inner.replaying = true;
    for l in lines {
        let Ok(Value::Object(m)) = serde_json::from_slice::<Value>(l) else {
            continue;
        };
        let before = inner.entries.len();
        replay_sidechain_line(&mut inner, &m);
        for e in &mut inner.entries[before..] {
            if e.kind == EntryKind::User {
                e.from = "parent".into();
            }
        }
    }
    inner.replaying = false;
    inner.state = State::Ended;
    inner.activity.clear();
}

fn replay_sidechain_line(a: &mut AgentInner, m: &serde_json::Map<String, Value>) {
    let kind = m.get("type").and_then(Value::as_str).unwrap_or("");
    match kind {
        "assistant" => {
            if let Some(blocks) = m
                .get("message")
                .and_then(|msg| msg.get("content"))
                .and_then(Value::as_array)
            {
                for b in blocks {
                    let btype = b.get("type").and_then(Value::as_str).unwrap_or("");
                    match btype {
                        "text" => {
                            if let Some(t) = b.get("text").and_then(Value::as_str) {
                                if !t.trim().is_empty() {
                                    a.add_entry(Entry { kind: EntryKind::Assistant, text: t.into(), ..Default::default() });
                                }
                            }
                        }
                        "tool_use" => {
                            let id = b.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                            let name = b.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                            let input = b.get("input").and_then(Value::as_object);
                            let summary = tool_summary(&name, input);
                            let bg = input
                                .and_then(|o| o.get("run_in_background"))
                                .and_then(Value::as_bool)
                                .unwrap_or(false);
                            let idx = a.add_entry(Entry {
                                id: id.clone(),
                                kind: EntryKind::Tool,
                                tool: name,
                                text: summary,
                                bg,
                                ..Default::default()
                            });
                            if !id.is_empty() {
                                a.tool_idx.insert(id, idx);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        "user" => {
            if m.get("isMeta").and_then(Value::as_bool).unwrap_or(false)
                || m.get("isCompactSummary").and_then(Value::as_bool).unwrap_or(false)
            {
                return;
            }
            let Some(content) = m.get("message").and_then(|msg| msg.get("content")) else {
                return;
            };
            if let Some(t) = content.as_str() {
                if !t.is_empty() && !t.starts_with('<') {
                    a.add_entry(Entry { kind: EntryKind::User, text: t.into(), ..Default::default() });
                }
                return;
            }
            if let Some(blocks) = content.as_array() {
                for b in blocks {
                    if b.get("type").and_then(Value::as_str) == Some("tool_result") {
                        let id = b.get("tool_use_id").and_then(Value::as_str).unwrap_or("");
                        let is_err = b.get("is_error").and_then(Value::as_bool).unwrap_or(false);
                        let detail = match b.get("content") {
                            Some(Value::String(s)) => s.clone(),
                            Some(Value::Array(arr)) => arr
                                .iter()
                                .filter_map(|x| x.get("text").and_then(Value::as_str))
                                .collect::<Vec<_>>()
                                .join("\n"),
                            _ => String::new(),
                        };
                        if let Some(&idx) = a.tool_idx.get(id) {
                            if let Some(e) = a.entries.get_mut(idx) {
                                e.detail = detail;
                                e.failed = is_err;
                                e.rev += 1;
                            }
                        }
                    }
                }
            }
        }
        "system" => {
            if m.get("subtype").and_then(Value::as_str) == Some("compact_boundary") {
                a.add_entry(Entry { kind: EntryKind::Note, text: "Conversation compacted".into(), ..Default::default() });
            }
        }
        _ => {}
    }
}

fn tool_summary(name: &str, input: Option<&serde_json::Map<String, Value>>) -> String {
    let Some(inp) = input else {
        return String::new();
    };
    let str_key = |k: &str| inp.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    match name {
        "Bash" => {
            let desc = str_key("description");
            if !desc.is_empty() { desc } else { str_key("command") }
        }
        "Read" | "Edit" | "MultiEdit" | "Write" => str_key("file_path"),
        "Grep" | "Glob" => str_key("pattern"),
        "Agent" | "Task" => {
            let d = str_key("description");
            if !d.is_empty() { d } else { str_key("prompt") }
        }
        "WebFetch" => str_key("url"),
        "WebSearch" => str_key("query"),
        _ => String::new(),
    }
}

/// Go `subView`: read-only slide-over sheet showing one sub-agent or command/monitor log.
pub struct SubView {
    pub root_focus: Rc<RefCell<FocusView>>,
    pub up: Option<Rc<RefCell<SubView>>>,
    pub sel: Sub,
    pub node: Node,
    pub sheet: Node,
    pub state_l: Node,
    pub note: Node,
    pub inner: Option<Rc<RefCell<FocusView>>>,
    pub shadow: Option<Arc<Agent>>,
    pub lines: Option<Node>,
    pub rows: Vec<Node>,
    pub part: Option<Node>,
    pub tail: Option<SubTail>,
    pub busy: bool,
    pub done: bool,
    pub after: i32,
}

impl SubView {
    /// Go `(*focusView).openSub(s)`.
    pub fn open(focus: &Rc<RefCell<FocusView>>, s: Sub) -> Option<Rc<RefCell<Self>>> {
        let (root_focus, up) = {
            let f = focus.borrow();
            if let Some(host_sv) = &f.host {
                (host_sv.borrow().root_focus.clone(), Some(host_sv.clone()))
            } else {
                (focus.clone(), None)
            }
        };
        let matches_top = match (&root_focus.borrow().subv, &up) {
            (None, None) => true,
            (Some(a), Some(b)) => Rc::ptr_eq(a, b),
            _ => false,
        };
        if !matches_top {
            return None;
        }

        let parent_name = match &up {
            Some(u) => u.borrow().sel.desc.clone(),
            None => root_focus.borrow().agent.snapshot().meta.title,
        };
        let state_l = label("").font_size(12.0).weight(550);
        let kind_lbl = label(sub_kind(&s.kind, s.bg))
            .font_size(12.0)
            .weight(650)
            .color(if s.bg { "$stBg" } else { "$stWork" });
        let title_lbl = label(&s.desc).font_size(15.0).weight(650).clips();
        let where_lbl = label(format!("Inside {parent_name}")).font_size(12.0).color("$inkFaint").clips();
        let head = vstack()
            .gap(3.0)
            .clips()
            .anchor(A::new().left(HEAD_LEFT).right(HEAD_EDGE).center_y(0.0))
            .kids([
                hstack()
                    .gap(HEAD_ROW_GAP)
                    .align(Align::Center)
                    .kids([kind_lbl, title_lbl, state_l.clone()]),
                where_lbl,
            ]);

        let note = label("").font_size(12.0).color("$inkFaint");
        let (shadow, inner, lines_node, part_node, body) = if s.kind == "agent" {
            let (hub, m, host_ui) = {
                let rf = root_focus.borrow();
                (rf.hub.clone(), rf.agent.snapshot().meta, rf.ui.clone())
            };
            let shadow = Agent::new(
                Arc::downgrade(&hub),
                Meta { provider: m.provider, host: m.host, cwd: m.cwd, ..Default::default() },
            );
            let inner = FocusView::new_shadow(hub, shadow.clone(), host_ui);
            let feed = inner.borrow().feed.clone();
            let body = vstack()
                .align(Align::Stretch)
                .anchor(A::new().left(0.0).right(0.0).top(0.0))
                .kids([feed, hstack().pad(28.0).kids([note.clone()])]);
            (Some(shadow), Some(inner), None, None, body)
        } else {
            let w = root_focus.borrow().inline_w() + 76.0;
            let lines_n = vstack().gap(2.0).align(Align::Stretch);
            let part_n = label("").font_size(12.0).mono().color("$ink").wrap().w(w);
            let cmd = label(clip(&s.cmd, 600)).font_size(12.0).mono().color("$inkDim").wrap().w(w);
            let body = vstack()
                .pad(28.0)
                .gap(10.0)
                .align(Align::Stretch)
                .anchor(A::new().left(0.0).right(0.0).top(0.0))
                .kids([cmd, lines_n.clone(), part_n.clone(), note.clone()]);
            (None, None, Some(lines_n), Some(part_n), body)
        };

        let foot = panel().dock(Dock::Bottom).h(56.0).bg("$panel").kids([hstack()
            .gap(20.0)
            .align(Align::Center)
            .anchor(A::new().left(24.0).right(24.0).center_y(0.0))
            .kids([
                label(sub_foot(&s.kind, s.bg, &parent_name)).font_size(13.0).color("$inkDim"),
                panel().fill(1.0),
                hints(&[("Esc", "back")]),
            ])]);

        let back_holder: Rc<RefCell<Option<Rc<RefCell<SubView>>>>> = Rc::new(RefCell::new(None));
        let back_btn = icon_button(IC_BACK, &format!("Back to {} (Esc)", clip(&parent_name, 40)), {
            let back_holder = back_holder.clone();
            move || {
                if let Some(sv) = back_holder.borrow().clone() {
                    SubView::back(&sv);
                }
            }
        });
        let top = panel().dock(Dock::Top).h(56.0).bg("$titlebar").kids([
            hstack()
                .gap(8.0)
                .align(Align::Center)
                .anchor(A::new().left(HEAD_EDGE).center_y(0.0))
                .kids([back_btn]),
            head,
        ]);

        let sheet = panel()
            .bg("$bg")
            .anchor(A::fill())
            .slide_in(SUB_SLIDE)
            .kids([dock_panel().anchor(A::fill()).kids([
                top,
                panel().dock(Dock::Top).h(1.0).bg("$edgeSoft"),
                foot,
                panel().dock(Dock::Bottom).h(1.0).bg("$edgeSoft"),
                scroll().stick_bottom().no_fade().kids([body]),
            ])]);
        let node = panel().anchor(A::fill()).clips().no_fade().kids([sheet.clone()]);

        let sv = Rc::new(RefCell::new(Self {
            root_focus: root_focus.clone(),
            up,
            sel: s,
            node: node.clone(),
            sheet,
            state_l,
            note,
            inner: inner.clone(),
            shadow,
            lines: lines_node,
            rows: Vec::new(),
            part: part_node,
            tail: None,
            busy: false,
            done: false,
            after: 0,
        }));
        *back_holder.borrow_mut() = Some(sv.clone());
        if let Some(inn) = &inner {
            inn.borrow_mut().host = Some(sv.clone());
        }

        root_focus.borrow_mut().subv = Some(sv.clone());
        root_focus.borrow().node.add(node);
        SubView::tick(&sv);
        Some(sv)
    }

    /// Go `(*subView).live`.
    pub fn live(this: &Rc<RefCell<Self>>) -> bool {
        let root_focus = this.borrow().root_focus.clone();
        let mut cur = root_focus.borrow().subv.clone();
        while let Some(s) = cur {
            if Rc::ptr_eq(&s, this) {
                return true;
            }
            cur = s.borrow().up.clone();
        }
        false
    }

    /// Go `(*subView).drop`: immediately removes the sheet without slide animation.
    pub fn drop_now(this: &Rc<RefCell<Self>>) {
        let (root_focus, up, node) = {
            let sv = this.borrow();
            (sv.root_focus.clone(), sv.up.clone(), sv.node.clone())
        };
        let is_top = root_focus.borrow().subv.as_ref().is_some_and(|top| Rc::ptr_eq(top, this));
        if !is_top {
            return;
        }
        root_focus.borrow_mut().subv = up;
        node.remove();
    }

    /// Go `(*subView).back`: slides the sheet out and removes it after `2 * SUB_SLIDE`.
    pub fn back(this: &Rc<RefCell<Self>>) {
        let (root_focus, up, sheet, node, ui) = {
            let sv = this.borrow();
            let ui = sv.root_focus.borrow().ui.clone();
            (sv.root_focus.clone(), sv.up.clone(), sv.sheet.clone(), sv.node.clone(), ui)
        };
        let is_top = root_focus.borrow().subv.as_ref().is_some_and(|top| Rc::ptr_eq(top, this));
        if !is_top {
            return;
        }
        root_focus.borrow_mut().subv = up;
        sheet.slide_out(SUB_SLIDE);
        UiHost::later(&ui, 2 * SUB_SLIDE, move || node.remove());
    }

    fn running(&mut self) -> bool {
        if let Some(up) = &self.up {
            let up_ref = up.borrow();
            if up_ref.done {
                return false;
            }
            if let Some(shadow) = &up_ref.shadow {
                for e in shadow.snapshot().entries {
                    if e.id == self.sel.id {
                        return e.bg || (e.detail.is_empty() && e.rev == 0);
                    }
                }
            }
            return false;
        }
        for s in self.root_focus.borrow().agent.snapshot().subs {
            if s.id == self.sel.id {
                if !s.agent.is_empty() || !s.out.is_empty() {
                    self.sel.agent = s.agent;
                    self.sel.out = s.out;
                }
                if !s.start.is_zero() {
                    self.sel.start = s.start;
                }
                return true;
            }
        }
        false
    }

    /// Go `(*subView).tick`.
    pub fn tick(this: &Rc<RefCell<Self>>) {
        if !SubView::live(this) {
            return;
        }
        let (should_read, tail, sel, meta, hub, shadow, session, ui) = {
            let mut sv = this.borrow_mut();
            let running = sv.running();
            sv.done = sv.done || !running;
            if sv.done {
                sv.state_l.set_text("Finished").set_color("$stReady");
                sv.after += 1;
            } else if sv.sel.start.is_zero() {
                sv.state_l.set_text("Running").set_color("$stWork");
            } else {
                let d = clock::now().now_duration_since(sv.sel.start);
                sv.state_l.set_text(format!("Running {}", elapsed(d))).set_color("$stWork");
            }
            let should_read = !sv.busy && sv.after <= 2;
            if should_read {
                sv.busy = true;
            }
            let rf = sv.root_focus.borrow();
            (
                should_read,
                sv.tail.clone(),
                sv.sel.clone(),
                rf.agent.snapshot().meta,
                rf.hub.clone(),
                sv.shadow.clone(),
                rf.ui.session.clone(),
                rf.ui.clone(),
            )
        };
        if should_read {
            if let Some(s) = session {
                let pinned = s.pin(this.clone());
                std::thread::spawn(move || {
                    let (tail, lines, reset, err, part) = read_tail(tail, &sel, &meta, &hub, shadow.as_ref());
                    pinned.update(move |sv| {
                        finish_read(sv, tail, lines, reset, err, part);
                    });
                });
            } else {
                let (tail, lines, reset, err, part) = read_tail(tail, &sel, &meta, &hub, shadow.as_ref());
                finish_read(this, tail, lines, reset, err, part);
            }
        }
        let this2 = this.clone();
        UiHost::later(&ui, Duration::from_secs(1), move || SubView::tick(&this2));
    }
}

impl View {
    /// Port of Go `(v *View) openSubs(a *Agent, id string)`.
    pub fn open_subs(&mut self, a: &Arc<Agent>, id: &str) {
        let same = self
            .focus
            .get::<FocusView>()
            .is_some_and(|fv| Arc::ptr_eq(&fv.borrow().agent, a));
        if !same {
            self.show_focus(a);
        }
        let Some(fv) = self.focus.get::<FocusView>() else {
            return;
        };
        FocusView::drop_subs(&fv);
        let subs = a.snapshot().subs;
        if !fv.borrow().subs_ok || subs.is_empty() {
            return;
        }
        let sel = subs.iter().find(|x| x.id == id).cloned().unwrap_or_else(|| subs[0].clone());
        SubView::open(&fv, sel);
    }
}

fn read_tail(
    mut t: Option<SubTail>,
    s: &Sub,
    m: &Meta,
    hub: &Hub,
    shadow: Option<&Arc<Agent>>,
) -> (Option<SubTail>, Vec<Vec<u8>>, bool, bool, String) {
    if t.is_none() {
        if s.kind == "agent" {
            let f = sub_find_local(hub, m, s);
            if !f.is_empty() {
                t = Some(SubTail { on: m.host.clone(), file: f, ..Default::default() });
            }
        } else if !s.out.is_empty() {
            t = Some(SubTail { on: m.host.clone(), file: s.out.clone(), backlog: SUB_BACK_LOG, ..Default::default() });
        }
    }
    let mut lines = Vec::new();
    let mut reset = false;
    let mut had_err = false;
    let mut part = String::new();
    if let Some(tl) = &mut t {
        let (l, r, res) = tl.poll(&LocalFiles);
        lines = l;
        reset = r;
        had_err = res.is_err();
        part = String::from_utf8_lossy(&tl.part).into_owned();
        if let Some(sh) = shadow {
            apply_sidechain_lines(sh, &lines, reset);
        }
    }
    (t, lines, reset, had_err, part)
}

fn finish_read(
    this: &Rc<RefCell<SubView>>,
    t: Option<SubTail>,
    lines: Vec<Vec<u8>>,
    reset: bool,
    err: bool,
    part: String,
) {
    if !SubView::live(this) {
        this.borrow_mut().busy = false;
        return;
    }
    {
        let mut sv = this.borrow_mut();
        sv.busy = false;
        sv.tail = t.clone();
    }
    let shadow = this.borrow().shadow.clone();
    if let Some(sh) = shadow {
        let snap = sh.snapshot();
        let inner = this.borrow().inner.clone();
        if let Some(inn) = inner {
            FocusView::sync_feed(&inn, &snap);
        }
        let sv = this.borrow();
        let note = agent_note(snap.entries.len(), t.is_some(), sv.done, err, &sv.sel.kind, sv.sel.bg);
        sv.note.set_text(&note);
        return;
    }

    let mut sv = this.borrow_mut();
    let w = sv.root_focus.borrow().inline_w() + 76.0;
    if reset {
        if let Some(ln) = &sv.lines {
            ln.clear();
        }
        sv.rows.clear();
    }
    for l in &lines {
        let s = String::from_utf8_lossy(l);
        let text = clip(s.trim_end_matches('\r'), 400);
        let row = label(text).font_size(12.0).mono().color("$ink").wrap().w(w).selectable();
        if let Some(ln) = &sv.lines {
            ln.add(row.clone());
        }
        sv.rows.push(row);
    }
    while sv.rows.len() > SUB_KEEP {
        sv.rows.remove(0).remove();
    }
    if let Some(p) = &sv.part {
        p.set_text(clip(&part, 400));
    }
    let note = log_note(t.is_some(), err, sv.rows.len(), &part, &sv.sel.kind, sv.sel.bg);
    sv.note.set_text(&note);
}

trait ClockExt {
    fn now_duration_since(self, t: sb_core::GoTime) -> Duration;
}

impl ClockExt for sb_core::GoTime {
    fn now_duration_since(self, t: sb_core::GoTime) -> Duration {
        let secs = self.0.signed_duration_since(t.0);
        secs.to_std().unwrap_or(Duration::ZERO)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn sub_tail() {
        let mut metas = BTreeMap::new();
        metas.insert(
            "agent-arthur.meta.json".to_string(),
            br#"{"agentType":"general-purpose","toolUseId":"toolu_towel"}"#.to_vec(),
        );
        metas.insert("agent-ford.meta.json".to_string(), br#"{"agentType":"Explore","toolUseId":"toolu_guide"}"#.to_vec());
        metas.insert("agent-zaphod.meta.json".to_string(), b"not json".to_vec());
        assert_eq!(sub_agent_file(&metas, "toolu_guide"), "agent-ford.jsonl");
        assert_eq!(sub_agent_file(&metas, "toolu_marvin"), "");

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("agent-ford.jsonl");
        let write = |s: &str| {
            let mut f = std::fs::OpenOptions::new().append(true).create(true).open(&file).unwrap();
            f.write_all(s.as_bytes()).unwrap();
        };
        write("one\ntwo\nthr");
        let mut tl = SubTail { file: file.to_string_lossy().into(), ..Default::default() };
        let (lines, _, err) = tl.poll(&LocalFiles);
        err.unwrap();
        assert!(lines.len() == 2 && lines[1] == b"two" && tl.part == b"thr", "lines = {lines:?} part = {:?}", tl.part);
        write("ee\n");
        let (lines, _, _) = tl.poll(&LocalFiles);
        assert!(lines.len() == 1 && lines[0] == b"three", "after append = {lines:?}");
        std::fs::write(&file, "new\n").unwrap();
        let (lines, reset, _) = tl.poll(&LocalFiles);
        assert!(reset && lines.len() == 1 && lines[0] == b"new", "after truncate = {lines:?} reset = {reset}");
    }

    #[test]
    fn sub_view_replays_a_sidechain_transcript() {
        let shadow = Agent::detached(Meta::default());
        apply_sidechain_lines(
            &shadow,
            &[
                br#"{"isSidechain":true,"type":"user","message":{"role":"user","content":"Find the answer"}}"#.to_vec(),
                br#"{"isSidechain":true,"type":"assistant","message":{"content":[{"type":"text","text":"Asking Deep Thought."},{"type":"tool_use","id":"toolu_dt","name":"Bash","input":{"command":"deep-thought --ask"}}]}}"#.to_vec(),
                br#"{"isSidechain":true,"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_dt","content":"42"}]}}"#.to_vec(),
            ],
            false,
        );
        let es = shadow.snapshot().entries;
        assert_eq!(es.len(), 3, "entries = {es:?}");
        assert_eq!(es[0].kind, EntryKind::User);
        assert_eq!(es[0].from, "parent");
        assert_eq!(es[1].text, "Asking Deep Thought.");
        assert_eq!(es[2].id, "toolu_dt");
        assert_eq!(es[2].detail, "42");
    }

    #[test]
    fn sub_tail_skips_the_cut_line_of_a_backlog() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("out.log");
        std::fs::write(&file, "aaaa\nbbbb\ncccc\n").unwrap();
        let mut tl = SubTail { file: file.to_string_lossy().into(), backlog: 8, ..Default::default() };
        let (lines, _, _) = tl.poll(&LocalFiles);
        assert_eq!(lines, vec![b"cccc".to_vec()]);
    }

    #[test]
    fn sub_words() {
        assert_eq!(sub_kind("agent", false), "Helper");
        assert_eq!(sub_kind("agent", true), "Agent");
        assert_eq!(sub_kind("monitor", true), "Monitor");
        assert_eq!(
            sub_foot("agent", true, "Fix the build"),
            "Viewing an agent of Fix the build. It does not take messages."
        );
        assert_eq!(sub_foot("command", true, "x"), "Viewing a command of x. It does not take messages.");
        assert!(subs_viewable(false, ""));
        assert!(!subs_viewable(false, "codex"));
        assert!(!subs_viewable(true, "claude"));
    }

    #[test]
    fn sub_view_command_log_tails_file_and_caps_rows() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("cmd.log");
        std::fs::write(&out, "line one\nline two\npartial").unwrap();
        let hub = Hub::new(BTreeMap::new(), "");
        let agent = Agent::new(
            Arc::downgrade(&hub),
            Meta { title: "Parent".into(), cwd: dir.path().to_string_lossy().into_owned(), ..Default::default() },
        );
        let fv = FocusView::new(hub, agent, Rc::new(UiHost::default()));
        let sub = Sub {
            id: "c1".into(),
            kind: "command".into(),
            desc: "Build".into(),
            cmd: "cargo build".into(),
            out: out.to_string_lossy().into_owned(),
            bg: true,
            ..Default::default()
        };
        let sv = SubView::open(&fv, sub).expect("opened command subview");
        assert_eq!(sv.borrow().rows.len(), 2);
        assert_eq!(sv.borrow().part.as_ref().unwrap().prop_str("text").as_deref(), Some("partial"));
        FocusView::drop_subs(&fv);
    }
}
